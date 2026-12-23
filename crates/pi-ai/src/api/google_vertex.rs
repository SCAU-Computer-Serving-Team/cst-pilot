use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::api::google_generative_ai::{GoogleStreamProcessor, build_google_params_checked};
use crate::api::{
    SseParser, build_base_options, build_header_map, clamp_thinking_level, get_provider_env,
    invoke_on_headers, invoke_on_payload, invoke_on_provider_stream_event,
    send_with_retry_observed,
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
const VERTEX_BASE_URL_TEMPLATE: &str = "https://{location}-aiplatform.googleapis.com";

#[derive(Clone)]
struct CachedAdcToken {
    access_token: String,
    quota_project_id: Option<String>,
    expires_at: Instant,
    file_stamp: AdcFileStamp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AdcFileStamp {
    modified: SystemTime,
    len: u64,
}

#[derive(Deserialize)]
struct AdcFile {
    #[serde(rename = "type")]
    cred_type: String,
    client_id: Option<String>,
    client_secret: Option<String>,
    refresh_token: Option<String>,
    quota_project_id: Option<String>,
}

#[derive(Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    expires_in: Option<u64>,
}

fn adc_token_cache() -> &'static Mutex<BTreeMap<PathBuf, CachedAdcToken>> {
    static CACHE: OnceLock<Mutex<BTreeMap<PathBuf, CachedAdcToken>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn is_placeholder_api_key(key: &str) -> bool {
    let trimmed = key.trim();
    trimmed.len() >= 3
        && trimmed.starts_with('<')
        && trimmed.ends_with('>')
        && !trimmed[1..trimmed.len() - 1].contains('>')
}

pub fn vertex_api_key(raw: &str) -> Option<&str> {
    let key = raw.trim();
    (!key.is_empty() && key != GCP_VERTEX_CREDENTIALS_MARKER && !is_placeholder_api_key(key))
        .then_some(key)
}

pub fn vertex_project_location(env: Option<&ProviderEnv>) -> Result<(String, String), String> {
    let project = get_provider_env("GOOGLE_CLOUD_PROJECT", env)
        .or_else(|| get_provider_env("GCLOUD_PROJECT", env))
        .ok_or_else(|| "缺少 GOOGLE_CLOUD_PROJECT 或 GCLOUD_PROJECT。".to_owned())?;
    let location = get_provider_env("GOOGLE_CLOUD_LOCATION", env)
        .ok_or_else(|| "缺少 GOOGLE_CLOUD_LOCATION。".to_owned())?;
    let project = project.trim();
    let location = location.trim();
    if !is_resource_segment(project) || !is_resource_segment(location) {
        return Err("Google Cloud 项目 ID 或区域格式无效。".to_owned());
    }
    Ok((project.to_owned(), location.to_ascii_lowercase()))
}

fn is_resource_segment(segment: &str) -> bool {
    segment.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && segment
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
}

fn base_url_includes_api_version(base_url: &Url) -> bool {
    base_url.path().split('/').any(|seg| {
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

fn build_vertex_url(
    model_base_url: &str,
    model_id: &str,
    project_location: Option<(&str, &str)>,
    action: &str,
) -> Result<Url, String> {
    if project_location.is_some_and(|(project, location)| {
        !is_resource_segment(project) || !is_resource_segment(location)
    }) || model_id.trim().is_empty()
    {
        return Err("Vertex AI 项目、区域或模型标识无效。".to_owned());
    }
    let base = model_base_url.trim().trim_end_matches('/');
    let host;
    let base = if base.is_empty() || base == VERTEX_BASE_URL_TEMPLATE {
        host = match project_location {
            Some((_, location)) if !location.eq_ignore_ascii_case("global") => {
                format!("https://{location}-aiplatform.googleapis.com")
            }
            _ => "https://aiplatform.googleapis.com".to_owned(),
        };
        &host
    } else {
        base
    };
    let mut url = Url::parse(base).map_err(|_| "Vertex AI 服务地址无效。".to_owned())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if (url.scheme() != "https" && !(url.scheme() == "http" && local))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Vertex AI 服务地址须为 HTTPS 或本机 HTTP，且不包含凭据、查询或片段。".to_owned(),
        );
    }
    let has_version = base_url_includes_api_version(&url);
    let mut path = url
        .path_segments_mut()
        .map_err(|()| "Vertex AI 服务地址无效。".to_owned())?;
    path.pop_if_empty();
    if !has_version {
        path.push(API_VERSION);
    }
    if let Some((project, location)) = project_location {
        path.extend(["projects", project, "locations", location]);
    }
    let model_id = model_id
        .strip_prefix("publishers/google/models/")
        .unwrap_or(model_id);
    path.extend(["publishers", "google", "models"])
        .push(&format!("{model_id}:{action}"));
    drop(path);
    Ok(url)
}

/// Builds the non-generating connection probe against the same model endpoint as streaming.
pub fn build_vertex_count_tokens_url(
    base_url: &str,
    model_id: &str,
    project_location: Option<(&str, &str)>,
) -> Result<Url, String> {
    build_vertex_url(base_url, model_id, project_location, "countTokens")
}

fn build_vertex_stream_url(
    base_url: &str,
    model_id: &str,
    project_location: Option<(&str, &str)>,
) -> Result<Url, String> {
    let mut url = build_vertex_url(
        base_url,
        model_id,
        project_location,
        "streamGenerateContent",
    )?;
    url.set_query(Some("alt=sse"));
    Ok(url)
}

/// Exchanges Google Application Default Credentials (`authorized_user`) for a cached Bearer access token.
pub async fn resolve_adc_access_token(
    env: Option<&ProviderEnv>,
    cancel_token: Option<&CancellationToken>,
) -> Result<(String, Option<String>), String> {
    let adc_path = resolve_vertex_adc_path(env).ok_or_else(|| {
        "Google Vertex AI requires Application Default Credentials (`gcloud auth application-default login` or `GOOGLE_APPLICATION_CREDENTIALS`) or `GOOGLE_CLOUD_API_KEY`.".to_owned()
    })?;
    let metadata = tokio::fs::metadata(&adc_path)
        .await
        .map_err(|e| format!("Failed to open Google ADC file: {e}"))?;
    let file_stamp = metadata.modified().ok().map(|modified| AdcFileStamp {
        modified,
        len: metadata.len(),
    });
    {
        let mut guard = adc_token_cache().lock().await;
        let now = Instant::now();
        guard.retain(|_, token| now < token.expires_at);
        if let Some(cached) = guard.get(&adc_path)
            && Some(cached.file_stamp) == file_stamp
        {
            return Ok((cached.access_token.clone(), cached.quota_project_id.clone()));
        }
    }

    let raw = tokio::fs::read_to_string(&adc_path)
        .await
        .map_err(|e| format!("Failed to read Google ADC file: {e}"))?;
    let adc: AdcFile =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid Google ADC JSON: {e}"))?;

    if adc.cred_type != "authorized_user" {
        return Err("Unsupported Google ADC credential type. Run `gcloud auth application-default login` or configure `GOOGLE_CLOUD_API_KEY`.".to_owned());
    }

    let client_id = adc
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google ADC file missing `client_id`".to_owned())?;
    let client_secret = adc
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google ADC file missing `client_secret`".to_owned())?;
    let refresh_token = adc
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google ADC file missing `refresh_token`".to_owned())?;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("Failed to build OAuth HTTP client: {e}"))?;

    let form_body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("client_id", client_id)
        .append_pair("client_secret", client_secret)
        .append_pair("refresh_token", refresh_token)
        .finish();

    let refresh = async {
        let response = client
            .post(GOOGLE_OAUTH_TOKEN_URL)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e| format!("Failed to refresh Google ADC access token: {e}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "Google ADC token refresh failed (HTTP {})",
                response.status()
            ));
        }
        response
            .json::<OAuthTokenResponse>()
            .await
            .map_err(|e| format!("Invalid Google OAuth token response: {e}"))
    };
    let parsed = if let Some(token) = cancel_token {
        tokio::select! {
            biased;
            () = token.cancelled() => return Err("Request was aborted".to_owned()),
            res = refresh => res,
        }
    } else {
        refresh.await
    }?;
    let ttl_secs = parsed
        .expires_in
        .unwrap_or(3600)
        .min(3600)
        .saturating_sub(TOKEN_REFRESH_MARGIN_SECS);
    let quota_project_id = adc
        .quota_project_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if let Some(file_stamp) = file_stamp
        && ttl_secs > 0
    {
        adc_token_cache().lock().await.insert(
            adc_path,
            CachedAdcToken {
                access_token: parsed.access_token.clone(),
                quota_project_id: quota_project_id.clone(),
                expires_at: Instant::now() + Duration::from_secs(ttl_secs),
                file_stamp,
            },
        );
    }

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
            let raw_payload = build_google_params_checked(&model, &context, options.as_ref())?;
            let env = options.as_ref().and_then(|o| o.env.as_ref());
            let explicit_key = options
                .as_ref()
                .and_then(|o| o.api_key.as_deref())
                .and_then(vertex_api_key);

            let (url, auth_header, quota_project) = if let Some(api_key) = explicit_key {
                let url = build_vertex_stream_url(&model.base_url, &model.id, None)?;
                (url, ("x-goog-api-key", api_key.to_owned()), None)
            } else {
                let (project, location) = vertex_project_location(env)?;
                let url = build_vertex_stream_url(
                    &model.base_url,
                    &model.id,
                    Some((&project, &location)),
                )?;
                let (access_token, adc_quota_project) =
                    resolve_adc_access_token(env, cancel_token.as_ref()).await?;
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

            let payload = invoke_on_payload(options.as_ref(), raw_payload, &model).await?;
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|err| err.to_string())?;

            let resp = send_with_retry_observed(
                &client,
                url.as_str(),
                headers,
                &payload,
                options.as_ref().and_then(|o| o.timeout_ms),
                options.as_ref().and_then(|o| o.max_retries).unwrap_or(0),
                options.as_ref().and_then(|o| o.max_retry_delay_ms),
                cancel_token.as_ref(),
                options.as_ref(),
                Some(&model),
            )
            .await
            .map_err(|e| e.message)?;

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
            )
            .unwrap()
            .as_str(),
            "https://aiplatform.googleapis.com/v1/projects/proj-1/locations/global/publishers/google/models/gemini-4-hydrogen:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_vertex_stream_url(
                "https://{location}-aiplatform.googleapis.com",
                "gemini-2.5-pro",
                Some(("proj-1", "us-central1")),
            )
            .unwrap()
            .as_str(),
            "https://us-central1-aiplatform.googleapis.com/v1/projects/proj-1/locations/us-central1/publishers/google/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_vertex_stream_url(
                "https://{location}-aiplatform.googleapis.com",
                "gemini-2.5-flash",
                None,
            )
            .unwrap()
            .as_str(),
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_vertex_stream_url(
                "https://proxy.example.com/v1beta1",
                "gemini-4-argon",
                Some(("proj-1", "global")),
            )
            .unwrap()
            .as_str(),
            "https://proxy.example.com/v1beta1/projects/proj-1/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn placeholder_api_keys_fall_back_to_adc() {
        assert_eq!(vertex_api_key("<authenticated>"), None);
        assert_eq!(vertex_api_key("gcp-vertex-credentials"), None);
        assert_eq!(
            vertex_api_key(" AQ.real-vertex-key "),
            Some("AQ.real-vertex-key")
        );
    }

    #[test]
    fn vertex_probe_targets_the_model_without_duplicating_version() {
        let url = build_vertex_count_tokens_url(
            "https://proxy.example.com/v1beta1/",
            "gemini-2.5-flash",
            Some(("proj-1", "us-central1")),
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://proxy.example.com/v1beta1/projects/proj-1/locations/us-central1/publishers/google/models/gemini-2.5-flash:countTokens"
        );
        assert!(
            build_vertex_count_tokens_url("", "gemini-2.5-flash", Some(("proj-1", "bad region")))
                .is_err()
        );
        assert!(
            build_vertex_count_tokens_url("http://proxy.example.com", "gemini-2.5-flash", None)
                .is_err()
        );
    }
}
