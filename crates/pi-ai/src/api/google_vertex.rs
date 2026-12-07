use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::api::google_generative_ai::{GoogleStreamProcessor, build_google_params};
use crate::api::{
    SseParser, build_base_options, build_header_map, clamp_thinking_level, get_provider_env,
    invoke_on_headers, invoke_on_payload, invoke_on_provider_stream_event, invoke_on_response,
    send_with_retry,
};
use crate::auth::resolve_vertex_adc_path;
use crate::types::{
    AssistantMessage, AssistantMessageEvent, AssistantMessageEventStream, Model,
    ModelThinkingLevel, ProviderEnv, SimpleStreamOptions, StopReason, StreamOptions, ThinkingLevel,
    TranscriptContext, create_assistant_message_event_stream,
};

const API_VERSION: &str = "v1";
const GCP_VERTEX_CREDENTIALS_MARKER: &str = "gcp-vertex-credentials";
const GOOGLE_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const TOKEN_REFRESH_MARGIN_SECS: u64 = 60;

#[derive(Clone)]
struct CachedAdcToken {
    access_token: String,
    quota_project_id: Option<String>,
    expires_at: Instant,
}

#[derive(Deserialize)]
struct AdcFile {
    #[serde(rename = "type")]
    cred_type: String,
    client_id: Option<String>,
    client_secret: Option<String>,
    refresh_token: Option<String>,
    quota_project_id: Option<String>,
    token_uri: Option<String>,
}

#[derive(Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    expires_in: Option<u64>,
}

fn adc_token_cache() -> &'static Mutex<BTreeMap<String, CachedAdcToken>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, CachedAdcToken>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn is_placeholder_api_key(key: &str) -> bool {
    let trimmed = key.trim();
    trimmed.len() >= 3
        && trimmed.starts_with('<')
        && trimmed.ends_with('>')
        && !trimmed[1..trimmed.len() - 1].contains('>')
}

pub(crate) fn resolve_vertex_api_key(options: Option<&StreamOptions>) -> Option<String> {
    let raw = options?.api_key.as_deref()?.trim();
    if raw.is_empty() || raw == GCP_VERTEX_CREDENTIALS_MARKER || is_placeholder_api_key(raw) {
        return None;
    }
    Some(raw.to_owned())
}

fn resolve_custom_base_url(base_url: &str) -> Option<&str> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() || trimmed.contains("{location}") {
        None
    } else {
        Some(trimmed.trim_end_matches('/'))
    }
}

fn base_url_includes_api_version(base_url: &str) -> bool {
    let path = url::Url::parse(base_url)
        .map(|u| u.path().to_owned())
        .unwrap_or_else(|_| base_url.to_owned());
    path.split('/').any(|seg| {
        let Some(rest) = seg.strip_prefix('v') else {
            return false;
        };
        let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        let tail = &rest[digits..];
        tail.is_empty()
            || tail
                .strip_prefix("beta")
                .is_some_and(|b| b.chars().all(|c| c.is_ascii_digit()))
    })
}

pub(crate) fn build_vertex_stream_url(
    model_base_url: &str,
    model_id: &str,
    project_location: Option<(&str, &str)>,
) -> String {
    let suffix = match project_location {
        Some((project, location)) => format!(
            "projects/{project}/locations/{location}/publishers/google/models/{model_id}:streamGenerateContent?alt=sse"
        ),
        None => format!("publishers/google/models/{model_id}:streamGenerateContent?alt=sse"),
    };

    if let Some(custom) = resolve_custom_base_url(model_base_url) {
        return if base_url_includes_api_version(custom) {
            format!("{custom}/{suffix}")
        } else {
            format!("{custom}/{API_VERSION}/{suffix}")
        };
    }

    let host = match project_location {
        Some((_, location)) if !location.eq_ignore_ascii_case("global") => {
            format!("https://{location}-aiplatform.googleapis.com")
        }
        _ => "https://aiplatform.googleapis.com".to_owned(),
    };
    format!("{host}/{API_VERSION}/{suffix}")
}

/// Exchanges Google Application Default Credentials (`authorized_user`) for a cached Bearer access token.
pub async fn resolve_adc_access_token(
    env: Option<&ProviderEnv>,
    cancel_token: Option<&CancellationToken>,
) -> Result<(String, Option<String>), String> {
    let adc_path = resolve_vertex_adc_path(env).ok_or_else(|| {
        "Google Vertex AI requires Application Default Credentials (`gcloud auth application-default login` or `GOOGLE_APPLICATION_CREDENTIALS`) or `GOOGLE_CLOUD_API_KEY`.".to_owned()
    })?;
    let cache_key = adc_path.to_string_lossy().into_owned();

    {
        let guard = adc_token_cache().lock().await;
        if let Some(cached) = guard.get(&cache_key)
            && Instant::now() < cached.expires_at
        {
            return Ok((cached.access_token.clone(), cached.quota_project_id.clone()));
        }
    }

    let raw = tokio::fs::read_to_string(&adc_path)
        .await
        .map_err(|e| format!("Failed to read Google ADC file ({cache_key}): {e}"))?;
    let adc: AdcFile = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid Google ADC JSON ({cache_key}): {e}"))?;

    if adc.cred_type != "authorized_user" {
        return Err(format!(
            "Unsupported Google ADC credential type `{}` in {cache_key}. Run `gcloud auth application-default login` or configure `GOOGLE_CLOUD_API_KEY`.",
            adc.cred_type
        ));
    }

    let client_id = adc
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Google ADC file missing `client_id` ({cache_key})"))?;
    let client_secret = adc
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Google ADC file missing `client_secret` ({cache_key})"))?;
    let refresh_token = adc
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Google ADC file missing `refresh_token` ({cache_key})"))?;
    let token_url = adc
        .token_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(GOOGLE_OAUTH_TOKEN_URL);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to build OAuth HTTP client: {e}"))?;

    let form_body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("client_id", client_id)
        .append_pair("client_secret", client_secret)
        .append_pair("refresh_token", refresh_token)
        .finish();

    let req_fut = client
        .post(token_url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form_body)
        .send();

    let resp = if let Some(token) = cancel_token {
        tokio::select! {
            biased;
            _ = token.cancelled() => return Err("Request was aborted".to_owned()),
            res = req_fut => res,
        }
    } else {
        req_fut.await
    }
    .map_err(|e| format!("Failed to refresh Google ADC access token: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "Google ADC token refresh failed (HTTP {status}): {}",
            body.trim()
        ));
    }

    let parsed: OAuthTokenResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Google OAuth token response: {e}"))?;
    let ttl_secs = parsed
        .expires_in
        .unwrap_or(3600)
        .saturating_sub(TOKEN_REFRESH_MARGIN_SECS)
        .max(30);
    let quota_project_id = adc
        .quota_project_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let mut guard = adc_token_cache().lock().await;
    guard.insert(
        cache_key,
        CachedAdcToken {
            access_token: parsed.access_token.clone(),
            quota_project_id: quota_project_id.clone(),
            expires_at: Instant::now() + Duration::from_secs(ttl_secs),
        },
    );

    Ok((parsed.access_token, quota_project_id))
}

pub fn stream(
    model: &Model,
    context: &TranscriptContext,
    options: Option<&StreamOptions>,
) -> AssistantMessageEventStream {
    let event_stream = create_assistant_message_event_stream();
    let writer = event_stream.clone();
    let model = model.clone();
    let context = context.clone();
    let options = options.cloned();

    super::spawn_stream_task(async move {
        let mut output = AssistantMessage::new_pending(&model);
        let cancel_token = options.as_ref().and_then(|o| o.cancel_token.clone());

        let run: Result<(), String> = async {
            let env = options.as_ref().and_then(|o| o.env.as_ref());
            let explicit_key = resolve_vertex_api_key(options.as_ref());

            let (url, auth_header, quota_project) = if let Some(api_key) = explicit_key {
                let url = build_vertex_stream_url(&model.base_url, &model.id, None);
                (url, ("x-goog-api-key", api_key), None)
            } else {
                let (access_token, adc_quota_project) =
                    resolve_adc_access_token(env, cancel_token.as_ref()).await?;
                let project = get_provider_env("GOOGLE_CLOUD_PROJECT", env)
                    .or_else(|| get_provider_env("GCLOUD_PROJECT", env))
                    .or_else(|| adc_quota_project.clone())
                    .ok_or_else(|| {
                        "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT."
                            .to_owned()
                    })?;
                let location = get_provider_env("GOOGLE_CLOUD_LOCATION", env).ok_or_else(|| {
                    "Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION.".to_owned()
                })?;
                let url = build_vertex_stream_url(
                    &model.base_url,
                    &model.id,
                    Some((project.as_str(), location.as_str())),
                );
                let user_project = adc_quota_project.or(Some(project));
                (
                    url,
                    ("authorization", format!("Bearer {access_token}")),
                    user_project,
                )
            };

            let mut default_headers: Vec<(&str, &str)> = vec![
                (auth_header.0, auth_header.1.as_str()),
                ("content-type", "application/json"),
                ("accept", "text/event-stream"),
            ];
            if let Some(ref qp) = quota_project {
                default_headers.push(("x-goog-user-project", qp.as_str()));
            }

            let headers = build_header_map(
                (&model.provider, &model.base_url),
                options.as_ref().and_then(|o| o.identity.as_ref()),
                options.as_ref().and_then(|o| o.session_id.as_deref()),
                &default_headers,
                model.headers.as_ref(),
                options.as_ref().and_then(|o| o.headers.as_ref()),
            );

            let headers = invoke_on_headers(options.as_ref(), headers, &model).await?;

            let raw_payload = build_google_params(&model, &context, options.as_ref());
            let payload = invoke_on_payload(options.as_ref(), raw_payload, &model).await?;
            let client = reqwest::Client::new();

            let resp = send_with_retry(
                &client,
                &url,
                headers,
                &payload,
                options.as_ref().and_then(|o| o.timeout_ms),
                options.as_ref().and_then(|o| o.max_retries).unwrap_or(0),
                options.as_ref().and_then(|o| o.max_retry_delay_ms),
                cancel_token.as_ref(),
            )
            .await?;

            invoke_on_response(options.as_ref(), &resp, &model).await?;

            writer.push(AssistantMessageEvent::Start {
                partial: output.clone(),
            });

            let mut byte_stream = resp.bytes_stream();
            let mut sse_parser = SseParser::new();
            let mut processor = GoogleStreamProcessor::new();

            loop {
                let next_chunk = if let Some(token) = &cancel_token {
                    tokio::select! {
                        _ = token.cancelled() => return Err("Request was aborted".to_owned()),
                        chunk = byte_stream.next() => chunk,
                    }
                } else {
                    byte_stream.next().await
                };

                let Some(chunk_res) = next_chunk else {
                    break;
                };
                let bytes = chunk_res.map_err(|e| format!("Stream read error: {e}"))?;
                for sse in sse_parser.feed_bytes(&bytes) {
                    invoke_on_provider_stream_event(options.as_ref(), &sse, &model).await?;
                    processor.handle_sse(&sse, &mut output, &writer, &model)?;
                }
            }

            for sse in sse_parser.finish() {
                invoke_on_provider_stream_event(options.as_ref(), &sse, &model).await?;
                processor.handle_sse(&sse, &mut output, &writer, &model)?;
            }
            processor.finish(&mut output, &writer)?;

            Ok(())
        }
        .await;

        match run {
            Ok(()) => {
                writer.push(AssistantMessageEvent::Done {
                    reason: output.stop_reason,
                    message: output,
                });
                writer.end(None);
            }
            Err(err) => {
                let is_aborted = cancel_token.is_some_and(|t| t.is_cancelled());
                output.stop_reason = if is_aborted {
                    StopReason::Aborted
                } else {
                    StopReason::Error
                };
                output.error_message = Some(err);
                writer.push(AssistantMessageEvent::Error {
                    reason: output.stop_reason,
                    error: output,
                });
                writer.end(None);
            }
        }
    });

    event_stream
}

pub fn stream_simple(
    model: &Model,
    context: &TranscriptContext,
    options: Option<&SimpleStreamOptions>,
) -> AssistantMessageEventStream {
    let mut base = build_base_options(model, context, options);
    if let Some(reasoning) = options.and_then(|o| o.reasoning) {
        let clamped = clamp_thinking_level(model, ModelThinkingLevel::from(reasoning));
        base.reasoning_effort = match clamped {
            ModelThinkingLevel::Off => None,
            ModelThinkingLevel::Minimal => Some(ThinkingLevel::Minimal),
            ModelThinkingLevel::Low => Some(ThinkingLevel::Low),
            ModelThinkingLevel::Medium => Some(ThinkingLevel::Medium),
            ModelThinkingLevel::High => Some(ThinkingLevel::High),
            ModelThinkingLevel::XHigh => Some(ThinkingLevel::XHigh),
            ModelThinkingLevel::Max => Some(ThinkingLevel::Max),
        };
    }
    stream(model, context, Some(&base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_urls_handle_global_regional_api_key_and_custom_base() {
        assert_eq!(
            build_vertex_stream_url(
                "https://{location}-aiplatform.googleapis.com",
                "gemini-4-hydrogen",
                Some(("proj-1", "global")),
            ),
            "https://aiplatform.googleapis.com/v1/projects/proj-1/locations/global/publishers/google/models/gemini-4-hydrogen:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_vertex_stream_url(
                "https://{location}-aiplatform.googleapis.com",
                "gemini-2.5-pro",
                Some(("proj-1", "us-central1")),
            ),
            "https://us-central1-aiplatform.googleapis.com/v1/projects/proj-1/locations/us-central1/publishers/google/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_vertex_stream_url(
                "https://{location}-aiplatform.googleapis.com",
                "gemini-2.5-flash",
                None,
            ),
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_vertex_stream_url(
                "https://proxy.example.com/v1beta1",
                "gemini-4-argon",
                Some(("proj-1", "global")),
            ),
            "https://proxy.example.com/v1beta1/projects/proj-1/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn placeholder_api_keys_fall_back_to_adc() {
        let mut opts = StreamOptions {
            api_key: Some("<authenticated>".to_owned()),
            ..Default::default()
        };
        assert_eq!(resolve_vertex_api_key(Some(&opts)), None);
        opts.api_key = Some("gcp-vertex-credentials".to_owned());
        assert_eq!(resolve_vertex_api_key(Some(&opts)), None);
        opts.api_key = Some("AQ.real-vertex-key".to_owned());
        assert_eq!(
            resolve_vertex_api_key(Some(&opts)).as_deref(),
            Some("AQ.real-vertex-key")
        );
    }
}
