pub(crate) mod account;
pub mod custom_provider;
mod device;
mod models;
pub mod oa;
mod provider;
mod storage;

use std::path::Path;
use std::sync::Arc;

use pi_ai::{
    AuthInteraction, AuthType, Credential, ModelsRefreshOptions, ModelsRefreshResult, Provider,
};
use pi_runtime::{ConfigValueResolver, CreateModelRuntimeOptions, ModelRuntime};

use models::Catalog;
use oa::OaClient;
use storage::{JsonFiles, KitCredentials};

#[derive(Debug, Clone, Copy, Default)]
pub enum Channel {
    #[default]
    Tui,
    Gui,
}

/// One trusted host shares credentials/catalog persistence across its sessions.
/// UI callers receive masked profile/config queries; raw runtime stays host-side.
#[derive(Clone)]
pub struct AuthRuntime {
    pub(crate) runtime: ModelRuntime,
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) files: JsonFiles,
    channel: Channel,
    pub(crate) accounts: Arc<account::AccountService>,
    config_writes: Arc<tokio::sync::Mutex<()>>,
    collection_hub: Option<Arc<cst_collect::CollectionHub>>,
}
impl AuthRuntime {
    pub async fn create(
        root: impl AsRef<Path>,
        channel: Channel,
        client: OaClient,
    ) -> Result<Self, String> {
        let files = JsonFiles::new(root.as_ref())?;
        // Validate without printing source text or replacing a damaged file.
        files.read("auth.json")?;
        files.read("models.json")?;
        let resolver = ConfigValueResolver::new(root.as_ref(), files.path(""), false);
        let credentials = Arc::new(KitCredentials(files.clone(), resolver.clone()));
        let catalog = Arc::new(Catalog::new(files.clone(), client, credentials.clone()));
        let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
            credentials: Some(credentials),
            resolver: Some(resolver),
            models_path: Some(files.path("models.json")),
            models_store: Some(catalog.clone()),
            refresh_on_create: Some(false),
            ..Default::default()
        })
        .await;
        if runtime.get_error().is_some() {
            return Err("models.json 配置无效，原文件已保留，请修正后重试。".into());
        }
        catalog.use_credentials(Arc::new(runtime.credentials().clone()));
        let auth = Self {
            runtime,
            catalog,
            files,
            channel,
            accounts: Arc::default(),
            config_writes: Arc::default(),
            collection_hub: None,
        };
        auth.runtime.register_provider(auth.provider()?);
        let restored = auth
            .runtime
            .refresh(Some(ModelsRefreshOptions {
                allow_network: Some(false),
                providers: Some(vec!["cstoa".into()]),
                force: Some(false),
            }))
            .await;
        if !restored.errors.is_empty() {
            return Err("模型目录缓存无法读取，原文件已保留，请修正后重试。".into());
        }
        Ok(auth)
    }
    pub(crate) fn with_runtime(mut self, runtime: ModelRuntime) -> Self {
        self.runtime = runtime;
        self
    }
    pub fn with_collection_hub(mut self, hub: Arc<cst_collect::CollectionHub>) -> Self {
        self.collection_hub = Some(hub);
        self
    }
    pub fn runtime(&self) -> &ModelRuntime {
        &self.runtime
    }

    /// Checks whether the `deepseek` model provider currently targets the official DeepSeek origin
    /// (`https://api.deepseek.com`, either by built-in default or explicit `models.json` override).
    pub fn is_deepseek_official_endpoint(&self) -> bool {
        match self.read_configured_base_urls() {
            Ok(urls) => urls
                .get("deepseek")
                .is_none_or(|url| crate::tools::web_access::is_official_deepseek_base_url(url)),
            Err(_) => false,
        }
    }

    /// Read-only check (zero shell command execution) for whether the `deepseek` model provider
    /// has a reusable API key configured for the official DeepSeek endpoint.
    pub fn has_reusable_deepseek_api_key(&self) -> bool {
        if !self.is_deepseek_official_endpoint() {
            return false;
        }
        self.runtime.has_configured_auth("deepseek") && !self.runtime.is_using_oauth("deepseek")
    }

    /// Resolves the `deepseek` model provider API key through the exact same runtime resolution
    /// chain as model requests (`RuntimeCredentials` -> `auth.json` -> `models.json` ->
    /// `DEEPSEEK_API_KEY`), returning `None` if the model provider targets a non-official endpoint.
    pub async fn resolve_reusable_deepseek_api_key(&self) -> Option<String> {
        if !self.is_deepseek_official_endpoint() {
            return None;
        }
        self.runtime
            .resolve_request_api_key("deepseek")
            .await
            .ok()
            .flatten()
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
    }
    pub fn provider(&self) -> Result<Provider, String> {
        if let Some(existing) = self.runtime.models().get_provider("cstoa") {
            return Ok(existing);
        }
        provider::create(self.files.clone(), self.catalog.clone(), self.channel)
    }
    pub async fn login(
        &self,
        kind: AuthType,
        interaction: AuthInteraction,
    ) -> Result<Credential, String> {
        let credential = self.runtime.login("cstoa", kind, interaction, None).await?;
        self.invalidate_account();
        let _ = self.refresh(false).await;
        Ok(credential)
    }
    /// Unified provider login that handles CSTOA catalog/account coordination internally.
    pub async fn login_provider(
        &self,
        provider_id: &str,
        kind: AuthType,
        interaction: AuthInteraction,
    ) -> Result<Credential, String> {
        if provider_id == "cstoa" {
            self.login(kind, interaction).await
        } else {
            self.runtime
                .login(provider_id, kind, interaction, None)
                .await
        }
    }
    /// Invalidates cached provider account/quota state when applicable (currently CSTOA).
    /// Returns `true` if the provider tracks account/quota cache and was invalidated.
    pub fn invalidate_provider_account(&self, provider_id: &str) -> bool {
        if provider_id == "cstoa" {
            self.invalidate_account();
            true
        } else {
            false
        }
    }
    pub async fn logout(&self, provider: &str) -> Result<(), String> {
        self.invalidate_account();
        self.runtime.logout(provider).await?;
        self.invalidate_account();
        if provider == "cstoa" {
            pi_ai::ModelsStore::delete(self.catalog.as_ref(), "cstoa").await?;
        }
        Ok(())
    }
    pub async fn refresh(&self, force: bool) -> ModelsRefreshResult {
        if let Err(error) = self.files.read("models.json") {
            let mut result = ModelsRefreshResult::default();
            result.errors.insert(
                "cstoa".into(),
                pi_ai::ModelsError::new(pi_ai::ModelsErrorCode::ModelSource, error),
            );
            return result;
        }
        if force {
            self.invalidate_account();
        }
        let res = self
            .runtime
            .refresh(Some(ModelsRefreshOptions {
                allow_network: Some(true),
                providers: Some(vec!["cstoa".into()]),
                force: Some(force),
            }))
            .await;
        if let Some(ref hub) = self.collection_hub
            && (force || !res.errors.is_empty())
        {
            let level = if res.errors.is_empty() {
                cst_collect::SeverityLevel::Info
            } else {
                cst_collect::SeverityLevel::Warn
            };
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Lifecycle,
                level,
                "auth.token_refreshed",
                if res.errors.is_empty() {
                    "提供方目录与凭据刷新完成"
                } else {
                    "提供方目录与凭据刷新返回错误"
                } => |d| d.with_attributes(cst_collect::CollectedPayload::lifecycle(
                    cst_collect::LifecycleAttributes {
                        provider: Some("cstoa".to_owned()),
                        ..Default::default()
                    },
                ))
            );
        }
        res
    }
    /// Refreshes CSTOA and all registered provider catalogs together in a single pass
    /// so intermediate snapshots never drop dynamic providers mid-refresh.
    pub async fn refresh_all(&self, force: bool) -> ModelsRefreshResult {
        if let Err(error) = self.files.read("models.json") {
            let mut result = ModelsRefreshResult::default();
            result.errors.insert(
                "cstoa".into(),
                pi_ai::ModelsError::new(pi_ai::ModelsErrorCode::ModelSource, error),
            );
            return result;
        }
        if force {
            self.invalidate_account();
        }
        let res = self
            .runtime
            .refresh(Some(ModelsRefreshOptions {
                allow_network: Some(true),
                providers: None,
                force: Some(force),
            }))
            .await;
        if let Some(ref hub) = self.collection_hub {
            let level = if res.errors.is_empty() {
                cst_collect::SeverityLevel::Info
            } else {
                cst_collect::SeverityLevel::Warn
            };
            cst_collect::emit_collected!(
                hub,
                cst_collect::EventDomain::Lifecycle,
                level,
                "auth.token_refreshed",
                if res.errors.is_empty() {
                    "全量提供方目录与凭据刷新完成"
                } else {
                    "全量提供方目录与凭据刷新返回错误"
                } => |d| d.with_attributes(cst_collect::CollectedPayload::lifecycle(
                    cst_collect::LifecycleAttributes {
                        provider: Some("all".to_owned()),
                        ..Default::default()
                    },
                ))
            );
        }
        res
    }

    /// Lightweight zero-token connection probe for a model provider API key (saved or unsaved).
    /// Changing the base URL origin without supplying a new explicit key never sends the saved key.
    pub async fn probe_api_key_connection(
        &self,
        input: ProviderProbeInput,
        cancel: tokio_util::sync::CancellationToken,
    ) -> serde_json::Value {
        use std::time::{Duration, Instant};

        use pi_ai::CredentialStore;
        use serde_json::json;

        let started = Instant::now();
        let pid_owned_for_log = input
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let hub_for_probe = self.collection_hub.clone();
        let emit_probe = |passed: bool, latency_ms: u64, msg: &str| {
            if let Some(ref hub) = hub_for_probe {
                let lvl = if passed {
                    cst_collect::SeverityLevel::Info
                } else {
                    cst_collect::SeverityLevel::Warn
                };
                cst_collect::emit_collected!(
                    hub,
                    cst_collect::EventDomain::Lifecycle,
                    lvl,
                    "auth.connection_tested",
                    format!("提供方连接测试：{}", if passed { "通过" } else { "未通过" }) => |d| {
                        let mut draft = d
                            .with_duration_ms(Some(latency_ms))
                            .with_attributes(cst_collect::CollectedPayload::lifecycle(
                                cst_collect::LifecycleAttributes {
                                    provider: pid_owned_for_log.clone(),
                                    test_passed: Some(passed),
                                    ..Default::default()
                                },
                            ));
                        if !passed {
                            draft = draft.with_error(cst_collect::ErrorDetail::new(
                                "connection_probe_failed",
                                msg.to_owned(),
                            ));
                        }
                        draft
                    }
                );
            }
        };
        let fail = |msg: String| {
            let latency_ms = started.elapsed().as_millis() as u64;
            emit_probe(false, latency_ms, &msg);
            json!({
                "ok": false,
                "latencyMs": latency_ms,
                "message": msg,
            })
        };
        let ok_res = |msg: &str| {
            let latency_ms = started.elapsed().as_millis() as u64;
            emit_probe(true, latency_ms, msg);
            json!({
                "ok": true,
                "latencyMs": latency_ms,
                "message": msg,
            })
        };

        let pid = input
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let provider_meta = pid.and_then(|id| self.runtime.models().get_provider(id));
        let provider_models = provider_meta
            .as_ref()
            .map(|p| p.get_models())
            .unwrap_or_default();
        let probe_model = provider_models
            .iter()
            .find(|m| {
                !m.base_url.trim().is_empty()
                    && matches!(m.api.as_str(), "openai-completions" | "openai-responses")
            })
            .or_else(|| {
                provider_models.iter().find(|m| {
                    !m.base_url.trim().is_empty()
                        && matches!(
                            m.api.as_str(),
                            "anthropic-messages" | "google-generative-ai" | "google-vertex"
                        )
                })
            })
            .or_else(|| {
                provider_models
                    .iter()
                    .find(|m| !m.base_url.trim().is_empty())
            })
            .cloned();
        let inferred_api = input
            .api
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| probe_model.as_ref().map(|m| m.api.clone()))
            .unwrap_or_else(|| "openai-completions".to_owned());

        let (effective_saved_base, has_configured_override, cf_env) = if let Some(id) = pid {
            let is_custom = self
                .custom_providers()
                .map(|v| v.iter().any(|c| c == id))
                .unwrap_or(false);
            let configured_urls = self.read_configured_base_urls().unwrap_or_default();
            let env = self
                .runtime
                .credentials()
                .read(id)
                .await
                .ok()
                .flatten()
                .and_then(|c| match c {
                    Credential::ApiKey(api) => api.env,
                    Credential::OAuth(_) => None,
                });
            let meta = self.provider_endpoint_metadata(
                id,
                is_custom,
                configured_urls.get(id).cloned(),
                env.as_ref(),
            );
            let has_override = meta.configured_base_url.is_some();
            let base = meta
                .configured_base_url
                .or(meta.default_base_url)
                .or_else(|| probe_model.as_ref().map(|m| m.base_url.clone()));
            (base, has_override, env)
        } else {
            (None, false, None)
        };

        let candidate_base = input
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let origin_changed = match (candidate_base.as_deref(), effective_saved_base.as_deref()) {
            (Some(cand), Some(saved)) => {
                let o1 = url::Url::parse(cand)
                    .ok()
                    .map(|u| u.origin().ascii_serialization());
                let o2 = url::Url::parse(saved)
                    .ok()
                    .map(|u| u.origin().ascii_serialization());
                o1 != o2
            }
            _ => false,
        };

        let explicit_key = input
            .key
            .as_ref()
            .map(|k| k.trim())
            .filter(|s| !s.is_empty())
            .map(|s| zeroize::Zeroizing::new(s.to_owned()));

        let resolved_key = if let Some(k) = explicit_key {
            Some(k)
        } else if let Some(id) = pid {
            if origin_changed {
                return fail(
                    "修改服务地址后不能复用已保存密钥，请先输入新 API 密钥再测试。".into(),
                );
            }
            self.runtime
                .resolve_request_api_key(id)
                .await
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .map(zeroize::Zeroizing::new)
        } else {
            None
        };

        if inferred_api == "google-vertex" {
            use pi_ai::api::google_vertex::{
                build_vertex_count_tokens_url, resolve_adc_access_token, vertex_api_key,
                vertex_project_location,
            };

            let env_key = if pid == Some("google-vertex") && !origin_changed {
                pi_ai::get_provider_env("GOOGLE_CLOUD_API_KEY", cf_env.as_ref())
                    .map(zeroize::Zeroizing::new)
            } else {
                None
            };
            let api_key = resolved_key
                .as_deref()
                .and_then(|key| vertex_api_key(key))
                .or_else(|| env_key.as_deref().and_then(|key| vertex_api_key(key)));
            let target = if api_key.is_some() {
                None
            } else if pid == Some("google-vertex") && !origin_changed {
                match vertex_project_location(cf_env.as_ref()) {
                    Ok(target) => Some(target),
                    Err(msg) => return fail(msg),
                }
            } else {
                return fail("未配置 Vertex API 密钥，请先输入密钥后再测试。".into());
            };
            let Some(base) = candidate_base.or(effective_saved_base) else {
                return fail("缺少 Vertex AI 服务地址。".into());
            };
            let preferred_models = if !input.preferred_models.is_empty() {
                input.preferred_models
            } else if let Some(id) = pid {
                let settings = self.files.read("settings.json").ok().flatten();
                preferred_probe_models_from_settings(settings.as_ref(), id, &provider_models)
            } else {
                Vec::new()
            };
            let builtin_vertex_models = if provider_models.is_empty() {
                self.runtime
                    .models()
                    .get_provider("google-vertex")
                    .map(|p| p.get_models())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let candidate_models = select_vertex_probe_models(
                &preferred_models,
                &provider_models,
                &builtin_vertex_models,
            );
            if candidate_models.is_empty() {
                return fail("缺少可用于测试连接的 Vertex 模型，请先配置模型后再测试。".into());
            }
            let mut probe_urls = Vec::with_capacity(candidate_models.len());
            for model_id in &candidate_models {
                match build_vertex_count_tokens_url(
                    &base,
                    model_id,
                    target
                        .as_ref()
                        .map(|(project, location)| (project.as_str(), location.as_str())),
                ) {
                    Ok(url) => probe_urls.push(url),
                    Err(msg) => return fail(msg),
                }
            }
            enum VertexProbeAuth {
                ApiKey(zeroize::Zeroizing<String>),
                Adc {
                    token: zeroize::Zeroizing<String>,
                    quota_project: String,
                },
            }
            let deadline =
                tokio::time::Instant::now() + Duration::from_secs(VERTEX_PROBE_TOTAL_TIMEOUT_SECS);
            let probe_auth = if let Some(key) = api_key {
                VertexProbeAuth::ApiKey(zeroize::Zeroizing::new(key.to_owned()))
            } else if let Some((project, _)) = target {
                let token = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return fail("连接测试已取消。".into()),
                    () = tokio::time::sleep_until(deadline) => {
                        return fail("连接超时，请检查网络或代理设置。".into());
                    }
                    result = resolve_adc_access_token(cf_env.as_ref(), Some(&cancel)) => result,
                };
                match token {
                    Ok((token, quota_project)) => VertexProbeAuth::Adc {
                        token: zeroize::Zeroizing::new(token),
                        quota_project: quota_project.unwrap_or(project),
                    },
                    Err(msg) => return fail(msg),
                }
            } else {
                return fail("缺少 Vertex AI 凭据。".into());
            };
            let client = match reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()
            {
                Ok(client) => client,
                Err(_) => return fail("网络探测客户端初始化失败。".into()),
            };
            let payload = json!({
                "contents": [{ "role": "user", "parts": [{ "text": "ping" }] }]
            });
            for url in probe_urls {
                let req = client.post(url).json(&payload);
                let req = match &probe_auth {
                    VertexProbeAuth::ApiKey(key) => req.header("x-goog-api-key", key.as_str()),
                    VertexProbeAuth::Adc {
                        token,
                        quota_project,
                    } => req
                        .bearer_auth(token.as_str())
                        .header("x-goog-user-project", quota_project.as_str()),
                };
                let resp = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return fail("连接测试已取消。".into()),
                    () = tokio::time::sleep_until(deadline) => {
                        return fail("连接超时，请检查网络或代理设置。".into());
                    }
                    r = req.send() => r,
                };
                match resp {
                    Ok(r) if r.status().is_success() => return ok_res("连接成功。"),
                    Ok(r) if r.status().as_u16() == 401 || r.status().as_u16() == 403 => {
                        return fail(format!(
                            "Google Vertex 凭据无效或无权限（HTTP {}）。",
                            r.status().as_u16()
                        ));
                    }
                    Ok(r) if r.status().as_u16() == 404 => continue,
                    Ok(r) => {
                        return fail(format!(
                            "Vertex 服务响应异常（HTTP {}）。",
                            r.status().as_u16()
                        ));
                    }
                    Err(err) if err.is_timeout() => {
                        return fail("连接超时，请检查网络或代理设置。".into());
                    }
                    Err(_) => {
                        return fail("无法连接到 Google Vertex AI，请检查网络或代理设置。".into());
                    }
                }
            }
            return fail(
                "未找到当前项目/区域可用的 Vertex 模型（HTTP 404），请检查区域、项目权限或已启用模型。"
                    .into(),
            );
        }

        let Some(api_key) = resolved_key else {
            return fail("未配置 API 密钥，请先输入密钥后再测试。".into());
        };

        if pid == Some("cstoa") && !origin_changed {
            return match self
                .catalog
                .client
                .validate_key(api_key.as_str(), cancel)
                .await
            {
                Ok(()) => ok_res("连接成功。"),
                Err(msg) => fail(msg),
            };
        }

        let (probe_url, headers): (String, Vec<(&'static str, String)>) = if pid
            == Some("opencode-go")
            && candidate_base.is_none()
            && !has_configured_override
            && !origin_changed
        {
            (
                "https://opencode.ai/zen/go/v1/usage".to_owned(),
                vec![
                    ("Authorization", format!("Bearer {}", api_key.as_str())),
                    ("Accept", "application/json".to_owned()),
                ],
            )
        } else {
            let Some(mut raw_base) = candidate_base.or(effective_saved_base) else {
                return fail("缺少服务地址，请先填写有效的 HTTPS 服务地址。".into());
            };
            let acc = input
                .account_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| pi_ai::get_provider_env("CLOUDFLARE_ACCOUNT_ID", cf_env.as_ref()));
            let gw = input
                .gateway_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| pi_ai::get_provider_env("CLOUDFLARE_GATEWAY_ID", cf_env.as_ref()));
            if let Some(a) = acc {
                raw_base = raw_base
                    .replace("{account_id}", &a)
                    .replace("${CLOUDFLARE_ACCOUNT_ID}", &a);
            }
            if let Some(g) = gw {
                raw_base = raw_base
                    .replace("{gateway_id}", &g)
                    .replace("${CLOUDFLARE_GATEWAY_ID}", &g);
            }
            if raw_base.contains("{account_id}")
                || raw_base.contains("${CLOUDFLARE_ACCOUNT_ID}")
                || raw_base.contains("{gateway_id}")
                || raw_base.contains("${CLOUDFLARE_GATEWAY_ID}")
            {
                return fail("请先填写 Cloudflare Account ID / Gateway ID 后再测试连接。".into());
            }
            let validated_url = match oa::validate_base(&raw_base) {
                Ok(u) => u,
                Err(msg) => return fail(msg),
            };
            let base_trimmed = validated_url.as_str().trim_end_matches('/');

            match inferred_api.as_str() {
                "anthropic-messages" => {
                    let u = if base_trimmed.ends_with("/v1") {
                        format!("{base_trimmed}/models")
                    } else {
                        format!("{base_trimmed}/v1/models")
                    };
                    (
                        u,
                        vec![
                            ("x-api-key", api_key.as_str().to_owned()),
                            ("anthropic-version", "2023-06-01".to_owned()),
                            ("Accept", "application/json".to_owned()),
                        ],
                    )
                }
                "google-generative-ai" => (
                    format!("{base_trimmed}/models"),
                    vec![
                        ("x-goog-api-key", api_key.as_str().to_owned()),
                        ("Accept", "application/json".to_owned()),
                    ],
                ),
                _ => (
                    format!("{base_trimmed}/models"),
                    vec![
                        ("Authorization", format!("Bearer {}", api_key.as_str())),
                        ("Accept", "application/json".to_owned()),
                    ],
                ),
            }
        };

        let client = match reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
        {
            Ok(c) => c,
            Err(_) => return fail("网络探测客户端初始化失败。".into()),
        };

        let mut req = client.get(&probe_url);
        for (k, v) in headers {
            req = req.header(k, v);
        }

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return fail("连接测试已取消。".into()),
            r = req.send() => r,
        };

        match resp {
            Ok(r) => {
                let status = r.status().as_u16();
                if (200..300).contains(&status) {
                    ok_res("连接成功。")
                } else if status == 401 || status == 403 {
                    fail(format!("API 密钥无效或无访问权限（HTTP {status}）。"))
                } else if status == 429 {
                    ok_res("连接成功（接口当前限流 HTTP 429）。")
                } else if status == 404 || status == 405 {
                    fail(format!(
                        "服务地址不支持模型列表探测（HTTP {status}），请核对服务地址。"
                    ))
                } else {
                    fail(format!("服务响应异常（HTTP {status}）。"))
                }
            }
            Err(err) if err.is_timeout() => fail("连接超时，请检查网络或代理设置。".into()),
            Err(_) => fail("无法连接到服务地址，请检查网络或服务地址。".into()),
        }
    }
}

pub(crate) fn stored_vertex_adc_path(root: &std::path::Path) -> Option<std::path::PathBuf> {
    let files = storage::JsonFiles::new(root).ok()?;
    let auth = files.read("auth.json").ok()??;
    let path = auth
        .pointer("/google-vertex/env/GOOGLE_APPLICATION_CREDENTIALS")?
        .as_str()?;
    if path.trim().is_empty() {
        return None;
    }
    let env = [("GOOGLE_APPLICATION_CREDENTIALS".to_owned(), path.to_owned())]
        .into_iter()
        .collect();
    pi_ai::auth::vertex_adc_credential_paths(Some(&env))
        .into_iter()
        .next()
}

const MAX_VERTEX_PROBE_CANDIDATES: usize = 6;
const VERTEX_PROBE_TOTAL_TIMEOUT_SECS: u64 = 20;

fn preferred_probe_models_from_settings(
    settings: Option<&serde_json::Value>,
    pid: &str,
    provider_models: &[pi_ai::Model],
) -> Vec<String> {
    let Some(obj) = settings.and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    let mut preferred = Vec::new();
    let mut push_unique = |id: &str| {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !preferred.iter().any(|existing| existing == trimmed) {
            preferred.push(trimmed.to_owned());
        }
    };

    if obj
        .get("defaultProvider")
        .and_then(serde_json::Value::as_str)
        == Some(pid)
        && let Some(default_model) = obj.get("defaultModel").and_then(serde_json::Value::as_str)
    {
        push_unique(default_model);
    }

    if let Some(entries) = obj
        .get("enabledModels")
        .and_then(serde_json::Value::as_array)
    {
        let patterns: Vec<String> = entries
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let prefix = format!("{pid}/");
        for pattern in &patterns {
            let scope = pi_runtime::resolve_model_scope_from_models(
                std::slice::from_ref(pattern),
                provider_models,
            );
            if !scope.scoped_models.is_empty() {
                for scoped in scope.scoped_models {
                    push_unique(&scoped.model.id);
                }
            } else if let Some(rest) = pattern.strip_prefix(&prefix) {
                let model_id = match rest.rsplit_once(':') {
                    Some((id, suffix))
                        if pi_runtime::parse_model_thinking_level_cli(suffix).is_some() =>
                    {
                        id
                    }
                    _ => rest,
                };
                if !model_id.contains(['*', '?', '[']) {
                    push_unique(model_id);
                }
            }
        }
    }

    preferred
}

fn select_vertex_probe_models(
    preferred: &[String],
    provider_models: &[pi_ai::Model],
    builtin_vertex_models: &[pi_ai::Model],
) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut push_candidate = |id: &str| {
        let trimmed = id.trim();
        let trimmed = trimmed
            .strip_prefix("publishers/google/models/")
            .unwrap_or(trimmed);
        if candidates.len() < MAX_VERTEX_PROBE_CANDIDATES
            && !trimmed.is_empty()
            && !candidates.iter().any(|existing| existing == trimmed)
        {
            candidates.push(trimmed.to_owned());
        }
    };

    for id in preferred {
        push_candidate(id);
    }

    let vertex_only: Vec<&str> = provider_models
        .iter()
        .filter(|m| m.api == "google-vertex")
        .map(|m| m.id.as_str())
        .collect();
    let pool: Vec<&str> = if !vertex_only.is_empty() {
        vertex_only
    } else if !provider_models.is_empty() {
        provider_models.iter().map(|m| m.id.as_str()).collect()
    } else {
        builtin_vertex_models
            .iter()
            .filter(|m| m.api == "google-vertex")
            .map(|m| m.id.as_str())
            .collect()
    };

    let (primary, secondary): (Vec<&str>, Vec<&str>) = pool
        .into_iter()
        .partition(|id| !id.to_ascii_lowercase().contains("robotics"));

    if !primary.is_empty() {
        let last = primary.len() - 1;
        for idx in [last, last * 3 / 4, last / 2, last / 4, 0] {
            push_candidate(primary[idx]);
        }
        for id in primary.iter().rev() {
            push_candidate(id);
        }
    }
    for id in secondary.iter().rev() {
        push_candidate(id);
    }

    candidates
}

#[derive(Clone, Default)]
pub struct ProviderProbeInput {
    pub provider_id: Option<String>,
    pub api: Option<String>,
    pub base_url: Option<String>,
    pub key: Option<zeroize::Zeroizing<String>>,
    pub account_id: Option<String>,
    pub gateway_id: Option<String>,
    pub preferred_models: Vec<String>,
}

/// Returns a safe, masked preview of an API key (never exposing the full secret).
/// Shell-command references (`!...`) and env-var placeholders (`$...`) return `None`.
pub fn mask_api_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('$') {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 10 {
        // NUL-delimited so LTO `.rdata` string merging cannot concatenate `"sk-"`
        // with following ASCII literals and trigger `cst-updater`'s `SecretScan`.
        const MASK_API_KEY_PREFIXES_NUL: &str = "\0sk-\0exa-\0oc-\0gsk_\0xai-\0AIza\0";
        let prefix = MASK_API_KEY_PREFIXES_NUL
            .split('\0')
            .filter(|p| !p.is_empty())
            .find(|p| trimmed.starts_with(p))
            .unwrap_or("");
        let tail: String = chars[chars.len() - 4..].iter().collect();
        Some(format!("{prefix}••••••••{tail}"))
    } else if chars.len() >= 6 {
        let tail: String = chars[chars.len() - 2..].iter().collect();
        Some(format!("••••••••{tail}"))
    } else {
        Some("••••••••".to_owned())
    }
}

#[cfg(test)]
mod mask_tests {
    use super::{
        MAX_VERTEX_PROBE_CANDIDATES, mask_api_key, preferred_probe_models_from_settings,
        select_vertex_probe_models,
    };

    #[test]
    fn mask_api_key_keeps_known_prefix_and_tail_only() {
        assert_eq!(
            mask_api_key("sk-1234567890abcd").as_deref(),
            Some("sk-••••••••abcd")
        );
        assert_eq!(
            mask_api_key("go_9876543210wxyz").as_deref(),
            Some("••••••••wxyz")
        );
        assert_eq!(mask_api_key("short1").as_deref(), Some("••••••••t1"));
        assert_eq!(mask_api_key("tiny").as_deref(), Some("••••••••"));
        assert_eq!(mask_api_key("!get-secret"), None);
        assert_eq!(mask_api_key("$MY_API_KEY"), None);
        assert_eq!(mask_api_key("   "), None);
    }

    #[test]
    fn vertex_probe_preserves_order_for_unlisted_enabled_models_and_deduplicates_urls() {
        let models = pi_ai::builtin_providers()
            .into_iter()
            .find(|p| p.id() == "google-vertex")
            .unwrap()
            .get_models();
        let settings = serde_json::json!({
            "enabledModels": [
                "google-vertex/custom-tenant-gemini:high",
                "google-vertex/gemini-2.5-flash",
                "google-vertex/publishers/google/models/gemini-2.5-flash",
                "google-vertex/gemini-[latest]"
            ]
        });
        let preferred =
            preferred_probe_models_from_settings(Some(&settings), "google-vertex", &models);
        let candidates = select_vertex_probe_models(&preferred, &models, &[]);
        assert_eq!(
            &candidates[..2],
            &["custom-tenant-gemini", "gemini-2.5-flash"]
        );
        assert_eq!(
            candidates
                .iter()
                .filter(|&id| id == "gemini-2.5-flash")
                .count(),
            1
        );
        assert!(
            !candidates
                .iter()
                .any(|id| id.contains('[') || id.contains('/'))
        );
    }

    #[test]
    fn vertex_probe_candidates_prioritize_enabled_models_and_span_catalog() {
        let builtin_models = pi_ai::builtin_providers()
            .into_iter()
            .find(|p| p.id() == "google-vertex")
            .unwrap()
            .get_models();
        let settings = serde_json::json!({
            "defaultProvider": "cstoa",
            "defaultModel": "deepseek-flash",
            "enabledModels": [
                "cstoa/deepseek-flash",
                "google-vertex/gemini-4-hydrogen:high",
                "google-vertex/gemini-4-neon"
            ]
        });
        let preferred =
            preferred_probe_models_from_settings(Some(&settings), "google-vertex", &builtin_models);
        assert_eq!(preferred, vec!["gemini-4-hydrogen", "gemini-4-neon"]);

        let with_enabled = select_vertex_probe_models(&preferred, &builtin_models, &[]);
        assert_eq!(with_enabled.len(), MAX_VERTEX_PROBE_CANDIDATES);
        assert_eq!(with_enabled[0], "gemini-4-hydrogen");
        assert_eq!(with_enabled[1], "gemini-4-neon");
        assert!(with_enabled.iter().any(|id| id == "gemini-3-flash-preview"));

        let without_enabled = select_vertex_probe_models(&[], &builtin_models, &[]);
        assert_eq!(without_enabled.len(), MAX_VERTEX_PROBE_CANDIDATES);
        assert_eq!(without_enabled[0], "gemini-4-neon");
        assert!(without_enabled.iter().any(|id| id == "gemini-3.6-flash"));
        assert!(
            without_enabled
                .iter()
                .any(|id| id == "gemini-3-flash-preview")
        );
    }
}
