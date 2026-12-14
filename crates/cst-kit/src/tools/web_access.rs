use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use pi_runtime::{
    ConfigValueResolver, ConfigValueSource, is_command_config_value, is_config_value_configured,
};
use pi_session::ToolDefinition;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::json_result;
use super::ssrf::{HttpRequest, HttpTransport, NetworkPolicy, SafeHttpClient, SsrfConfig};

const CACHE_ENTRIES: usize = 32;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const ENTRY_BYTES: usize = 2 * 1024 * 1024;
const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const DEEPSEEK_MAX_QUERY_CHARS: usize = 128;
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WebSearchProvider {
    #[default]
    Exa,
    Deepseek,
}

impl WebSearchProvider {
    pub const ALL: [Self; 2] = [Self::Exa, Self::Deepseek];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exa => "exa",
            Self::Deepseek => "deepseek",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    Fast,
    #[default]
    Auto,
    Deep,
}

impl SearchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Auto => "auto",
            Self::Deep => "deep",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ContentMode {
    #[default]
    Highlights,
    Summary,
    Text,
}

impl ContentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Highlights => "highlights",
            Self::Summary => "summary",
            Self::Text => "text",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FetchStrategy {
    #[default]
    Auto,
    Provider,
    Direct,
}

impl FetchStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Provider => "provider",
            Self::Direct => "direct",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchDefaults {
    #[serde(default)]
    pub mode: SearchMode,
    #[serde(default = "default_num_results")]
    pub num_results: usize,
    #[serde(default)]
    pub content_mode: ContentMode,
    #[serde(default = "default_max_excerpt_chars")]
    pub max_excerpt_chars: usize,
    #[serde(default = "default_max_fetch_chars")]
    pub max_fetch_chars: usize,
    #[serde(default)]
    pub include_domains: Vec<String>,
    #[serde(default)]
    pub exclude_domains: Vec<String>,
}

impl Default for SearchDefaults {
    fn default() -> Self {
        Self {
            mode: SearchMode::Auto,
            num_results: default_num_results(),
            content_mode: ContentMode::Highlights,
            max_excerpt_chars: default_max_excerpt_chars(),
            max_fetch_chars: default_max_fetch_chars(),
            include_domains: Vec::new(),
            exclude_domains: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExaConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_exa_base_url")]
    pub base_url: String,
    #[serde(default = "default_true")]
    pub allow_free_mcp_fallback: bool,
    #[serde(default)]
    pub deep_search_enabled: bool,
    #[serde(default = "default_exa_type")]
    pub default_type: String,
    #[serde(default = "default_exa_deep_type")]
    pub deep_type: String,
    #[serde(default = "default_exa_content_view")]
    pub content_view: String,
    #[serde(default = "default_exa_max_age_hours")]
    pub max_age_hours: Option<i64>,
    #[serde(default = "default_exa_verbosity")]
    pub text_verbosity: String,
    #[serde(default)]
    pub moderation: bool,
}

impl Default for ExaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_key: String::new(),
            base_url: default_exa_base_url(),
            allow_free_mcp_fallback: true,
            deep_search_enabled: false,
            default_type: default_exa_type(),
            deep_type: default_exa_deep_type(),
            content_view: default_exa_content_view(),
            max_age_hours: default_exa_max_age_hours(),
            text_verbosity: default_exa_verbosity(),
            moderation: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeepSeekConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_true")]
    pub reuse_model_api_key: bool,
    #[serde(default = "default_deepseek_base_url")]
    pub base_url: String,
    #[serde(default = "default_deepseek_count")]
    pub default_count: usize,
    #[serde(default)]
    pub need_content: bool,
    #[serde(default = "default_true")]
    pub send_original_question: bool,
    #[serde(default)]
    pub localization: String,
    #[serde(default = "default_languages")]
    pub languages: Vec<String>,
    #[serde(default)]
    pub min_rerank_score: f64,
    #[serde(default = "default_max_qps")]
    pub max_qps: u32,
}

impl Default for DeepSeekConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_key: String::new(),
            reuse_model_api_key: true,
            base_url: default_deepseek_base_url(),
            default_count: default_deepseek_count(),
            need_content: false,
            send_original_question: true,
            localization: String::new(),
            languages: default_languages(),
            min_rerank_score: 0.0,
            max_qps: default_max_qps(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersConfig {
    #[serde(default)]
    pub exa: ExaConfig,
    #[serde(default)]
    pub deepseek: DeepSeekConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_provider_order")]
    pub provider_order: Vec<WebSearchProvider>,
    #[serde(default)]
    pub default_provider: WebSearchProvider,
    #[serde(default)]
    pub fallback_provider: Option<WebSearchProvider>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_deep_timeout_ms")]
    pub deep_timeout_ms: u64,
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent: usize,
    #[serde(default)]
    pub fetch_strategy: FetchStrategy,
    #[serde(default)]
    pub ssrf: SsrfConfig,
    #[serde(default)]
    pub defaults: SearchDefaults,
    #[serde(default)]
    pub providers: ProvidersConfig,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            version: default_version(),
            enabled: true,
            provider_order: default_provider_order(),
            default_provider: WebSearchProvider::Exa,
            fallback_provider: Some(WebSearchProvider::Deepseek),
            timeout_ms: default_timeout_ms(),
            deep_timeout_ms: default_deep_timeout_ms(),
            max_concurrent: default_max_concurrent(),
            fetch_strategy: FetchStrategy::Auto,
            ssrf: SsrfConfig::default(),
            defaults: SearchDefaults::default(),
            providers: ProvidersConfig::default(),
        }
    }
}

fn default_version() -> u32 {
    2
}
fn default_provider_order() -> Vec<WebSearchProvider> {
    WebSearchProvider::ALL.to_vec()
}
fn default_true() -> bool {
    true
}
fn default_timeout_ms() -> u64 {
    30_000
}
fn default_deep_timeout_ms() -> u64 {
    60_000
}
fn default_max_concurrent() -> usize {
    3
}
fn default_num_results() -> usize {
    5
}
fn default_max_excerpt_chars() -> usize {
    2_000
}
fn default_max_fetch_chars() -> usize {
    8_000
}
fn default_exa_base_url() -> String {
    "https://api.exa.ai".to_owned()
}
fn default_exa_type() -> String {
    "auto".to_owned()
}
fn default_exa_deep_type() -> String {
    "deep".to_owned()
}
fn default_exa_content_view() -> String {
    "highlights".to_owned()
}
fn default_exa_max_age_hours() -> Option<i64> {
    Some(24)
}
fn default_exa_verbosity() -> String {
    "compact".to_owned()
}
fn default_deepseek_base_url() -> String {
    "https://api.deepseek.com".to_owned()
}
fn default_deepseek_count() -> usize {
    8
}
fn default_languages() -> Vec<String> {
    vec!["zh".to_owned(), "en".to_owned()]
}
fn default_max_qps() -> u32 {
    5
}

impl WebSearchConfig {
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) if bytes.len() <= MAX_CONFIG_BYTES => bytes,
            Ok(_) => return Err("联网检索配置超过 64 KiB。".into()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err("联网检索配置无法读取，请检查 web-search.json。".into()),
        };
        let raw: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "联网检索配置无法读取，请检查 web-search.json。")?;
        Self::from_json_value(raw)
    }

    pub fn from_json_value(raw: Value) -> Result<Self, String> {
        let Some(obj) = raw.as_object() else {
            return Err("联网检索配置必须是 JSON 对象。".into());
        };
        let is_v2 = obj.is_empty()
            || obj.get("version").and_then(Value::as_u64) == Some(2)
            || obj.contains_key("providers")
            || obj.contains_key("defaultProvider")
            || obj.contains_key("providerOrder");
        if !is_v2 {
            return Err("联网检索配置格式无效，请检查 web-search.json。".into());
        }
        let has_explicit_order = obj.contains_key("providerOrder");
        let mut config = serde_json::from_value::<Self>(raw)
            .map_err(|_| "联网检索配置格式无效，请检查 web-search.json。")?;
        config.version = 2;
        if has_explicit_order {
            config.normalize_provider_order();
        } else {
            config.sync_provider_order_from_legacy();
        }
        if config.providers.exa.api_key.trim().is_empty() {
            config.providers.exa.deep_search_enabled = false;
        }
        config.validate()?;
        Ok(config)
    }

    pub fn effective_provider_order(&self) -> Vec<WebSearchProvider> {
        let mut order = Vec::with_capacity(WebSearchProvider::ALL.len());
        for &p in &self.provider_order {
            if !order.contains(&p) {
                order.push(p);
            }
        }
        for &p in &WebSearchProvider::ALL {
            if !order.contains(&p) {
                order.push(p);
            }
        }
        order
    }

    pub fn is_provider_enabled(&self, provider: WebSearchProvider) -> bool {
        match provider {
            WebSearchProvider::Exa => self.providers.exa.enabled,
            WebSearchProvider::Deepseek => self.providers.deepseek.enabled,
        }
    }

    pub fn normalize_provider_order(&mut self) {
        self.provider_order = self.effective_provider_order();
        self.default_provider = self.provider_order[0];
        self.fallback_provider = self.provider_order.get(1).copied();
    }

    fn sync_provider_order_from_legacy(&mut self) {
        let mut order = vec![self.default_provider];
        if let Some(fb) = self.fallback_provider
            && !order.contains(&fb)
        {
            order.push(fb);
        }
        for &p in &WebSearchProvider::ALL {
            if !order.contains(&p) {
                order.push(p);
            }
        }
        self.provider_order = order;
        self.default_provider = self.provider_order[0];
        self.fallback_provider = self.provider_order.get(1).copied();
    }

    pub fn validate(&self) -> Result<(), String> {
        if self
            .ssrf
            .allow_ranges
            .iter()
            .any(|range| range != "198.18.0.0/15")
        {
            return Err("联网检索 SSRF 放行列表仅允许 198.18.0.0/15。".into());
        }
        if !(1_000..=180_000).contains(&self.timeout_ms) {
            return Err("常规超时 timeoutMs 须在 1000–180000 毫秒之间。".into());
        }
        if !(5_000..=180_000).contains(&self.deep_timeout_ms) {
            return Err("深度检索超时 deepTimeoutMs 须在 5000–180000 毫秒之间。".into());
        }
        if !(1..=5).contains(&self.max_concurrent) {
            return Err("最大并发数 maxConcurrent 须在 1–5 之间。".into());
        }
        if !(1..=20).contains(&self.defaults.num_results) {
            return Err("默认检索条数 numResults 须在 1–20 之间。".into());
        }
        if !matches!(
            self.providers.exa.default_type.as_str(),
            "lite" | "auto" | "deep-lite" | "deep"
        ) {
            return Err("Exa defaultType 仅支持 lite、auto、deep-lite 或 deep。".into());
        }
        if !matches!(self.providers.exa.deep_type.as_str(), "deep" | "deep-lite") {
            return Err("Exa deepType 仅支持 deep 或 deep-lite。".into());
        }
        if !matches!(
            self.providers.exa.content_view.as_str(),
            "highlights" | "text" | "summary"
        ) {
            return Err("Exa contentView 仅支持 highlights、text 或 summary。".into());
        }
        if !matches!(
            self.providers.exa.text_verbosity.as_str(),
            "compact" | "standard" | "full"
        ) {
            return Err("Exa textVerbosity 仅支持 compact、standard 或 full。".into());
        }
        if !(1..=50).contains(&self.providers.deepseek.default_count) {
            return Err("DeepSeek defaultCount 须在 1–50 之间。".into());
        }
        if !self.providers.deepseek.min_rerank_score.is_finite()
            || !(0.0..=3.0).contains(&self.providers.deepseek.min_rerank_score)
        {
            return Err("DeepSeek minRerankScore 须在 0.0–3.0 之间。".into());
        }
        if !self.providers.deepseek.localization.trim().is_empty()
            && self
                .providers
                .deepseek
                .localization
                .trim()
                .parse::<std::net::IpAddr>()
                .is_err()
        {
            return Err("DeepSeek localization 必须是合法的 IP 地址。".into());
        }
        let policy = NetworkPolicy {
            allow_tun: !self.ssrf.allow_ranges.is_empty(),
        };
        validate_https_base_url(&policy, &self.providers.exa.base_url, "Exa")?;
        validate_https_base_url(&policy, &self.providers.deepseek.base_url, "DeepSeek")?;
        Ok(())
    }

    pub fn apply_patch(&mut self, mut patch: Value) -> Result<(), String> {
        let Some(obj) = patch.as_object_mut() else {
            return Err("联网检索配置补丁必须是 JSON 对象。".into());
        };
        let old_exa_origin = base_url_origin(&self.providers.exa.base_url);
        let old_ds_origin = base_url_origin(&self.providers.deepseek.base_url);
        let old_exa_has_key = !self.providers.exa.api_key.trim().is_empty();
        let old_ds_has_key = !self.providers.deepseek.api_key.trim().is_empty();
        let old_exa_tail = mask_tail(self.providers.exa.api_key.trim());
        let old_ds_tail = mask_tail(self.providers.deepseek.api_key.trim());

        let mut exa_explicit_key = false;
        let mut exa_clear_key = false;
        let mut exa_explicit_deep_true = false;
        let mut ds_explicit_key = false;
        let mut ds_clear_key = false;
        let mut ds_explicit_reuse_true = false;
        let patch_has_order = obj.contains_key("providerOrder");
        let patch_has_legacy_provider =
            obj.contains_key("defaultProvider") || obj.contains_key("fallbackProvider");

        if let Some(providers_obj) = obj.get_mut("providers").and_then(Value::as_object_mut) {
            if let Some(exa_obj) = providers_obj.get_mut("exa").and_then(Value::as_object_mut) {
                (exa_explicit_key, exa_clear_key) =
                    sanitize_provider_key_patch(exa_obj, old_exa_tail.as_deref(), "Exa")?;
                exa_explicit_deep_true =
                    exa_obj.get("deepSearchEnabled") == Some(&Value::Bool(true));
            }
            if let Some(ds_obj) = providers_obj
                .get_mut("deepseek")
                .and_then(Value::as_object_mut)
            {
                (ds_explicit_key, ds_clear_key) =
                    sanitize_provider_key_patch(ds_obj, old_ds_tail.as_deref(), "DeepSeek")?;
                ds_explicit_reuse_true = ds_obj.get("reuseModelApiKey") == Some(&Value::Bool(true));
            }
        }

        let mut current = serde_json::to_value(&*self).map_err(|_| "联网检索配置编码失败。")?;
        merge_json_patch(&mut current, obj);
        let mut next: Self =
            serde_json::from_value(current).map_err(|_| "联网检索配置字段类型或枚举值无效。")?;
        next.version = 2;
        if patch_has_order {
            next.normalize_provider_order();
        } else if patch_has_legacy_provider {
            next.sync_provider_order_from_legacy();
        } else {
            next.normalize_provider_order();
        }
        if exa_clear_key {
            next.providers.exa.api_key.clear();
            next.providers.exa.deep_search_enabled = false;
        } else {
            next.providers.exa.api_key = next.providers.exa.api_key.trim().to_owned();
        }
        if next.providers.exa.api_key.is_empty() {
            if exa_explicit_deep_true {
                return Err("配置 Exa API Key 后才能启用深度检索。".into());
            }
            next.providers.exa.deep_search_enabled = false;
        }
        next.providers.exa.base_url = next
            .providers
            .exa
            .base_url
            .trim()
            .trim_end_matches('/')
            .to_owned();
        if ds_clear_key {
            next.providers.deepseek.api_key.clear();
        } else {
            next.providers.deepseek.api_key = next.providers.deepseek.api_key.trim().to_owned();
        }
        next.providers.deepseek.base_url = next
            .providers
            .deepseek
            .base_url
            .trim()
            .trim_end_matches('/')
            .to_owned();

        next.validate()?;

        if base_url_origin(&next.providers.exa.base_url) != old_exa_origin
            && old_exa_has_key
            && !exa_explicit_key
            && !exa_clear_key
        {
            return Err(
                "修改 Exa baseUrl 时不得复用旧 API Key，请提供新 apiKey 或设置 clearApiKey: true。"
                    .into(),
            );
        }
        if base_url_origin(&next.providers.deepseek.base_url) != old_ds_origin
            && old_ds_has_key
            && !ds_explicit_key
            && !ds_clear_key
        {
            return Err(
                "修改 DeepSeek baseUrl 时不得复用旧 API Key，请提供新 apiKey 或设置 clearApiKey: true。"
                    .into(),
            );
        }
        if !is_official_deepseek_base_url(&next.providers.deepseek.base_url) {
            if ds_explicit_reuse_true {
                return Err("仅官方 https://api.deepseek.com 地址支持复用模型 API Key。".into());
            }
            next.providers.deepseek.reuse_model_api_key = false;
        }

        let encoded = serde_json::to_vec_pretty(&next).map_err(|_| "联网检索配置编码失败。")?;
        if encoded.len() > MAX_CONFIG_BYTES {
            return Err("联网检索配置超过 64 KiB 上限。".into());
        }
        *self = next;
        Ok(())
    }

    pub fn masked_view(&self, config_dir: Option<&Path>) -> Value {
        let official_base = is_official_deepseek_base_url(&self.providers.deepseek.base_url);
        let model_key_available =
            official_base && has_standalone_deepseek_model_api_key(config_dir);
        self.masked_view_inner(model_key_available)
    }

    pub fn masked_view_with_auth(&self, auth: &crate::auth::AuthRuntime) -> Value {
        let official_base = is_official_deepseek_base_url(&self.providers.deepseek.base_url);
        let model_key_available = official_base && auth.has_reusable_deepseek_api_key();
        self.masked_view_inner(model_key_available)
    }

    fn masked_view_inner(&self, model_key_available: bool) -> Value {
        let mut val = serde_json::to_value(self).unwrap_or_else(|_| json!({}));
        if let Some(exa) = val
            .pointer_mut("/providers/exa")
            .and_then(Value::as_object_mut)
        {
            let key = self.providers.exa.api_key.trim();
            exa.remove("apiKey");
            exa.insert("hasApiKey".into(), json!(!key.is_empty()));
            exa.insert("apiKeyTail".into(), json!(mask_tail(key)));
        }
        if let Some(ds) = val
            .pointer_mut("/providers/deepseek")
            .and_then(Value::as_object_mut)
        {
            let key = self.providers.deepseek.api_key.trim();
            ds.remove("apiKey");
            ds.insert("hasApiKey".into(), json!(!key.is_empty()));
            ds.insert("apiKeyTail".into(), json!(mask_tail(key)));
            ds.insert(
                "resolvedModelApiKey".into(),
                json!(self.providers.deepseek.reuse_model_api_key && model_key_available),
            );
        }
        val
    }
}

fn validate_https_base_url(
    policy: &NetworkPolicy,
    raw: &str,
    label: &str,
) -> Result<url::Url, String> {
    let url = policy
        .validate_url(raw.trim())
        .map_err(|_| format!("{label} baseUrl 无效或不满足网络安全策略。"))?;
    if url.scheme() != "https" {
        return Err(format!("{label} baseUrl 仅允许使用 HTTPS 协议。"));
    }
    Ok(url)
}

fn base_url_origin(raw: &str) -> Option<String> {
    url::Url::parse(raw.trim())
        .ok()
        .map(|u| u.origin().ascii_serialization())
}

pub(crate) fn is_official_deepseek_base_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("api.deepseek.com"))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn looks_like_masked_key(candidate: &str, existing_tail: Option<&str>) -> bool {
    if candidate.contains("****") || candidate.contains("•••") || candidate.contains("...") {
        return true;
    }
    if let Some(tail) = existing_tail
        && !tail.is_empty()
        && candidate == tail
    {
        return true;
    }
    false
}

fn sanitize_provider_key_patch(
    obj: &mut Map<String, Value>,
    existing_tail: Option<&str>,
    label: &str,
) -> Result<(bool, bool), String> {
    let clear = match obj.remove("clearApiKey") {
        None => false,
        Some(Value::Bool(b)) => b,
        Some(_) => return Err(format!("{label} clearApiKey 必须是布尔值。")),
    };
    let explicit = match obj.get("apiKey") {
        None => false,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if clear {
                return Err(format!("{label} 不能同时设置 clearApiKey 与 apiKey。"));
            }
            if trimmed.is_empty() {
                return Err(format!(
                    "{label} apiKey 不能为空；如需清除请传 clearApiKey: true。"
                ));
            }
            if looks_like_masked_key(trimmed, existing_tail) {
                return Err(format!("{label} apiKey 疑似脱敏占位值，已拒绝写入。"));
            }
            true
        }
        Some(_) => return Err(format!("{label} apiKey 必须是字符串。")),
    };
    Ok((explicit, clear))
}

fn mask_tail(key: &str) -> Option<String> {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() >= 8 {
        Some(chars[chars.len() - 4..].iter().collect())
    } else {
        None
    }
}

fn merge_json_patch(target: &mut Value, patch: &Map<String, Value>) {
    let Some(dst) = target.as_object_mut() else {
        return;
    };
    for (k, v) in patch {
        if let (Some(sub_patch), Some(existing)) = (v.as_object(), dst.get_mut(k))
            && existing.is_object()
        {
            merge_json_patch(existing, sub_patch);
        } else {
            dst.insert(k.clone(), v.clone());
        }
    }
}

fn read_json_object_file(path: &Path) -> Result<Option<Value>, ()> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let trimmed = raw.trim_start_matches('\u{feff}');
            let val: Value = serde_json::from_str(trimmed).map_err(|_| ())?;
            if val.is_object() {
                Ok(Some(val))
            } else {
                Err(())
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn extract_env_map(entry: &Value) -> Option<BTreeMap<String, String>> {
    let obj = entry.get("env")?.as_object()?;
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            map.insert(k.clone(), s.to_owned());
        }
    }
    (!map.is_empty()).then_some(map)
}

/// Checks `models.json` when no `AuthRuntime` is attached: returns `false` if `models.json` is
/// unreadable/invalid or explicitly redirects `deepseek` to a non-official endpoint.
fn standalone_deepseek_models_entry(config_dir: Option<&Path>) -> Result<Option<Value>, ()> {
    let Some(dir) = config_dir else {
        return Ok(None);
    };
    let Some(models_val) = read_json_object_file(&dir.join("models.json"))? else {
        return Ok(None);
    };
    let Some(ds) = models_val
        .get("providers")
        .and_then(|p| p.get("deepseek"))
        .cloned()
    else {
        return Ok(None);
    };
    if let Some(base_url) = ds
        .get("baseUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !is_official_deepseek_base_url(base_url)
    {
        return Err(());
    }
    Ok(Some(ds))
}

/// Standalone read-only check (zero shell command execution) aligned with `ModelRuntime`:
/// `auth.json` -> `models.json` -> `DEEPSEEK_API_KEY` env fallback.
fn has_standalone_deepseek_model_api_key(config_dir: Option<&Path>) -> bool {
    let Ok(models_ds) = standalone_deepseek_models_entry(config_dir) else {
        return false;
    };
    if let Some(dir) = config_dir
        && let Ok(Some(auth_val)) = read_json_object_file(&dir.join("auth.json"))
        && let Some(ds) = auth_val.get("deepseek")
    {
        if ds.get("type").and_then(Value::as_str) == Some("oauth") {
            return false;
        }
        if let Some(raw_key) = ds
            .get("key")
            .or_else(|| ds.get("apiKey"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let env = extract_env_map(ds);
            if is_command_config_value(raw_key) || is_config_value_configured(raw_key, env.as_ref())
            {
                return true;
            }
        }
    }
    if let Some(ds) = models_ds
        && let Some(raw_key) = ds
            .get("apiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && (is_command_config_value(raw_key) || is_config_value_configured(raw_key, None))
    {
        return true;
    }
    pi_ai::get_env_api_key("deepseek", None).is_some()
}

/// Standalone async fallback aligned with `ModelRuntime::resolve_request_api_key`:
/// `auth.json` -> `models.json` -> `DEEPSEEK_API_KEY` env fallback.
async fn resolve_standalone_deepseek_model_api_key(config_dir: Option<&Path>) -> Option<String> {
    let Ok(models_ds) = standalone_deepseek_models_entry(config_dir) else {
        return None;
    };
    if let Some(dir) = config_dir {
        let resolver = ConfigValueResolver::new(dir, dir, false);
        if let Ok(Some(auth_val)) = read_json_object_file(&dir.join("auth.json"))
            && let Some(ds) = auth_val.get("deepseek")
        {
            if ds.get("type").and_then(Value::as_str) == Some("oauth") {
                return None;
            }
            if let Some(raw_key) = ds
                .get("key")
                .or_else(|| ds.get("apiKey"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let env = extract_env_map(ds);
                if let Ok(Some(resolved)) = resolver
                    .resolve_async(raw_key.to_owned(), env, ConfigValueSource::Global)
                    .await
                {
                    let trimmed = resolved.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_owned());
                    }
                }
            }
        }
        if let Some(ds) = models_ds
            && let Some(raw_key) = ds
                .get("apiKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            && let Ok(Some(resolved)) = resolver
                .resolve_async(raw_key.to_owned(), None, ConfigValueSource::Global)
                .await
        {
            let trimmed = resolved.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    pi_ai::get_env_api_key("deepseek", None)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[derive(Clone)]
struct CachedContent {
    id: String,
    text: String,
    created: Instant,
}

#[derive(Clone)]
pub struct WebAccess {
    config_path: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    auth: Option<crate::auth::AuthRuntime>,
    static_config: WebSearchConfig,
    transport_override: Option<Arc<dyn HttpTransport>>,
    hub: Option<Arc<cst_collect::CollectionHub>>,
    cache: Arc<Mutex<VecDeque<CachedContent>>>,
    limiter: Arc<Mutex<(usize, Arc<Semaphore>)>>,
}

impl WebAccess {
    pub fn from_config(path: &Path) -> Result<Self, String> {
        let config = WebSearchConfig::load_from_file(path)?;
        let cap = config.max_concurrent.clamp(1, 5);
        Ok(Self {
            config_path: Some(path.to_path_buf()),
            config_dir: path.parent().map(Path::to_path_buf),
            auth: None,
            static_config: config,
            transport_override: None,
            hub: None,
            cache: Arc::new(Mutex::new(VecDeque::new())),
            limiter: Arc::new(Mutex::new((cap, Arc::new(Semaphore::new(cap))))),
        })
    }

    pub fn from_config_with_auth(
        path: &Path,
        auth: crate::auth::AuthRuntime,
    ) -> Result<Self, String> {
        Ok(Self::from_config(path)?.with_auth(auth))
    }

    pub fn with_auth(mut self, auth: crate::auth::AuthRuntime) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn with_collection_hub(mut self, hub: Arc<cst_collect::CollectionHub>) -> Self {
        self.hub = Some(hub);
        self
    }

    /// Transport injection keeps contract tests offline and lets embedders own HTTP lifecycles.
    pub fn with_transport(transport: Arc<dyn HttpTransport>) -> Self {
        Self::with_transport_and_config(transport, WebSearchConfig::default())
    }

    pub fn with_transport_and_config(
        transport: Arc<dyn HttpTransport>,
        config: WebSearchConfig,
    ) -> Self {
        let cap = config.max_concurrent.clamp(1, 5);
        Self {
            config_path: None,
            config_dir: None,
            auth: None,
            static_config: config,
            transport_override: Some(transport),
            hub: None,
            cache: Arc::new(Mutex::new(VecDeque::new())),
            limiter: Arc::new(Mutex::new((cap, Arc::new(Semaphore::new(cap))))),
        }
    }

    pub fn with_transport_override(mut self, transport: Arc<dyn HttpTransport>) -> Self {
        self.transport_override = Some(transport);
        self
    }

    fn semaphore_for(&self, max_concurrent: usize) -> Arc<Semaphore> {
        let cap = max_concurrent.clamp(1, 5);
        if let Ok(mut guard) = self.limiter.lock() {
            if guard.0 != cap {
                *guard = (cap, Arc::new(Semaphore::new(cap)));
            }
            return guard.1.clone();
        }
        Arc::new(Semaphore::new(cap))
    }

    fn effective_config(&self) -> Result<WebSearchConfig, String> {
        if let Some(path) = &self.config_path {
            WebSearchConfig::load_from_file(path)
        } else {
            Ok(self.static_config.clone())
        }
    }

    fn transport_for(&self, config: &WebSearchConfig) -> Result<Arc<dyn HttpTransport>, String> {
        if let Some(t) = &self.transport_override {
            return Ok(t.clone());
        }
        if cst_os::is_offline_env_enabled() {
            return Err("离线模式下无法联网检索。".into());
        }
        let policy = NetworkPolicy {
            allow_tun: !config.ssrf.allow_ranges.is_empty(),
        };
        Ok(Arc::new(
            SafeHttpClient::new(policy).with_collection_hub(self.hub.clone()),
        ))
    }

    async fn resolve_deepseek_key(&self, config: &WebSearchConfig) -> Option<String> {
        let direct = config.providers.deepseek.api_key.trim();
        if !direct.is_empty() {
            return Some(direct.to_owned());
        }
        if config.providers.deepseek.reuse_model_api_key
            && is_official_deepseek_base_url(&config.providers.deepseek.base_url)
        {
            if let Some(auth) = &self.auth {
                return auth.resolve_reusable_deepseek_api_key().await;
            }
            return resolve_standalone_deepseek_model_api_key(self.config_dir.as_deref()).await;
        }
        None
    }

    fn store(&self, text: String) -> Result<String, String> {
        let text = clip_bytes(&text, ENTRY_BYTES).to_owned();
        let id = uuid::Uuid::new_v4().to_string();
        let mut cache = self.cache.lock().map_err(|_| "检索缓存不可用。")?;
        cache.retain(|item| item.created.elapsed() < CACHE_TTL);
        while cache.len() >= CACHE_ENTRIES
            || cache.iter().map(|item| item.text.len()).sum::<usize>() + text.len() > CACHE_BYTES
        {
            cache.pop_front();
        }
        cache.push_back(CachedContent {
            id: id.clone(),
            text,
            created: Instant::now(),
        });
        Ok(id)
    }

    pub async fn probe_provider(
        &self,
        provider: WebSearchProvider,
        candidate_api_key: Option<String>,
        candidate_base_url: Option<String>,
        candidate_reuse_model_key: Option<bool>,
        candidate_clear_api_key: bool,
        cancel: CancellationToken,
    ) -> Value {
        let started = Instant::now();
        if candidate_clear_api_key && candidate_api_key.is_some() {
            return json!({
                "ok": false,
                "provider": provider.as_str(),
                "latencyMs": started.elapsed().as_millis() as u64,
                "message": "不能同时清除并设置测试用 API 密钥。",
            });
        }
        let mut config = match self.effective_config() {
            Ok(c) => c,
            Err(err) => {
                return json!({
                    "ok": false,
                    "provider": provider.as_str(),
                    "latencyMs": started.elapsed().as_millis() as u64,
                    "message": err,
                });
            }
        };
        match provider {
            WebSearchProvider::Exa => {
                let old_origin = base_url_origin(&config.providers.exa.base_url);
                let old_tail = mask_tail(config.providers.exa.api_key.trim());
                if candidate_clear_api_key {
                    config.providers.exa.api_key.clear();
                }
                let explicit_key = match candidate_api_key {
                    Some(k) => {
                        let t = k.trim();
                        if t.is_empty() || looks_like_masked_key(t, old_tail.as_deref()) {
                            return json!({
                                "ok": false,
                                "provider": provider.as_str(),
                                "latencyMs": started.elapsed().as_millis() as u64,
                                "message": "测试用 Exa apiKey 无效或为脱敏占位值。",
                            });
                        }
                        config.providers.exa.api_key = t.to_owned();
                        true
                    }
                    None => false,
                };
                if let Some(u) = candidate_base_url {
                    let trimmed = u.trim().trim_end_matches('/').to_owned();
                    if base_url_origin(&trimmed) != old_origin && !explicit_key {
                        config.providers.exa.api_key.clear();
                    }
                    config.providers.exa.base_url = trimmed;
                }
            }
            WebSearchProvider::Deepseek => {
                let old_origin = base_url_origin(&config.providers.deepseek.base_url);
                let old_tail = mask_tail(config.providers.deepseek.api_key.trim());
                if candidate_clear_api_key {
                    config.providers.deepseek.api_key.clear();
                }
                let explicit_key = match candidate_api_key {
                    Some(k) => {
                        let t = k.trim();
                        if t.is_empty() || looks_like_masked_key(t, old_tail.as_deref()) {
                            return json!({
                                "ok": false,
                                "provider": provider.as_str(),
                                "latencyMs": started.elapsed().as_millis() as u64,
                                "message": "测试用 DeepSeek apiKey 无效或为脱敏占位值。",
                            });
                        }
                        config.providers.deepseek.api_key = t.to_owned();
                        true
                    }
                    None => false,
                };
                if let Some(reuse) = candidate_reuse_model_key {
                    config.providers.deepseek.reuse_model_api_key = reuse;
                }
                if let Some(u) = candidate_base_url {
                    let trimmed = u.trim().trim_end_matches('/').to_owned();
                    if base_url_origin(&trimmed) != old_origin && !explicit_key {
                        config.providers.deepseek.api_key.clear();
                    }
                    if !is_official_deepseek_base_url(&trimmed) {
                        config.providers.deepseek.reuse_model_api_key = false;
                    }
                    config.providers.deepseek.base_url = trimmed;
                }
            }
        }
        if let Err(err) = config.validate() {
            return json!({
                "ok": false,
                "provider": provider.as_str(),
                "latencyMs": started.elapsed().as_millis() as u64,
                "message": err,
            });
        }
        let transport = match self.transport_for(&config) {
            Ok(transport) => transport,
            Err(msg) => {
                return json!({
                    "ok": false,
                    "provider": provider.as_str(),
                    "latencyMs": started.elapsed().as_millis() as u64,
                    "message": msg,
                });
            }
        };
        let opts = SearchRunOpts {
            mode: SearchMode::Fast,
            num_results: 1,
            content_mode: ContentMode::Highlights,
            include_domains: Vec::new(),
            exclude_domains: Vec::new(),
            after_date: None,
            before_date: None,
            languages: Vec::new(),
            additional_queries: Vec::new(),
            ori_question: None,
        };
        let outcome = self
            .run_single_search(provider, "Windows", &opts, &config, &transport, cancel)
            .await;
        let latency_ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(_) => json!({
                "ok": true,
                "provider": provider.as_str(),
                "latencyMs": latency_ms,
                "message": "连通测试成功。",
            }),
            Err(msg) => json!({
                "ok": false,
                "provider": provider.as_str(),
                "latencyMs": latency_ms,
                "message": msg,
            }),
        }
    }

    pub async fn search(
        &self,
        input: SearchInput,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        let config = self.effective_config()?;
        if !config.enabled {
            return Err(
                "联网检索已在配置中关闭，请在「设置 → 联网搜索」开启或停用离线模式。".into(),
            );
        }
        let mut queries = input.queries;
        if let Some(query) = input.query {
            queries.insert(0, query);
        }
        if queries.is_empty()
            || queries.len() > 3
            || queries
                .iter()
                .any(|query| query.trim().is_empty() || query.len() > 4096)
        {
            return Err("每次提供 1–3 个非空检索词，每项不超过 4096 字节。".into());
        }

        let candidates: Vec<WebSearchProvider> = if let Some(explicit) = input.provider {
            vec![explicit]
        } else {
            let enabled_ordered: Vec<WebSearchProvider> = config
                .effective_provider_order()
                .into_iter()
                .filter(|p| config.is_provider_enabled(*p))
                .collect();
            if enabled_ordered.is_empty() {
                return Err(
                    "联网检索提供商已全部停用，请在「设置 → 联网搜索」至少启用一个提供方。".into(),
                );
            }
            enabled_ordered
        };
        let mode = input.mode.unwrap_or(config.defaults.mode);
        let num_results = input
            .num_results
            .unwrap_or(config.defaults.num_results)
            .clamp(1, 20);
        let content_mode = input.content_mode.unwrap_or(config.defaults.content_mode);
        let include_domains = if input.include_domains.is_empty() {
            config.defaults.include_domains.clone()
        } else {
            input.include_domains
        };
        let exclude_domains = if input.exclude_domains.is_empty() {
            config.defaults.exclude_domains.clone()
        } else {
            input.exclude_domains
        };
        let opts = SearchRunOpts {
            mode,
            num_results,
            content_mode,
            include_domains,
            exclude_domains,
            after_date: input.after_date,
            before_date: input.before_date,
            languages: input.languages,
            additional_queries: input.additional_queries,
            ori_question: input.ori_question,
        };
        let transport = self.transport_for(&config)?;

        let (used_provider, degraded_from, outcomes, all_provider_failures) = {
            let mut failed_reasons: Vec<String> = Vec::new();
            let mut first_result: Option<(WebSearchProvider, Vec<Result<ParsedSearch, String>>)> =
                None;
            type ResolvedBatch = (
                WebSearchProvider,
                Option<String>,
                Vec<Result<ParsedSearch, String>>,
                Vec<String>,
            );
            let mut resolved: Option<ResolvedBatch> = None;

            for &provider in &candidates {
                let batch = self
                    .run_batch_search(
                        provider,
                        &queries,
                        &opts,
                        &config,
                        &transport,
                        cancel.clone(),
                    )
                    .await;
                if cancel.is_cancelled() {
                    return Err("联网检索已取消。".into());
                }
                if batch.iter().any(Result::is_ok) {
                    let degraded = (!failed_reasons.is_empty()).then(|| failed_reasons.join("；"));
                    resolved = Some((provider, degraded, batch, Vec::new()));
                    break;
                }
                let reason = join_distinct_errors(
                    batch
                        .iter()
                        .filter_map(|r| r.as_ref().err().map(String::as_str)),
                )
                .unwrap_or_else(|| "检索失败".into());
                failed_reasons.push(format!("{}: {reason}", provider.as_str()));
                if first_result.is_none() {
                    first_result = Some((provider, batch));
                }
            }

            match resolved {
                Some(hit) => hit,
                None => {
                    let (p, outcomes) = first_result.expect("at least one candidate");
                    (p, None, outcomes, failed_reasons)
                }
            }
        };
        if cancel.is_cancelled() {
            return Err("联网检索已取消。".into());
        }

        let mut query_rows = Vec::with_capacity(queries.len());
        let mut collection_errors = Vec::new();
        let mut notices = Vec::new();
        let mut full = String::new();
        let mut successful_queries = 0usize;

        for (query, outcome) in queries.iter().zip(outcomes) {
            match outcome {
                Ok(parsed) => {
                    successful_queries += 1;
                    let cached_section =
                        clip_bytes(&parsed.full_text, ENTRY_BYTES.saturating_sub(full.len()));
                    full.push_str(&format!("## {query}\n{cached_section}\n\n"));
                    for n in parsed.notices {
                        if !notices.contains(&n) {
                            notices.push(n);
                        }
                    }
                    let mut entry = json!({
                        "query": query,
                        "ok": true,
                        "resultCount": parsed.results.len(),
                        "results": parsed.results,
                        "preview": clip_chars(cached_section, config.defaults.max_excerpt_chars),
                    });
                    if let Some(synth) = parsed.synthesis {
                        entry["synthesis"] = json!(synth);
                    }
                    if let Some(grounding) = parsed.grounding {
                        entry["grounding"] = grounding;
                    }
                    query_rows.push(entry);
                }
                Err(err) => {
                    collection_errors.push(json!({
                        "source": query,
                        "message": err,
                    }));
                    query_rows.push(json!({
                        "query": query,
                        "ok": false,
                        "resultCount": 0,
                        "results": [],
                        "error": err,
                    }));
                }
            }
        }

        if successful_queries == 0 {
            if all_provider_failures.len() > 1 {
                return Err(format!(
                    "所有联网检索通道均失败（{}）。",
                    all_provider_failures.join("；")
                ));
            }
            return Err(join_distinct_errors(
                collection_errors
                    .iter()
                    .filter_map(|e| e["message"].as_str()),
            )
            .unwrap_or_else(|| "联网检索全部失败，请稍后重试。".into()));
        }

        let response_id = self.store(full)?;
        let mut out = json!({
            "provider": used_provider.as_str(),
            "mode": mode.as_str(),
            "queryCount": queries.len(),
            "successfulQueries": successful_queries,
            "responseId": response_id,
            "queries": query_rows,
        });
        let degraded = successful_queries < queries.len() || degraded_from.is_some();
        if degraded {
            out["degraded"] = json!(true);
        }
        if let Some(from) = degraded_from {
            out["degradedFrom"] = json!(from);
        }
        if !collection_errors.is_empty() {
            out["collectionErrors"] = json!(collection_errors);
        }
        if !notices.is_empty() {
            out["notice"] = json!(notices.join("；"));
        }
        Ok(out)
    }

    async fn run_batch_search(
        &self,
        provider: WebSearchProvider,
        queries: &[String],
        opts: &SearchRunOpts,
        config: &WebSearchConfig,
        transport: &Arc<dyn HttpTransport>,
        cancel: CancellationToken,
    ) -> Vec<Result<ParsedSearch, String>> {
        let sem = self.semaphore_for(config.max_concurrent);
        let futs = queries.iter().map(|q| {
            let sem = sem.clone();
            let cancel = cancel.clone();
            let q = q.clone();
            async move {
                let _permit = acquire_permit(sem, &cancel).await?;
                if cancel.is_cancelled() {
                    return Err("联网检索已取消。".into());
                }
                self.run_single_search(provider, &q, opts, config, transport, cancel)
                    .await
            }
        });
        join_all(futs).await
    }

    async fn run_single_search(
        &self,
        provider: WebSearchProvider,
        query: &str,
        opts: &SearchRunOpts,
        config: &WebSearchConfig,
        transport: &Arc<dyn HttpTransport>,
        cancel: CancellationToken,
    ) -> Result<ParsedSearch, String> {
        match provider {
            WebSearchProvider::Exa => {
                if !config.providers.exa.enabled {
                    return Err(
                        "Exa 提供商已在配置中停用，请省略 provider 或改用另一提供方。".into(),
                    );
                }
                self.search_exa(query, opts, config, transport, cancel)
                    .await
            }
            WebSearchProvider::Deepseek => {
                if !config.providers.deepseek.enabled {
                    return Err(
                        "DeepSeek 提供商已在配置中停用，请省略 provider 或改用另一提供方。".into(),
                    );
                }
                self.search_deepseek(query, opts, config, transport, cancel)
                    .await
            }
        }
    }

    async fn search_exa(
        &self,
        query: &str,
        opts: &SearchRunOpts,
        config: &WebSearchConfig,
        transport: &Arc<dyn HttpTransport>,
        cancel: CancellationToken,
    ) -> Result<ParsedSearch, String> {
        let exa = &config.providers.exa;
        let key = exa.api_key.trim();
        let deep_allowed = !key.is_empty() && exa.deep_search_enabled;
        let (exa_type, deep_downgraded) = match opts.mode {
            SearchMode::Fast => ("lite", false),
            SearchMode::Auto => {
                let configured = exa.default_type.as_str();
                if matches!(configured, "deep" | "deep-lite") && !deep_allowed {
                    ("auto", true)
                } else {
                    (configured, false)
                }
            }
            SearchMode::Deep => {
                if deep_allowed {
                    (exa.deep_type.as_str(), false)
                } else {
                    let non_deep = if matches!(exa.default_type.as_str(), "deep" | "deep-lite") {
                        "auto"
                    } else {
                        exa.default_type.as_str()
                    };
                    (non_deep, true)
                }
            }
        };
        let timeout_ms = if matches!(exa_type, "deep" | "deep-lite") {
            config.deep_timeout_ms
        } else {
            config.timeout_ms
        };

        if key.is_empty() {
            if !exa.allow_free_mcp_fallback {
                return Err("未配置 Exa API Key，且已关闭免费 MCP 回退。".into());
            }
            let mcp_type = if exa_type == "lite" { "fast" } else { "auto" };
            let request = HttpRequest {
                url: "https://mcp.exa.ai/mcp".into(),
                headers: vec![(
                    "Accept".into(),
                    "application/json, text/event-stream".into(),
                )],
                body: Some(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "web_search_exa",
                        "arguments": {
                            "query": query,
                            "numResults": opts.num_results,
                            "type": mcp_type
                        }
                    }
                })),
                timeout_ms: Some(timeout_ms),
            };
            let response = transport.request(request, cancel).await?;
            if !(200..300).contains(&response.status) {
                return Err(format_provider_http_error("Exa 检索", response.status));
            }
            return parse_exa_response(&response.body, config.defaults.max_excerpt_chars);
        }

        let body = build_exa_search_payload(
            query,
            opts,
            exa,
            exa_type,
            config.defaults.max_excerpt_chars,
        );
        let url = format!("{}/search", exa.base_url.trim_end_matches('/'));
        let request = HttpRequest {
            url,
            headers: vec![("x-api-key".into(), key.to_owned())],
            body: Some(body),
            timeout_ms: Some(timeout_ms),
        };
        let response = transport.request(request, cancel).await?;
        if !(200..300).contains(&response.status) {
            return Err(format_provider_http_error("Exa 检索", response.status));
        }
        let mut parsed = parse_exa_response(&response.body, config.defaults.max_excerpt_chars)?;
        if deep_downgraded {
            parsed
                .notices
                .push("Exa 深度检索未开启，已按常规检索执行。".to_owned());
        }
        Ok(parsed)
    }

    async fn search_deepseek(
        &self,
        query: &str,
        opts: &SearchRunOpts,
        config: &WebSearchConfig,
        transport: &Arc<dyn HttpTransport>,
        cancel: CancellationToken,
    ) -> Result<ParsedSearch, String> {
        let ds = &config.providers.deepseek;
        let key = self
            .resolve_deepseek_key(config)
            .await
            .ok_or("未配置 DeepSeek Search API Key，请配置密钥或开启复用模型 Key。")?;
        let (composed_query, omitted_filters) = build_deepseek_query(
            query,
            &opts.include_domains,
            &opts.exclude_domains,
            opts.after_date.as_deref(),
            opts.before_date.as_deref(),
            if opts.languages.is_empty() {
                &ds.languages
            } else {
                &opts.languages
            },
        )?;
        let count = if opts.mode == SearchMode::Deep {
            opts.num_results.max(ds.default_count).clamp(10, 50)
        } else {
            opts.num_results.clamp(1, 50)
        };
        let need_content = opts.mode == SearchMode::Deep
            || opts.content_mode == ContentMode::Text
            || ds.need_content;
        let mut payload = Map::new();
        payload.insert("query".into(), json!(composed_query));
        payload.insert("count".into(), json!(count));
        payload.insert("need_content".into(), json!(need_content));
        if ds.send_original_question
            && let Some(ori) = opts
                .ori_question
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            payload.insert(
                "ori_question".into(),
                json!(clip_chars(ori, DEEPSEEK_MAX_QUERY_CHARS)),
            );
        }
        if !ds.localization.trim().is_empty() {
            payload.insert("localization".into(), json!(ds.localization.trim()));
        }

        let timeout_ms = if opts.mode == SearchMode::Deep {
            config.deep_timeout_ms
        } else {
            config.timeout_ms
        };
        let url = format!("{}/v1/tools/search", ds.base_url.trim_end_matches('/'));
        let request = HttpRequest {
            url,
            headers: vec![("Authorization".into(), format!("Bearer {key}"))],
            body: Some(Value::Object(payload)),
            timeout_ms: Some(timeout_ms),
        };
        let response = transport.request(request, cancel).await?;
        if !(200..300).contains(&response.status) {
            return Err(format_provider_http_error("DeepSeek 检索", response.status));
        }
        let mut parsed = parse_deepseek_response(
            &response.body,
            ds.min_rerank_score,
            config.defaults.max_excerpt_chars,
        )?;
        if omitted_filters {
            parsed.notices.push(
                "DeepSeek 查询长度受 128 字符限制，已优先保留主查询词并省略部分过滤算子。"
                    .to_owned(),
            );
        }
        Ok(parsed)
    }

    pub async fn fetch(
        &self,
        input: FetchInput,
        cancel: CancellationToken,
    ) -> Result<Value, String> {
        let config = self.effective_config()?;
        if !config.enabled {
            return Err(
                "联网检索已在配置中关闭，请在「设置 → 联网搜索」开启或停用离线模式。".into(),
            );
        }
        let mut urls = input.urls;
        if let Some(url) = input.url {
            urls.insert(0, url);
        }
        if urls.is_empty() || urls.len() > 5 {
            return Err("每次提供 1–5 个网页地址。".into());
        }
        let strategy = input.mode.unwrap_or(config.fetch_strategy);
        let provider = input.provider.unwrap_or_else(|| {
            config
                .effective_provider_order()
                .into_iter()
                .find(|p| config.is_provider_enabled(*p))
                .unwrap_or(config.default_provider)
        });
        let max_chars = input
            .max_characters
            .unwrap_or(config.defaults.max_fetch_chars)
            .clamp(500, 100_000);
        let policy = NetworkPolicy {
            allow_tun: !config.ssrf.allow_ranges.is_empty(),
        };
        let transport = self.transport_for(&config)?;

        // Decide effective fetch route: Exa paid `/contents`, DeepSeek `/v1/tools/fetch`, or direct HTTP.
        let use_provider = match strategy {
            FetchStrategy::Direct => false,
            FetchStrategy::Provider => true,
            FetchStrategy::Auto => match provider {
                WebSearchProvider::Exa => {
                    config.providers.exa.enabled && !config.providers.exa.api_key.trim().is_empty()
                }
                WebSearchProvider::Deepseek => {
                    config.providers.deepseek.enabled
                        && self.resolve_deepseek_key(&config).await.is_some()
                }
            },
        };
        let fetch_mode = if use_provider { "provider" } else { "direct" };

        let sem = self.semaphore_for(config.max_concurrent);
        let futs = urls.iter().map(|raw_url| {
            let sem = sem.clone();
            let cancel = cancel.clone();
            let raw_url = raw_url.clone();
            let policy = policy.clone();
            let config = config.clone();
            let transport = transport.clone();
            async move {
                let _permit = acquire_permit(sem, &cancel).await?;
                if cancel.is_cancelled() {
                    return Err("网页抓取已取消。".into());
                }
                // Local SSRF URL policy + DNS preflight runs before cloud provider fetch.
                let validated = if use_provider && self.transport_override.is_none() {
                    SafeHttpClient::new(policy)
                        .preflight_url(&raw_url, cancel.clone(), config.timeout_ms)
                        .await?
                } else {
                    policy.validate_url(&raw_url)?
                };
                if let Some(reason) = blocked_search_engine_serp_error(&validated) {
                    return Err(reason);
                }
                if use_provider {
                    self.fetch_via_provider(
                        provider,
                        validated.as_str(),
                        max_chars,
                        &config,
                        &transport,
                        cancel,
                    )
                    .await
                } else {
                    self.fetch_direct(validated.as_str(), &config, &transport, cancel)
                        .await
                }
            }
        });
        let outcomes = join_all(futs).await;
        if cancel.is_cancelled() {
            return Err("网页抓取已取消。".into());
        }

        let mut url_rows = Vec::with_capacity(urls.len());
        let mut collection_errors = Vec::new();
        let mut full = String::new();
        let mut successful = 0usize;

        for (raw_url, outcome) in urls.iter().zip(outcomes) {
            match outcome {
                Ok(page) => {
                    successful += 1;
                    let total_chars = page.content.chars().count();
                    let clipped_cache =
                        clip_bytes(&page.content, ENTRY_BYTES.saturating_sub(full.len()));
                    full.push_str(&format!("## {raw_url}\n{clipped_cache}\n\n"));
                    let truncated = page.provider_truncated || total_chars > max_chars;
                    let body = clip_chars(&page.content, max_chars).to_owned();
                    let mut row = json!({
                        "url": raw_url,
                        "ok": true,
                        "totalCharacters": total_chars,
                        "truncated": truncated,
                        "content": body,
                    });
                    if let Some(title) = page.title {
                        row["title"] = json!(title);
                    }
                    url_rows.push(row);
                }
                Err(err) => {
                    collection_errors.push(json!({
                        "source": raw_url,
                        "message": err,
                    }));
                    url_rows.push(json!({
                        "url": raw_url,
                        "ok": false,
                        "content": "",
                        "error": err,
                    }));
                }
            }
        }

        if successful == 0 {
            return Err(join_distinct_errors(
                collection_errors
                    .iter()
                    .filter_map(|e| e["message"].as_str()),
            )
            .unwrap_or_else(|| "网页抓取全部失败。".into()));
        }

        let response_id = self.store(full)?;
        let mut out = json!({
            "provider": if use_provider { provider.as_str() } else { "direct" },
            "fetchMode": fetch_mode,
            "urlCount": urls.len(),
            "successful": successful,
            "responseId": response_id,
            "urls": url_rows,
        });
        if successful < urls.len() {
            out["degraded"] = json!(true);
        }
        if !collection_errors.is_empty() {
            out["collectionErrors"] = json!(collection_errors);
        }
        Ok(out)
    }

    async fn fetch_via_provider(
        &self,
        provider: WebSearchProvider,
        url: &str,
        max_chars: usize,
        config: &WebSearchConfig,
        transport: &Arc<dyn HttpTransport>,
        cancel: CancellationToken,
    ) -> Result<FetchedPage, String> {
        match provider {
            WebSearchProvider::Exa => {
                if !config.providers.exa.enabled {
                    return Err(
                        "Exa 提供商已在配置中停用，请改传 mode: \"direct\" 或切换提供方。".into(),
                    );
                }
                let key = config.providers.exa.api_key.trim();
                if key.is_empty() {
                    return Err("未配置 Exa API Key，无法使用 Exa 正文抓取，请改传 mode: \"direct\" 直连抓取。".into());
                }
                let endpoint = format!(
                    "{}/contents",
                    config.providers.exa.base_url.trim_end_matches('/')
                );
                let req = HttpRequest {
                    url: endpoint,
                    headers: vec![("x-api-key".into(), key.to_owned())],
                    body: Some(json!({
                        "urls": [url],
                        "text": { "maxCharacters": max_chars }
                    })),
                    timeout_ms: Some(config.timeout_ms),
                };
                let resp = transport.request(req, cancel).await?;
                if !(200..300).contains(&resp.status) {
                    return Err(format!(
                        "{}可尝试改传 mode: \"direct\" 直连抓取。",
                        format_provider_http_error("Exa 网页抓取", resp.status)
                    ));
                }
                let val: Value =
                    serde_json::from_str(&resp.body).map_err(|_| "Exa 返回数据格式无效。")?;
                let first = val
                    .get("results")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .ok_or("Exa 未返回网页正文。")?;
                let title = first
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned);
                let content = first
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if content.trim().is_empty() {
                    return Err("网页正文为空。".into());
                }
                let provider_truncated = content.chars().count() >= max_chars;
                Ok(FetchedPage {
                    title,
                    content,
                    provider_truncated,
                })
            }
            WebSearchProvider::Deepseek => {
                if !config.providers.deepseek.enabled {
                    return Err(
                        "DeepSeek 提供商已在配置中停用，请改传 mode: \"direct\" 或切换提供方。"
                            .into(),
                    );
                }
                let key = self
                    .resolve_deepseek_key(config)
                    .await
                    .ok_or("未配置 DeepSeek API Key，无法使用 DeepSeek 正文抓取，请改传 mode: \"direct\" 直连抓取。")?;
                let endpoint = format!(
                    "{}/v1/tools/fetch",
                    config.providers.deepseek.base_url.trim_end_matches('/')
                );
                let req = HttpRequest {
                    url: endpoint,
                    headers: vec![("Authorization".into(), format!("Bearer {key}"))],
                    body: Some(json!({ "url": url })),
                    timeout_ms: Some(config.timeout_ms),
                };
                let resp = transport.request(req, cancel).await?;
                if !(200..300).contains(&resp.status) {
                    return Err(format!(
                        "{}可尝试改传 mode: \"direct\" 直连抓取。",
                        format_provider_http_error("DeepSeek 网页抓取", resp.status)
                    ));
                }
                let val: Value =
                    serde_json::from_str(&resp.body).map_err(|_| "DeepSeek 返回数据格式无效。")?;
                let title = val
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned);
                let content = val
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if content.trim().is_empty() {
                    return Err("网页正文为空。".into());
                }
                Ok(FetchedPage {
                    title,
                    content,
                    provider_truncated: false,
                })
            }
        }
    }

    async fn fetch_direct(
        &self,
        url: &str,
        config: &WebSearchConfig,
        transport: &Arc<dyn HttpTransport>,
        cancel: CancellationToken,
    ) -> Result<FetchedPage, String> {
        let resp = transport
            .request(
                HttpRequest {
                    url: url.to_owned(),
                    body: None,
                    headers: Vec::new(),
                    timeout_ms: Some(config.timeout_ms),
                },
                cancel,
            )
            .await?;
        if !(200..300).contains(&resp.status) {
            return Err(format!("网页获取失败（HTTP {}）。", resp.status));
        }
        let title = extract_html_title(&resp.body);
        let content = readable_text(&resp.body);
        if content.trim().is_empty() {
            return Err(
                "网页正文为空（可能为动态渲染页面），可尝试改用 mode: \"provider\"；若仍为空请换用其他公开页面。"
                    .into(),
            );
        }
        Ok(FetchedPage {
            title,
            content,
            provider_truncated: false,
        })
    }

    pub fn get(&self, input: ContentInput) -> Result<Value, String> {
        let mut cache = self.cache.lock().map_err(|_| "检索缓存不可用。")?;
        cache.retain(|item| item.created.elapsed() < CACHE_TTL);
        let entry = cache
            .iter()
            .find(|item| item.id == input.response_id)
            .ok_or("检索内容不存在或已超出当前会话缓存窗口（32 条 / 8 MiB / 30 分钟），请重新检索或抓取。")?;
        let total_chars = entry.text.chars().count();
        if let Some(needle) = input.find_text {
            if needle.is_empty() || needle.len() > 4096 {
                return Err("findText 不能为空且不得超过 4096 字节。".into());
            }
            let total_matches = entry.text.match_indices(&needle).count();
            let mut excerpts = Vec::new();
            for (index, _) in entry.text.match_indices(&needle).take(20) {
                let begin = floor_boundary(&entry.text, index.saturating_sub(120));
                let end = floor_boundary(
                    &entry.text,
                    (index + needle.len() + 240).min(entry.text.len()),
                );
                excerpts.push(&entry.text[begin..end]);
            }
            let joined = excerpts.join("\n\n");
            let clipped = clip_chars(&joined, 6000).to_owned();
            let returned_chars = clipped.chars().count();
            let truncated = total_matches > 20 || joined.chars().count() > 6000;
            return Ok(json!({
                "responseId": entry.id,
                "mode": "find",
                "content": clipped,
                "totalCharacters": total_chars,
                "offset": 0,
                "returnedCharacters": returned_chars,
                "truncated": truncated,
                "matchCount": total_matches,
            }));
        }

        let offset = input.offset.unwrap_or(0);
        let limit = input.limit.unwrap_or(6000).clamp(1, 6000);
        let text: String = entry.text.chars().skip(offset).take(limit).collect();
        let returned_chars = text.chars().count();
        let next = offset.saturating_add(returned_chars);
        let truncated = next < total_chars;
        let mut out = json!({
            "responseId": entry.id,
            "mode": "range",
            "content": text,
            "totalCharacters": total_chars,
            "offset": offset,
            "returnedCharacters": returned_chars,
            "truncated": truncated,
        });
        if truncated {
            out["nextOffset"] = json!(next);
        }
        Ok(out)
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = Vec::new();
        {
            let web = self.clone();
            let mut def = ToolDefinition::from_typed::<SearchInput, _, _>(
                "web_search",
                "联网检索",
                "通过 Exa 或 DeepSeek 检索公开网页（支持 1–3 词并发、fast/auto/deep 模式与局部容错），正文保存在当前会话内存缓存。",
                move |_, input, cancel, _, _| {
                    let web = web.clone();
                    async move { json_result(web.search(input, cancel.unwrap_or_default()).await?) }
                },
            );
            def.output_schema = Some(json!({
                "type": "object",
                "required": ["provider", "mode", "queryCount", "successfulQueries", "responseId", "queries"],
                "properties": {
                    "provider": { "type": "string" },
                    "mode": { "type": "string" },
                    "queryCount": { "type": "integer" },
                    "successfulQueries": { "type": "integer" },
                    "responseId": { "type": "string" },
                    "queries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["query", "ok", "resultCount", "results"],
                            "properties": {
                                "query": { "type": "string" },
                                "ok": { "type": "boolean" },
                                "resultCount": { "type": "integer" },
                                "results": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "title": { "type": "string" },
                                            "url": { "type": "string" },
                                            "snippet": { "type": "string" },
                                            "excerpt": { "type": "string" }
                                        }
                                    }
                                },
                                "preview": { "type": "string" },
                                "synthesis": { "type": "string" },
                                "error": { "type": "string" }
                            }
                        }
                    },
                    "degraded": { "type": "boolean" },
                    "notice": { "type": "string" }
                }
            }));
            definitions.push(def);
        }
        {
            let web = self.clone();
            let mut def = ToolDefinition::from_typed::<FetchInput, _, _>(
                "web_fetch",
                "抓取网页",
                "并发抓取 1–5 个公开网页正文（支持服务商清洗或直连 UTF-8/GB18030 解码），禁止内网与私网重定向。",
                move |_, input, cancel, _, _| {
                    let web = web.clone();
                    async move { json_result(web.fetch(input, cancel.unwrap_or_default()).await?) }
                },
            );
            def.output_schema = Some(json!({
                "type": "object",
                "required": ["provider", "fetchMode", "urlCount", "successful", "responseId", "urls"],
                "properties": {
                    "provider": { "type": "string" },
                    "fetchMode": { "type": "string" },
                    "urlCount": { "type": "integer" },
                    "successful": { "type": "integer" },
                    "responseId": { "type": "string" },
                    "urls": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["url", "ok", "content"],
                            "properties": {
                                "url": { "type": "string" },
                                "ok": { "type": "boolean" },
                                "title": { "type": "string" },
                                "content": { "type": "string" },
                                "totalCharacters": { "type": "integer" },
                                "truncated": { "type": "boolean" },
                                "error": { "type": "string" }
                            }
                        }
                    },
                    "degraded": { "type": "boolean" }
                }
            }));
            definitions.push(def);
        }
        {
            let web = self.clone();
            let mut def = ToolDefinition::from_typed::<ContentInput, _, _>(
                "get_search_content",
                "读取检索正文",
                "使用 responseId 分页读取或按关键词查找当前会话的检索与抓取正文缓存。",
                move |_, input, _, _, _| {
                    let web = web.clone();
                    async move { json_result(web.get(input)?) }
                },
            );
            def.output_schema = Some(json!({
                "type": "object",
                "required": ["responseId", "mode", "content", "totalCharacters", "offset", "returnedCharacters", "truncated"],
                "properties": {
                    "responseId": { "type": "string" },
                    "mode": { "type": "string", "enum": ["range", "find"] },
                    "content": { "type": "string" },
                    "totalCharacters": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "returnedCharacters": { "type": "integer" },
                    "truncated": { "type": "boolean" },
                    "nextOffset": { "type": "integer" },
                    "matchCount": { "type": "integer" }
                }
            }));
            definitions.push(def);
        }
        for definition in &mut definitions {
            definition.prompt_snippet = Some(definition.description.clone());
        }
        definitions
    }
}

const SEARCH_ENGINE_SERP_ERROR: &str = "禁止使用 web_fetch 抓取搜索引擎结果页，请使用 web_search；若检索服务限流或不可用，请停止联网检索并如实说明。";

fn is_domain_or_subdomain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn blocked_search_engine_serp_error(url: &url::Url) -> Option<String> {
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let path = url.path().to_ascii_lowercase();
    let has_query_param = url.query_pairs().any(|(k, _)| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "q" | "query" | "wd" | "word" | "text" | "p"
        )
    });

    let blocked = (is_domain_or_subdomain(&host, "duckduckgo.com")
        && (path.starts_with("/html") || path.starts_with("/lite") || has_query_param))
        || (is_domain_or_subdomain(&host, "bing.com")
            && (path == "/search"
                || path.starts_with("/search/")
                || path.starts_with("/news/search")))
        || ((is_domain_or_subdomain(&host, "google.com")
            || is_domain_or_subdomain(&host, "google.com.hk")
            || host.starts_with("www.google.co."))
            && (path == "/search" || path.starts_with("/search/")))
        || (is_domain_or_subdomain(&host, "baidu.com")
            && (path == "/s" || path.starts_with("/s/")))
        || (is_domain_or_subdomain(&host, "sogou.com")
            && (path == "/web" || path.starts_with("/web/") || path == "/sgo"))
        || (is_domain_or_subdomain(&host, "so.com") && path == "/s")
        || (is_domain_or_subdomain(&host, "mojeek.com") && path.starts_with("/search"))
        || (is_domain_or_subdomain(&host, "marginalia.nu")
            && (host.contains("search") || path.starts_with("/search")))
        || (is_domain_or_subdomain(&host, "startpage.com") && path.contains("search"))
        || (is_domain_or_subdomain(&host, "ecosia.org") && path.starts_with("/search"))
        || (host == "search.brave.com" && path.starts_with("/search"))
        || ((host.starts_with("searx.") || host.contains(".searx."))
            && path.starts_with("/search"))
        || (host.starts_with("yandex.") && path.starts_with("/search"));

    blocked.then(|| SEARCH_ENGINE_SERP_ERROR.to_owned())
}

struct SearchRunOpts {
    mode: SearchMode,
    num_results: usize,
    content_mode: ContentMode,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
    after_date: Option<String>,
    before_date: Option<String>,
    languages: Vec<String>,
    additional_queries: Vec<String>,
    ori_question: Option<String>,
}

struct ParsedSearch {
    results: Vec<Value>,
    synthesis: Option<String>,
    grounding: Option<Value>,
    full_text: String,
    notices: Vec<String>,
}

async fn acquire_permit(
    sem: Arc<Semaphore>,
    cancel: &CancellationToken,
) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("请求已取消。".into()),
        permit = sem.acquire_owned() => permit.map_err(|_| "并发槽不可用。".to_owned()),
    }
}

struct FetchedPage {
    title: Option<String>,
    content: String,
    provider_truncated: bool,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchInput {
    /// 单条检索词（与 queries 至少传其一）。
    #[serde(default)]
    pub query: Option<String>,
    /// 多条并发检索词列表（单次并发执行，允许局部降级）。
    #[serde(default)]
    pub queries: Vec<String>,
    /// 检索模式："fast"、"auto"（默认）、"deep"。
    #[serde(default)]
    pub mode: Option<SearchMode>,
    /// 每条检索返回的结果条数上限。
    #[serde(default)]
    pub num_results: Option<usize>,
    /// 仅检索指定域名白名单。
    #[serde(default)]
    pub include_domains: Vec<String>,
    /// 排除指定域名黑名单。
    #[serde(default)]
    pub exclude_domains: Vec<String>,
    /// 起始发布日期过滤（YYYY-MM-DD）。
    #[serde(default)]
    pub after_date: Option<String>,
    /// 截止发布日期过滤（YYYY-MM-DD）。
    #[serde(default)]
    pub before_date: Option<String>,
    /// 目标语言代码列表（如 ["zh", "en"]）。
    #[serde(default)]
    pub languages: Vec<String>,
    /// 摘要提取模式："highlights"（默认）、"summary"、"text"。
    #[serde(default)]
    pub content_mode: Option<ContentMode>,
    /// 显式指定检索提供方（"exa" 或 "deepseek"）；省略时按配置顺序执行。
    #[serde(default)]
    pub provider: Option<WebSearchProvider>,
    /// Exa deep 模式的补充检索词列表。
    #[serde(default)]
    pub additional_queries: Vec<String>,
    /// 原始用户问题上下文（供检索端优化相关性）。
    #[serde(default)]
    pub ori_question: Option<String>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchInput {
    /// 单个目标网页 URL（与 urls 至少传其一，受 SSRF 安全策略限制）。
    #[serde(default)]
    pub url: Option<String>,
    /// 多个并发抓取目标 URL 列表。
    #[serde(default)]
    pub urls: Vec<String>,
    /// 返回正文字符数上限。
    #[serde(default)]
    pub max_characters: Option<usize>,
    /// 抓取策略："auto"（默认）、"provider"、"direct"。
    #[serde(default)]
    pub mode: Option<FetchStrategy>,
    /// 显式指定抓取提供方（"exa" 或 "deepseek"）。
    #[serde(default)]
    pub provider: Option<WebSearchProvider>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContentInput {
    /// 必填。此前 web_search 或 web_fetch 返回的缓存响应 ID。
    pub response_id: String,
    /// 起始字符偏移量（从 0 开始）。
    #[serde(default)]
    pub offset: Option<usize>,
    /// 本次读取的最大字符数。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 按关键字在缓存正文中定位片段。
    #[serde(default)]
    pub find_text: Option<String>,
}

fn build_exa_search_payload(
    query: &str,
    opts: &SearchRunOpts,
    exa: &ExaConfig,
    exa_type: &str,
    max_excerpt_chars: usize,
) -> Value {
    let is_lite = exa_type == "lite";
    let is_deep = matches!(exa_type, "deep" | "deep-lite");
    let mut payload = Map::new();
    payload.insert("query".into(), json!(query));
    payload.insert("type".into(), json!(exa_type));
    payload.insert("numResults".into(), json!(opts.num_results));

    let effective_view = match opts.content_mode {
        ContentMode::Summary if is_lite => ContentMode::Highlights,
        other => other,
    };
    let mut contents = Map::new();
    match effective_view {
        ContentMode::Highlights => {
            contents.insert(
                "highlights".into(),
                json!({ "maxCharacters": max_excerpt_chars }),
            );
        }
        ContentMode::Text => {
            contents.insert(
                "text".into(),
                json!({
                    "maxCharacters": max_excerpt_chars.max(4000),
                    "verbosity": exa.text_verbosity,
                }),
            );
        }
        ContentMode::Summary => {
            contents.insert("summary".into(), json!({ "query": query }));
        }
    }
    if !is_lite && let Some(hours) = exa.max_age_hours {
        contents.insert("maxAgeHours".into(), json!(hours));
    }
    payload.insert("contents".into(), Value::Object(contents));

    if !opts.include_domains.is_empty() {
        payload.insert("includeDomains".into(), json!(opts.include_domains));
    }
    if !opts.exclude_domains.is_empty() {
        payload.insert("excludeDomains".into(), json!(opts.exclude_domains));
    }
    if let Some(after) = opts
        .after_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload.insert("startPublishedDate".into(), json!(after));
    }
    if let Some(before) = opts
        .before_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload.insert("endPublishedDate".into(), json!(before));
    }
    if exa.moderation {
        payload.insert("moderation".into(), json!(true));
    }
    if is_deep && !opts.additional_queries.is_empty() {
        let extra: Vec<&String> = opts.additional_queries.iter().take(10).collect();
        payload.insert("additionalQueries".into(), json!(extra));
    }
    Value::Object(payload)
}

fn is_valid_domain_token(d: &str) -> bool {
    !d.is_empty()
        && d.len() <= 253
        && d.contains('.')
        && !d.starts_with('.')
        && !d.ends_with('.')
        && !d.starts_with('-')
        && !d.ends_with('-')
        && !d.contains("..")
        && d.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn is_valid_iso_date(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn is_valid_lang_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
}

pub(crate) fn build_deepseek_query(
    raw_query: &str,
    include_domains: &[String],
    exclude_domains: &[String],
    after_date: Option<&str>,
    before_date: Option<&str>,
    languages: &[String],
) -> Result<(String, bool), String> {
    let base = raw_query.trim();
    if base.is_empty() {
        return Err("检索词不能为空。".into());
    }
    if base.chars().count() > DEEPSEEK_MAX_QUERY_CHARS {
        return Err(format!(
            "DeepSeek 检索词超过 {DEEPSEEK_MAX_QUERY_CHARS} 个字符上限，请缩短检索词。"
        ));
    }
    let mut ops = Vec::new();
    let mut includes = Vec::new();
    for d in include_domains {
        let d = d.trim();
        if !d.is_empty() {
            if !is_valid_domain_token(d) {
                return Err(format!("includeDomains 包含非法域名：{d}"));
            }
            includes.push(format!("site:{d}"));
        }
    }
    if includes.len() == 1 {
        ops.push(includes.remove(0));
    } else if includes.len() > 1 {
        ops.push(format!("({})", includes.join(" OR ")));
    }
    for d in exclude_domains {
        let d = d.trim();
        if !d.is_empty() {
            if !is_valid_domain_token(d) {
                return Err(format!("excludeDomains 包含非法域名：{d}"));
            }
            ops.push(format!("-site:{d}"));
        }
    }
    if let Some(after) = after_date.map(str::trim).filter(|s| !s.is_empty()) {
        if !is_valid_iso_date(after) {
            return Err(format!("afterDate 必须是合法的 YYYY-MM-DD 日期：{after}"));
        }
        ops.push(format!("after:{after}"));
    }
    if let Some(before) = before_date.map(str::trim).filter(|s| !s.is_empty()) {
        if !is_valid_iso_date(before) {
            return Err(format!("beforeDate 必须是合法的 YYYY-MM-DD 日期：{before}"));
        }
        ops.push(format!("before:{before}"));
    }
    let mut langs = Vec::new();
    for s in languages {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            if !is_valid_lang_token(trimmed) {
                return Err(format!("languages 包含非法语言码：{trimmed}"));
            }
            langs.push(trimmed);
        }
    }
    if !langs.is_empty() {
        ops.push(format!("lang:{}", langs.join(",")));
    }

    let mut out = base.to_owned();
    let mut current_chars = out.chars().count();
    let mut omitted = false;
    for op in ops {
        let add = 1 + op.chars().count();
        if current_chars + add <= DEEPSEEK_MAX_QUERY_CHARS {
            out.push(' ');
            out.push_str(&op);
            current_chars += add;
        } else {
            omitted = true;
        }
    }
    Ok((out, omitted))
}

fn parse_exa_response(body: &str, max_excerpt_chars: usize) -> Result<ParsedSearch, String> {
    let value: Value = serde_json::from_str(body)
        .or_else(|_| {
            body.lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
                .next_back()
                .ok_or(())
        })
        .map_err(|_| "Exa 返回的数据格式无效。")?;
    if value.get("error").is_some() || value.pointer("/result/isError") == Some(&Value::Bool(true))
    {
        return Err("Exa 未能完成检索，请稍后重试。".into());
    }
    let mut notices = Vec::new();
    if let Some(arr) = value.get("notices").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                notices.push(s.to_owned());
            } else if let Some(msg) = item.get("message").and_then(Value::as_str) {
                notices.push(msg.to_owned());
            }
        }
    }
    let synthesis = value
        .pointer("/output/content")
        .and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| serde_json::to_string(v).ok())
        })
        .filter(|s| !s.trim().is_empty());
    let grounding = value.pointer("/output/grounding").cloned();

    if let Some(results) = value.get("results").and_then(Value::as_array) {
        let mut items = Vec::with_capacity(results.len());
        let mut full_text = String::new();
        if let Some(ref synth) = synthesis {
            full_text.push_str("## Synthesis\n");
            full_text.push_str(synth);
            full_text.push_str("\n\n");
        }
        for item in results.iter().take(20) {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let url = item.get("url").and_then(Value::as_str).unwrap_or("");
            let highlights = item
                .get("highlights")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|s| !s.is_empty());
            let summary = item
                .get("summary")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let excerpt_raw = highlights.or(summary).or(text.clone()).unwrap_or_default();
            let snippet = clip_chars(&excerpt_raw, 240).to_owned();
            let excerpt = clip_chars(&excerpt_raw, max_excerpt_chars).to_owned();
            full_text.push_str(&format!(
                "# {title}\n{url}\n{}\n\n",
                text.as_deref().unwrap_or(&excerpt_raw)
            ));
            let mut row = json!({
                "title": title,
                "url": url,
                "snippet": snippet,
                "excerpt": excerpt,
            });
            if let Some(pub_date) = item.get("publishedDate").and_then(Value::as_str) {
                row["publishedAt"] = json!(pub_date);
            }
            if let Some(score) = item.get("score").and_then(Value::as_f64) {
                row["score"] = json!(score);
            }
            items.push(row);
        }
        return Ok(ParsedSearch {
            results: items,
            synthesis,
            grounding,
            full_text,
            notices,
        });
    }

    // Hosted Exa MCP JSON-RPC response (`result.content[].text`).
    let contents = value
        .pointer("/result/content")
        .and_then(Value::as_array)
        .ok_or("Exa 返回的数据缺少正文。")?;
    let full_text = contents
        .iter()
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n");
    let results = parse_mcp_text_results(&full_text, max_excerpt_chars);
    Ok(ParsedSearch {
        results,
        synthesis: None,
        grounding: None,
        full_text,
        notices,
    })
}

fn parse_mcp_text_results(raw: &str, max_excerpt_chars: usize) -> Vec<Value> {
    let mut results = Vec::new();
    let mut title = String::new();
    let mut url = String::new();
    let mut body = String::new();
    let flush = |title: &mut String, url: &mut String, body: &mut String, out: &mut Vec<Value>| {
        if !title.is_empty() || !url.is_empty() {
            let trimmed = body.trim();
            out.push(json!({
                "title": title.trim(),
                "url": url.trim(),
                "snippet": clip_chars(trimmed, 240),
                "excerpt": clip_chars(trimmed, max_excerpt_chars),
            }));
        }
        title.clear();
        url.clear();
        body.clear();
    };
    for line in raw.lines() {
        if let Some(t) = line.strip_prefix("Title:") {
            flush(&mut title, &mut url, &mut body, &mut results);
            title = t.trim().to_owned();
        } else if let Some(u) = line.strip_prefix("URL:") {
            url = u.trim().to_owned();
        } else if let Some(t) = line.strip_prefix("Text:") {
            body.push_str(t.trim());
            body.push('\n');
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&mut title, &mut url, &mut body, &mut results);
    if results.is_empty() && !raw.trim().is_empty() {
        results.push(json!({
            "title": "Exa 检索摘要",
            "url": "",
            "snippet": clip_chars(raw.trim(), 240),
            "excerpt": clip_chars(raw.trim(), max_excerpt_chars),
        }));
    }
    results
}

fn join_distinct_errors<'a>(errors: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut unique = Vec::new();
    for error in errors {
        if !unique.contains(&error) {
            unique.push(error);
        }
    }
    (!unique.is_empty()).then(|| unique.join("；"))
}

fn format_provider_http_error(action: &str, status: u16) -> String {
    let hint = match status {
        401 | 403 => "（密钥无效或无权限）",
        402 => "（账号额度不足）",
        429 => "（请求触发限流）",
        _ => "",
    };
    format!("{action}失败（HTTP {status}）{hint}。")
}

fn parse_deepseek_response(
    body: &str,
    min_rerank_score: f64,
    max_excerpt_chars: usize,
) -> Result<ParsedSearch, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "DeepSeek 返回的数据格式无效。")?;
    if value.get("error").is_some() {
        return Err("DeepSeek 未能完成检索，请稍后重试。".into());
    }
    let arr = value
        .get("results")
        .and_then(Value::as_array)
        .ok_or("DeepSeek 返回的数据缺少 results。")?;
    let mut results = Vec::new();
    let mut full_text = String::new();
    for item in arr {
        let score = item.get("rerank_score").and_then(Value::as_f64);
        if min_rerank_score > 0.0 && score.is_some_and(|s| s < min_rerank_score) {
            continue;
        }
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let url = item.get("url").and_then(Value::as_str).unwrap_or("");
        let snippet = item.get("snippet").and_then(Value::as_str).unwrap_or("");
        let summary = item.get("summary").and_then(Value::as_str).unwrap_or("");
        let content = item.get("content").and_then(Value::as_str).unwrap_or("");
        let rich = if !content.is_empty() {
            content
        } else if !summary.is_empty() {
            summary
        } else {
            snippet
        };
        full_text.push_str(&format!("# {title}\n{url}\n{rich}\n\n"));
        let mut row = json!({
            "title": title,
            "url": url,
            "snippet": if snippet.is_empty() { clip_chars(rich, 240) } else { snippet },
            "excerpt": clip_chars(if !summary.is_empty() { summary } else { rich }, max_excerpt_chars),
        });
        if let Some(date) = item.get("date").and_then(Value::as_str) {
            row["publishedAt"] = json!(date);
        }
        if let Some(s) = score {
            row["score"] = json!(s);
        }
        if let Some(auth) = item.get("authority").and_then(Value::as_i64) {
            row["authority"] = json!(auth);
        }
        if let Some(site) = item.get("site_name").and_then(Value::as_str) {
            row["siteName"] = json!(site);
        }
        results.push(row);
    }
    Ok(ParsedSearch {
        results,
        synthesis: None,
        grounding: None,
        full_text,
        notices: Vec::new(),
    })
}

fn extract_html_title(body: &str) -> Option<String> {
    static TITLE_RE: OnceLock<Regex> = OnceLock::new();
    let re = TITLE_RE.get_or_init(|| Regex::new(r"(?is)<title\b[^>]*>(.*?)</title\s*>").unwrap());
    re.captures(body)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().replace(['\r', '\n'], " "))
        .filter(|s| !s.is_empty())
}

fn readable_text(body: &str) -> String {
    if !body.trim_start().starts_with('<') {
        return body.to_owned();
    }
    static SCRIPT_RE: OnceLock<Regex> = OnceLock::new();
    static STYLE_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    let script_re =
        SCRIPT_RE.get_or_init(|| Regex::new(r"(?is)<script\b[^>]*>.*?</script\s*>").unwrap());
    let style_re =
        STYLE_RE.get_or_init(|| Regex::new(r"(?is)<style\b[^>]*>.*?</style\s*>").unwrap());
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"(?s)<[^>]*>").unwrap());

    let text = script_re.replace_all(body, "\n");
    let text = style_re.replace_all(&text, "\n");
    let text = tag_re.replace_all(&text, "\n");
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn clip_bytes(text: &str, limit: usize) -> &str {
    &text[..floor_boundary(text, text.len().min(limit))]
}

fn clip_chars(text: &str, limit: usize) -> &str {
    &text[..text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(i, _)| i)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ssrf::HttpResponse;
    use pi_agent::BoxFuture;

    struct ScriptedTransport {
        handler: Arc<dyn Fn(HttpRequest) -> Result<HttpResponse, String> + Send + Sync>,
        seen: Mutex<Vec<HttpRequest>>,
    }
    impl ScriptedTransport {
        fn new(
            f: impl Fn(HttpRequest) -> Result<HttpResponse, String> + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                handler: Arc::new(f),
                seen: Mutex::new(Vec::new()),
            })
        }
    }
    impl HttpTransport for ScriptedTransport {
        fn request(
            &self,
            request: HttpRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<HttpResponse, String>> {
            self.seen.lock().unwrap().push(request.clone());
            let res = (self.handler)(request);
            Box::pin(async move { res })
        }
    }

    #[test]
    fn exa_lite_guard_strips_unsupported_fields() {
        let exa = ExaConfig {
            max_age_hours: Some(24),
            ..Default::default()
        };
        let opts = SearchRunOpts {
            mode: SearchMode::Fast,
            num_results: 5,
            content_mode: ContentMode::Summary,
            include_domains: vec!["learn.microsoft.com".into()],
            exclude_domains: vec![],
            after_date: None,
            before_date: None,
            languages: vec![],
            additional_queries: vec!["extra".into()],
            ori_question: None,
        };
        let payload = build_exa_search_payload("bsod", &opts, &exa, "lite", 2000);
        assert_eq!(payload["type"], "lite");
        assert!(payload["contents"].get("maxAgeHours").is_none());
        assert!(payload["contents"].get("summary").is_none());
        assert!(payload["contents"].get("highlights").is_some());
        assert!(payload.get("additionalQueries").is_none());
    }

    #[test]
    fn deepseek_query_guard_preserves_main_query_within_128_chars() {
        let base = "蓝屏错误代码 0x0000007B 启动修复";
        let domains: Vec<String> = (0..10)
            .map(|i| format!("very-long-domain-name-{i}.example.com"))
            .collect();
        let (composed, omitted) = build_deepseek_query(
            base,
            &domains,
            &[],
            Some("2025-01-01"),
            None,
            &["zh".into()],
        )
        .unwrap();
        assert!(composed.starts_with(base));
        assert!(composed.chars().count() <= 128);
        assert!(omitted);
        assert!(build_deepseek_query(&"a".repeat(129), &[], &[], None, None, &[]).is_err());
    }

    #[tokio::test]
    async fn multi_query_partial_failure_returns_degraded_with_successful_results() {
        let transport = ScriptedTransport::new(|req| {
            let q = req.body.as_ref().unwrap()["params"]["arguments"]["query"]
                .as_str()
                .unwrap_or("");
            if q == "bad" {
                Ok(HttpResponse {
                    status: 429,
                    body: "rate limited".into(),
                })
            } else {
                Ok(HttpResponse {
                    status: 200,
                    body: json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": { "content": [{ "type": "text", "text": "Title: OK\nURL: https://example.com\n正文" }] }
                    })
                    .to_string(),
                })
            }
        });
        let web = WebAccess::with_transport(transport);
        let res = web
            .search(
                SearchInput {
                    queries: vec!["good".into(), "bad".into()],
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res["queryCount"], 2);
        assert_eq!(res["successfulQueries"], 1);
        assert_eq!(res["degraded"], true);
        assert_eq!(res["queries"][0]["ok"], true);
        assert_eq!(res["queries"][1]["ok"], false);
        assert_eq!(res["collectionErrors"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn provider_fetch_blocks_private_ip_before_sending_external_request() {
        let transport = ScriptedTransport::new(|_| {
            panic!("private IP must be blocked locally before calling external fetch provider")
        });
        let mut cfg = WebSearchConfig {
            default_provider: WebSearchProvider::Deepseek,
            ..Default::default()
        };
        cfg.providers.deepseek.api_key = "ds-key-test".into();
        let web = WebAccess::with_transport_and_config(transport.clone(), cfg);
        let err = web
            .fetch(
                FetchInput {
                    url: Some("http://127.0.0.1/admin".into()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("内网") || err.contains("本机"));
        assert!(transport.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn deepseek_search_and_fallback_work_offline() {
        let transport = ScriptedTransport::new(|req| {
            if req.url.contains("api.deepseek.com/v1/tools/search") {
                Ok(HttpResponse {
                    status: 200,
                    body: json!({
                        "results": [{
                            "rerank_score": 2.4,
                            "title": "MS Docs",
                            "url": "https://learn.microsoft.com/bsod",
                            "snippet": "蓝屏排查",
                            "summary": "详细蓝屏排查摘要",
                            "content": "",
                            "site_name": "Microsoft Learn",
                            "date": "2026-10-20T00:00:00Z",
                            "authority": 4
                        }]
                    })
                    .to_string(),
                })
            } else {
                Ok(HttpResponse {
                    status: 500,
                    body: "exa down".into(),
                })
            }
        });
        let mut cfg = WebSearchConfig {
            default_provider: WebSearchProvider::Exa,
            fallback_provider: Some(WebSearchProvider::Deepseek),
            ..Default::default()
        };
        cfg.providers.deepseek.api_key = "ds-key-12345678".into();
        let web = WebAccess::with_transport_and_config(transport, cfg);
        let res = web
            .search(
                SearchInput {
                    query: Some("BSOD".into()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res["provider"], "deepseek");
        assert_eq!(res["degraded"], true);
        assert!(res["degradedFrom"].as_str().unwrap().starts_with("exa:"));
        assert_eq!(res["queries"][0]["results"][0]["authority"], 4);
    }

    #[tokio::test]
    async fn all_provider_failures_keep_distinct_query_errors_without_response_bodies() {
        let transport = ScriptedTransport::new(|req| {
            let deepseek = req.url.contains("api.deepseek.com");
            let status = if deepseek {
                503
            } else if req.body.as_ref().unwrap()["params"]["arguments"]["query"] == "one" {
                401
            } else {
                429
            };
            Ok(HttpResponse {
                status,
                body: "synthetic-private-body".into(),
            })
        });
        let mut config = WebSearchConfig {
            default_provider: WebSearchProvider::Exa,
            fallback_provider: Some(WebSearchProvider::Deepseek),
            ..Default::default()
        };
        config.providers.deepseek.api_key = "synthetic-test-key".into();
        let err = WebAccess::with_transport_and_config(transport, config)
            .search(
                SearchInput {
                    queries: vec!["one".into(), "two".into(), "three".into()],
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        for status in [401, 429, 503] {
            assert_eq!(err.matches(&format!("HTTP {status}")).count(), 1, "{err}");
        }
        assert!(!err.contains("synthetic-private-body"));
    }

    #[test]
    fn patch_enforces_https_origin_isolation_clear_key_and_64kib_cap() {
        let mut cfg = WebSearchConfig::default();
        cfg.providers.exa.api_key = "exa-live-secret-9988".into();

        // Plain HTTP baseUrl is rejected.
        assert!(
            cfg.apply_patch(json!({
                "providers": { "exa": { "baseUrl": "http://api.exa.ai" } }
            }))
            .is_err()
        );
        // Changing baseUrl origin without new key or clearApiKey is rejected (prevents key exfil).
        assert!(
            cfg.apply_patch(json!({
                "providers": { "exa": { "baseUrl": "https://other.example.com" } }
            }))
            .is_err()
        );
        // Empty string or masked placeholder apiKey is rejected.
        assert!(
            cfg.apply_patch(json!({
                "providers": { "exa": { "apiKey": "   " } }
            }))
            .is_err()
        );
        assert!(
            cfg.apply_patch(json!({
                "providers": { "exa": { "apiKey": "****9988" } }
            }))
            .is_err()
        );
        assert!(
            cfg.apply_patch(json!({
                "providers": { "exa": { "apiKey": "9988" } }
            }))
            .is_err()
        );
        // Changing DeepSeek baseUrl to non-official origin refuses reuseModelApiKey: true.
        assert!(
            cfg.apply_patch(json!({
                "providers": {
                    "deepseek": {
                        "baseUrl": "https://proxy.example.com",
                        "reuseModelApiKey": true
                    }
                }
            }))
            .is_err()
        );
        // Explicit clearApiKey clears key cleanly and allows changing origin.
        cfg.apply_patch(json!({
            "providers": {
                "exa": {
                    "baseUrl": "https://alt.example.com",
                    "clearApiKey": true
                }
            }
        }))
        .unwrap();
        assert!(cfg.providers.exa.api_key.is_empty());
        assert_eq!(cfg.providers.exa.base_url, "https://alt.example.com");

        // Oversized config (>64 KiB) is rejected before writing.
        let huge_domains: Vec<String> = (0..2500)
            .map(|i| format!("domain-{i}.example.com"))
            .collect();
        assert!(
            cfg.apply_patch(json!({
                "defaults": { "includeDomains": huge_domains }
            }))
            .is_err()
        );
    }

    #[test]
    fn deepseek_query_combines_multiple_include_domains_with_or_and_validates_syntax() {
        let (q, omitted) = build_deepseek_query(
            "BSOD",
            &["learn.microsoft.com".into(), "support.microsoft.com".into()],
            &["spam.example.com".into()],
            Some("2026-01-15"),
            None,
            &["zh".into()],
        )
        .unwrap();
        assert!(!omitted);
        assert!(q.contains("(site:learn.microsoft.com OR site:support.microsoft.com)"));
        assert!(q.contains("-site:spam.example.com"));
        assert!(q.contains("after:2026-01-15"));
        // Reject invalid domain / date syntax.
        assert!(
            build_deepseek_query("BSOD", &["bad domain.com".into()], &[], None, None, &[]).is_err()
        );
        assert!(build_deepseek_query("BSOD", &[], &[], Some("2026-02-30"), None, &[]).is_err());
    }

    #[test]
    fn web_search_timeout_defaults_and_bounds_match_contract() {
        let mut cfg = WebSearchConfig::default();
        assert_eq!(cfg.timeout_ms, 30_000);
        assert_eq!(cfg.deep_timeout_ms, 60_000);
        assert!(cfg.validate().is_ok());

        cfg.timeout_ms = 180_000;
        assert!(cfg.validate().is_ok());
        cfg.timeout_ms = 180_001;
        assert!(cfg.validate().is_err());
        cfg.timeout_ms = 999;
        assert!(cfg.validate().is_err());

        cfg.timeout_ms = 30_000;
        cfg.deep_timeout_ms = 180_000;
        assert!(cfg.validate().is_ok());
        cfg.deep_timeout_ms = 180_001;
        assert!(cfg.validate().is_err());
        cfg.deep_timeout_ms = 4_999;
        assert!(cfg.validate().is_err());
    }

    #[tokio::test]
    async fn exa_deep_search_flag_gates_paid_deep_mode_and_resets_on_clear() {
        let mut cfg = WebSearchConfig::default();
        assert!(!cfg.providers.exa.deep_search_enabled);
        // Enabling deepSearchEnabled without an API key is rejected.
        assert!(
            cfg.apply_patch(json!({
                "providers": { "exa": { "deepSearchEnabled": true } }
            }))
            .is_err()
        );
        // Setting an API key allows enabling deepSearchEnabled.
        cfg.apply_patch(json!({
            "providers": {
                "exa": {
                    "apiKey": "exa-live-key-1234",
                    "deepSearchEnabled": true,
                    "deepType": "deep-lite"
                }
            }
        }))
        .unwrap();
        assert!(cfg.providers.exa.deep_search_enabled);

        let transport = ScriptedTransport::new(|req| {
            let body = req.body.unwrap_or(Value::Null);
            let req_type = body["type"].as_str().unwrap_or("");
            Ok(HttpResponse {
                status: 200,
                body: json!({
                    "results": [{
                        "title": format!("type={req_type}"),
                        "url": "https://example.com",
                        "highlights": ["ok"]
                    }]
                })
                .to_string(),
            })
        });
        let web = WebAccess::with_transport_and_config(transport.clone(), cfg.clone());
        let res = web
            .search(
                SearchInput {
                    query: Some("bsod".into()),
                    mode: Some(SearchMode::Deep),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res["queries"][0]["results"][0]["title"], "type=deep-lite");
        assert!(res.get("notice").is_none());

        // Disabling deepSearchEnabled downgrades Deep to regular auto with a notice.
        let mut cfg_off = cfg.clone();
        cfg_off.providers.exa.deep_search_enabled = false;
        let web_off = WebAccess::with_transport_and_config(transport, cfg_off);
        let res_off = web_off
            .search(
                SearchInput {
                    query: Some("bsod".into()),
                    mode: Some(SearchMode::Deep),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res_off["queries"][0]["results"][0]["title"], "type=auto");
        assert!(
            res_off["notice"]
                .as_str()
                .unwrap_or("")
                .contains("深度检索未开启")
        );

        // Clearing API key automatically turns deepSearchEnabled off.
        cfg.apply_patch(json!({
            "providers": { "exa": { "clearApiKey": true } }
        }))
        .unwrap();
        assert!(!cfg.providers.exa.deep_search_enabled);
    }

    #[tokio::test]
    async fn provider_order_prioritizes_and_skips_disabled_providers() {
        let mut cfg = WebSearchConfig::default();
        cfg.apply_patch(json!({
            "providerOrder": ["deepseek", "exa"],
            "providers": {
                "deepseek": { "enabled": true, "apiKey": "ds-key-8888" },
                "exa": { "enabled": true }
            }
        }))
        .unwrap();
        assert_eq!(
            cfg.provider_order,
            vec![WebSearchProvider::Deepseek, WebSearchProvider::Exa]
        );
        assert_eq!(cfg.default_provider, WebSearchProvider::Deepseek);
        assert_eq!(cfg.fallback_provider, Some(WebSearchProvider::Exa));

        // Disable first-priority provider: search skips directly to Exa without degradedFrom.
        cfg.providers.deepseek.enabled = false;
        let transport = ScriptedTransport::new(|req| {
            if req.url.contains("mcp.exa.ai") {
                Ok(HttpResponse {
                    status: 200,
                    body: json!({
                        "result": {
                            "content": [{ "type": "text", "text": "Title: Exa Hit\nURL: https://example.com\nText: ok" }]
                        }
                    })
                    .to_string(),
                })
            } else {
                Err("unexpected deepseek call".into())
            }
        });
        let web = WebAccess::with_transport_and_config(transport, cfg);
        let res = web
            .search(
                SearchInput {
                    query: Some("test".into()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(res["provider"], "exa");
        assert!(res.get("degraded").is_none());
    }

    #[tokio::test]
    async fn deepseek_reuse_tracks_auth_runtime_updates_and_respects_independent_override() {
        let root = std::env::temp_dir().join(format!(
            "cst-web-access-auth-reuse-{}",
            uuid::Uuid::new_v4()
        ));
        let config_dir = root.join("data").join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let ws_path = config_dir.join("web-search.json");

        let mut initial_ws = WebSearchConfig {
            default_provider: WebSearchProvider::Deepseek,
            provider_order: vec![WebSearchProvider::Deepseek, WebSearchProvider::Exa],
            ..Default::default()
        };
        initial_ws.providers.deepseek.enabled = true;
        initial_ws.providers.deepseek.reuse_model_api_key = true;
        initial_ws.providers.exa.enabled = false;
        std::fs::write(&ws_path, serde_json::to_vec_pretty(&initial_ws).unwrap()).unwrap();

        let auth = crate::auth::AuthRuntime::create(
            &root,
            crate::auth::Channel::Gui,
            crate::auth::oa::OaClient::official().unwrap(),
        )
        .await
        .unwrap();

        let seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = seen_auth.clone();
        let transport = ScriptedTransport::new(move |req| {
            let auth_hdr = req
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            seen_clone.lock().unwrap().push(auth_hdr);
            Ok(HttpResponse {
                status: 200,
                body: json!({
                    "results": [{
                        "title": "DeepSeek Hit",
                        "url": "https://learn.microsoft.com/en-us/windows/",
                        "snippet": "ok",
                        "rerank_score": 0.9
                    }]
                })
                .to_string(),
            })
        });

        let web = WebAccess::from_config_with_auth(&ws_path, auth.clone())
            .unwrap()
            .with_transport_override(transport);

        let save_ds_key = |key: &'static str| {
            let auth = auth.clone();
            async move {
                let interaction = pi_ai::AuthInteraction::new(
                    Arc::new(move |_| Box::pin(async move { Ok(key.to_owned()) })),
                    Arc::new(|_| {}),
                );
                auth.login_provider("deepseek", pi_ai::AuthType::ApiKey, interaction)
                    .await
                    .unwrap();
            }
        };

        // 1. Saved model key in auth.json takes priority (even if host DEEPSEEK_API_KEY env is set).
        save_ds_key("sk-auth-model-key-v1").await;
        assert!(auth.has_reusable_deepseek_api_key());
        assert_eq!(
            initial_ws.masked_view_with_auth(&auth)["providers"]["deepseek"]["resolvedModelApiKey"],
            true
        );
        web.search(
            SearchInput {
                query: Some("win11".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            seen_auth.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-auth-model-key-v1")
        );

        // 2. Updating the model provider key immediately propagates to the same WebAccess instance.
        save_ds_key("sk-auth-model-key-v2").await;
        web.search(
            SearchInput {
                query: Some("win11".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            seen_auth.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-auth-model-key-v2")
        );

        // 3. Runtime override on ModelRuntime propagates immediately and restores on removal.
        auth.runtime()
            .credentials()
            .set_runtime_api_key("deepseek", "sk-runtime-override-key");
        web.search(
            SearchInput {
                query: Some("win11".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            seen_auth.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-runtime-override-key")
        );
        auth.runtime()
            .credentials()
            .remove_runtime_api_key("deepseek");

        // 4. Independent key in web-search.json overrides model key; clearApiKey probe tests model key.
        let mut with_independent = initial_ws.clone();
        with_independent.providers.deepseek.api_key = "sk-independent-search-key".into();
        std::fs::write(
            &ws_path,
            serde_json::to_vec_pretty(&with_independent).unwrap(),
        )
        .unwrap();
        web.search(
            SearchInput {
                query: Some("win11".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            seen_auth.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-independent-search-key")
        );
        let probe = web
            .probe_provider(
                WebSearchProvider::Deepseek,
                None,
                None,
                Some(true),
                true,
                CancellationToken::new(),
            )
            .await;
        assert_eq!(probe["ok"], true);
        assert_eq!(
            seen_auth.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-auth-model-key-v2")
        );

        // 5. Redirecting the model provider baseUrl to a third-party host disables reuse (no key leak).
        std::fs::write(&ws_path, serde_json::to_vec_pretty(&initial_ws).unwrap()).unwrap();
        std::fs::write(
            config_dir.join("models.json"),
            json!({
                "providers": {
                    "deepseek": { "baseUrl": "https://relay.example.com/v1" }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert!(!auth.is_deepseek_official_endpoint());
        assert!(!auth.has_reusable_deepseek_api_key());
        assert_eq!(
            initial_ws.masked_view_with_auth(&auth)["providers"]["deepseek"]["resolvedModelApiKey"],
            false
        );
        let err = web
            .search(
                SearchInput {
                    query: Some("win11".into()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("未配置 DeepSeek Search API Key"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn standalone_deepseek_reuse_handles_bom_templates_and_models_json() {
        let dir = std::env::temp_dir().join(format!(
            "cst-web-access-standalone-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ws_path = dir.join("web-search.json");

        let mut cfg = WebSearchConfig {
            default_provider: WebSearchProvider::Deepseek,
            provider_order: vec![WebSearchProvider::Deepseek, WebSearchProvider::Exa],
            ..Default::default()
        };
        cfg.providers.deepseek.enabled = true;
        cfg.providers.deepseek.reuse_model_api_key = true;
        cfg.providers.exa.enabled = false;
        std::fs::write(&ws_path, serde_json::to_vec_pretty(&cfg).unwrap()).unwrap();

        // 1. UTF-8 BOM + ${VAR} template with per-entry env map in auth.json.
        let bom_auth = format!(
            "\u{feff}{}",
            json!({
                "deepseek": {
                    "type": "api_key",
                    "key": "${DS_TPL_KEY}",
                    "env": { "DS_TPL_KEY": "sk-bom-template-key" }
                }
            })
        );
        std::fs::write(dir.join("auth.json"), bom_auth).unwrap();
        assert_eq!(
            cfg.masked_view(Some(&dir))["providers"]["deepseek"]["resolvedModelApiKey"],
            true
        );

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = seen.clone();
        let transport = ScriptedTransport::new(move |req| {
            let auth_hdr = req
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            seen_clone.lock().unwrap().push(auth_hdr);
            Ok(HttpResponse {
                status: 200,
                body: json!({
                    "results": [{
                        "title": "OK",
                        "url": "https://example.com",
                        "snippet": "ok",
                        "rerank_score": 0.9
                    }]
                })
                .to_string(),
            })
        });
        let web = WebAccess::from_config(&ws_path)
            .unwrap()
            .with_transport_override(transport);
        web.search(
            SearchInput {
                query: Some("bom".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            seen.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-bom-template-key")
        );

        // 2. Fallback to models.json apiKey when auth.json has no deepseek entry.
        std::fs::remove_file(dir.join("auth.json")).unwrap();
        std::fs::write(
            dir.join("models.json"),
            json!({
                "providers": {
                    "deepseek": { "apiKey": "sk-from-models-json" }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            cfg.masked_view(Some(&dir))["providers"]["deepseek"]["resolvedModelApiKey"],
            true
        );
        web.search(
            SearchInput {
                query: Some("models-json".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            seen.lock().unwrap().last().map(String::as_str),
            Some("Bearer sk-from-models-json")
        );

        // 3. Non-official baseUrl in models.json blocks reuse even when apiKey is present.
        std::fs::write(
            dir.join("models.json"),
            json!({
                "providers": {
                    "deepseek": {
                        "baseUrl": "https://proxy.example.com/v1",
                        "apiKey": "sk-proxy-only"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            cfg.masked_view(Some(&dir))["providers"]["deepseek"]["resolvedModelApiKey"],
            false
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_fetch_blocks_search_engine_serp_urls_only() {
        for blocked in [
            "https://html.duckduckgo.com/html/?q=nvidia+621.01",
            "https://lite.duckduckgo.com/lite/?q=rtx+5070",
            "https://www.bing.com/search?q=maxsun+b760m",
            "https://cn.bing.com/search?format=rss&q=maxsun",
            "https://www.google.com/search?q=whea+17",
            "https://www.baidu.com/s?wd=maxsun",
            "https://www.sogou.com/web?query=maxsun",
            "https://www.mojeek.com/search?q=rtx",
            "https://search.marginalia.nu/search?query=rtx",
            "https://searx.be/search?q=rtx",
        ] {
            let parsed = url::Url::parse(blocked).unwrap();
            assert!(
                blocked_search_engine_serp_error(&parsed).is_some(),
                "expected search engine SERP to be blocked: {blocked}"
            );
        }

        for allowed in [
            "https://learn.microsoft.com/en-us/windows/win32/wes/windows-event-log",
            "https://www.maxsun.com.cn/down/mb/intel/",
            "https://www.techpowerup.com/download/nvidia-geforce-graphics-drivers/",
            "https://pci-ids.ucw.cz/read/PC/8086/7a06",
            "https://github.com/earendil-works/pi",
        ] {
            let parsed = url::Url::parse(allowed).unwrap();
            assert!(
                blocked_search_engine_serp_error(&parsed).is_none(),
                "expected normal page to be allowed: {allowed}"
            );
        }
    }
}
