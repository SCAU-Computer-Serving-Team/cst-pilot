use std::collections::BTreeMap;
use std::sync::Arc;

use crate::api::get_provider_env;
use crate::api::google_vertex::{vertex_api_key, vertex_project_location};
use crate::auth::{ApiKeyAuth, AuthResult, ModelAuth, ProviderAuth, has_vertex_adc_credentials};
use crate::models::{Provider, ProviderApiConfig, create_provider, google_vertex_api};
use crate::providers::{build_standard_provider, load_catalog_json};

const DATA: &str = include_str!("data/google.json");
const VERTEX_DATA: &str = include_str!("data/google-vertex.json");

pub fn google_provider() -> Provider {
    build_standard_provider("google", "Google", DATA, false, false)
}

/// Built-in Google Vertex AI provider (`google-vertex`), aligned with upstream `@earendil-works/pi-ai`.
/// Accepts either `GOOGLE_CLOUD_API_KEY` (stored or env) or Application Default Credentials
/// (`GOOGLE_APPLICATION_CREDENTIALS` / gcloud ADC) paired with `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION`.
pub fn google_vertex_provider() -> Provider {
    let models = load_catalog_json(VERTEX_DATA);

    let mut api_key_auth = ApiKeyAuth::from_env("Google Cloud credentials", "google-vertex");
    api_key_auth.resolve = Arc::new(|credential, env| {
        let mut merged: BTreeMap<String, String> = credential
            .as_ref()
            .and_then(|c| c.env.clone())
            .unwrap_or_default();
        if let Some(req_env) = env {
            merged.extend(req_env);
        }

        let explicit_key = credential
            .as_ref()
            .and_then(|c| c.key.as_deref())
            .and_then(vertex_api_key)
            .map(str::to_owned);
        if let Some(key) = explicit_key {
            return Ok(Some(AuthResult {
                auth: ModelAuth {
                    api_key: Some(key),
                    headers: None,
                    base_url: None,
                },
                env: (!merged.is_empty()).then_some(merged),
                source: Some("stored credential".to_owned()),
            }));
        }

        if let Some(env_key) = get_provider_env("GOOGLE_CLOUD_API_KEY", Some(&merged))
            .and_then(|key| vertex_api_key(&key).map(str::to_owned))
        {
            return Ok(Some(AuthResult {
                auth: ModelAuth {
                    api_key: Some(env_key),
                    headers: None,
                    base_url: None,
                },
                env: (!merged.is_empty()).then_some(merged),
                source: Some("GOOGLE_CLOUD_API_KEY".to_owned()),
            }));
        }

        if vertex_project_location(Some(&merged)).is_ok()
            && has_vertex_adc_credentials(Some(&merged))
        {
            let source = if credential.is_some() {
                "stored credential"
            } else {
                "gcloud application default credentials"
            };
            return Ok(Some(AuthResult {
                auth: ModelAuth::default(),
                env: (!merged.is_empty()).then_some(merged),
                source: Some(source.to_owned()),
            }));
        }

        Ok(None)
    });

    create_provider(crate::models::CreateProviderOptions {
        id: "google-vertex".to_owned(),
        name: Some("Google Vertex AI".to_owned()),
        base_url: None,
        headers: None,
        auth: ProviderAuth::api_key(api_key_auth),
        models,
        fetch_models: None,
        filter_models: None,
        api: Some(ProviderApiConfig::Single(google_vertex_api())),
        classifiers: None,
    })
    .expect("built-in google-vertex provider configuration is valid")
}
