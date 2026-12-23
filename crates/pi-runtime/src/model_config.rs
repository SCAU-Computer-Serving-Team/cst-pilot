use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use pi_ai::{
    AnyModel, ApiKeyAuth, AuthResult, ClassifierModel, CreateProviderOptions, Model, ModelCost,
    ModelCostTier, ModelImageInputLimits, ModelImageResizeOptions, ModelInputLimits,
    ModelInputModality, ModelPromptCache, ModelThinkingLevel, Provider, ProviderApiConfig,
    ProviderAuth, ProviderCompat, ProviderHeaders, RefreshModelsInput, SystemOneCompat,
    create_provider, merge_provider_headers, standard_chat_api_config,
    typesafe_system_one_classifier,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ConfigValueResolver;
use crate::config_value::{ConfigValueSource, is_command_config_value, is_config_value_configured};
use crate::settings_manager::strip_json_comments;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialModelCost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiers: Option<Vec<ModelCostTier>>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsJsonModel {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub model_type: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<BTreeMap<ModelThinkingLevel, Option<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<ModelInputModality>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<ModelInputLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<ModelCost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<ModelPromptCache>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params_by_thinking_level:
        Option<BTreeMap<ModelThinkingLevel, BTreeMap<String, Value>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compat: Option<ProviderCompat>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsJsonModelOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<BTreeMap<ModelThinkingLevel, Option<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<ModelInputModality>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<ModelInputLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<PartialModelCost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<ModelPromptCache>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling_params_by_thinking_level:
        Option<BTreeMap<ModelThinkingLevel, BTreeMap<String, Value>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compat: Option<ProviderCompat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsJsonClassifierModelOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Vec<ModelInputModality>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<ModelInputLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<PartialModelCost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compat: Option<SystemOneCompat>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsJsonProvider {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compat: Option<ProviderCompat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_header: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ModelsJsonModel>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_overrides: Option<BTreeMap<String, ModelsJsonModelOverride>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classifier_model_overrides: Option<BTreeMap<String, ModelsJsonClassifierModelOverride>>,
}

impl std::fmt::Debug for ModelsJsonModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelsJsonModel")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ModelsJsonModelOverride {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelsJsonModelOverride")
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ModelsJsonProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelsJsonProvider")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("api", &self.api)
            .field(
                "header_keys",
                &self.headers.as_ref().map(|h| h.keys().collect::<Vec<_>>()),
            )
            .field("auth_header", &self.auth_header)
            .field(
                "model_count",
                &self.models.as_ref().map_or(0, std::vec::Vec::len),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ModelConfig {
    providers: BTreeMap<String, ModelsJsonProvider>,
    error: Option<String>,
}

impl ModelConfig {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn load(models_json_path: Option<&Path>) -> Self {
        let Some(path) = models_json_path else {
            return Self::empty();
        };
        if !path.exists() {
            return Self::empty();
        }
        let mut raw = String::new();
        if let Err(err) = File::open(path).and_then(|mut f| f.read_to_string(&mut raw)) {
            return Self {
                providers: BTreeMap::new(),
                error: Some(format!(
                    "Failed to load models.json: {err}\n\nFile: {}",
                    path.display()
                )),
            };
        }
        Self::from_json_str(&raw, Some(path))
    }

    pub fn from_json_str(raw: &str, path_hint: Option<&Path>) -> Self {
        let suffix = path_hint
            .map(|p| format!("\n\nFile: {}", p.display()))
            .unwrap_or_default();
        let stripped = strip_json_comments(raw);
        let parsed: Value = match serde_json::from_str(&stripped) {
            Ok(v) => v,
            Err(_) => {
                return Self {
                    providers: BTreeMap::new(),
                    error: Some(format!(
                        "Failed to parse models.json: invalid JSON syntax{suffix}"
                    )),
                };
            }
        };

        let Some(root_obj) = parsed.as_object() else {
            return Self {
                providers: BTreeMap::new(),
                error: Some(format!(
                    "Invalid models.json schema:\n  - root: expected an object{suffix}"
                )),
            };
        };
        let Some(prov_val) = root_obj.get("providers") else {
            return Self {
                providers: BTreeMap::new(),
                error: Some(format!(
                    "Invalid models.json schema:\n  - providers: required property missing{suffix}"
                )),
            };
        };
        let Some(prov_obj) = prov_val.as_object() else {
            return Self {
                providers: BTreeMap::new(),
                error: Some(format!(
                    "Invalid models.json schema:\n  - providers: expected an object{suffix}"
                )),
            };
        };

        let mut providers = BTreeMap::new();
        let mut schema_errors = Vec::new();

        for (index, (provider_id, val)) in prov_obj.iter().enumerate() {
            match serde_json::from_value::<ModelsJsonProvider>(val.clone()) {
                Ok(prov) => {
                    validate_provider_schema(&format!("[{index}]"), &prov, &mut schema_errors);
                    providers.insert(provider_id.clone(), prov);
                }
                Err(_) => {
                    schema_errors.push(format!(
                        "  - providers[{index}]: invalid field type or value"
                    ));
                }
            }
        }

        if !schema_errors.is_empty() {
            return Self {
                providers: BTreeMap::new(),
                error: Some(format!(
                    "Invalid models.json schema:\n{}{suffix}",
                    schema_errors.join("\n")
                )),
            };
        }

        Self {
            providers,
            error: None,
        }
    }

    pub fn get_provider(&self, provider_id: &str) -> Option<&ModelsJsonProvider> {
        self.providers.get(provider_id)
    }

    pub fn get_provider_ids(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    pub fn get_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

fn valid_classifier_api(api: &str) -> bool {
    matches!(api, pi_ai::known_classifier_api::TYPESAFE_SYSTEM_ONE)
}

fn valid_api(api: &str) -> bool {
    matches!(
        api,
        pi_ai::known_api::OPENAI_COMPLETIONS
            | pi_ai::known_api::OPENAI_RESPONSES
            | pi_ai::known_api::OPENAI_CODEX_RESPONSES
            | pi_ai::known_api::ANTHROPIC_MESSAGES
            | pi_ai::known_api::GOOGLE_GENERATIVE_AI
            | pi_ai::known_api::GOOGLE_VERTEX
    )
}

fn valid_base_url(value: &str) -> bool {
    let normalized = value.replace("{location}", "global");
    url::Url::parse(&normalized)
        .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
}

fn validate_provider_schema(
    provider_id: &str,
    prov: &ModelsJsonProvider,
    errors: &mut Vec<String>,
) {
    if prov.api.as_deref().is_some_and(|api| !valid_api(api)) {
        errors.push(format!("  - providers.{provider_id}.api: unsupported API"));
    }
    if prov
        .base_url
        .as_deref()
        .is_some_and(|url| !valid_base_url(url))
    {
        errors.push(format!(
            "  - providers.{provider_id}.baseUrl: expected an HTTP(S) URL"
        ));
    }
    if let Some(name) = &prov.name
        && name.is_empty()
    {
        errors.push(format!(
            "  - providers.{provider_id}.name: must not be empty"
        ));
    }
    if let Some(base_url) = &prov.base_url
        && base_url.is_empty()
    {
        errors.push(format!(
            "  - providers.{provider_id}.baseUrl: must not be empty"
        ));
    }
    if let Some(api_key) = &prov.api_key
        && api_key.is_empty()
    {
        errors.push(format!(
            "  - providers.{provider_id}.apiKey: must not be empty"
        ));
    }
    if let Some(models) = &prov.models {
        for (idx, m) in models.iter().enumerate() {
            let entry_type = m.model_type.as_deref().unwrap_or("chat");
            if !matches!(entry_type, "chat" | "classifier") {
                errors.push(format!(
                    "  - providers.{provider_id}.models.{idx}.type: must be \"chat\" or \"classifier\""
                ));
                continue;
            }
            if entry_type == "classifier" {
                if let Some(api) = m.api.as_deref() {
                    if valid_api(api) {
                        errors.push(format!(
                            "  - providers.{provider_id}.models.{idx}.api: \"{api}\" is a chat API. Remove \"type\" or set it to \"chat\""
                        ));
                    } else if !valid_classifier_api(api) {
                        errors.push(format!(
                            "  - providers.{provider_id}.models.{idx}.api: unsupported classifier API"
                        ));
                    }
                }
                if m.context_window.is_none_or(|cw| cw == 0) {
                    errors.push(format!(
                        "  - providers.{provider_id}.models.{idx}.contextWindow: required and must be > 0 for classifier models"
                    ));
                }
            } else if let Some(api) = m.api.as_deref() {
                if valid_classifier_api(api) {
                    errors.push(format!(
                        "  - providers.{provider_id}.models.{idx}.api: \"{api}\" is a classifier API. Set \"type\": \"classifier\""
                    ));
                } else if !valid_api(api) {
                    errors.push(format!(
                        "  - providers.{provider_id}.models.{idx}.api: unsupported API"
                    ));
                }
            }
            if m.base_url
                .as_deref()
                .is_some_and(|url| !valid_base_url(url))
            {
                errors.push(format!(
                    "  - providers.{provider_id}.models.{idx}.baseUrl: expected an HTTP(S) URL"
                ));
            }
            if m.id.is_empty() {
                errors.push(format!(
                    "  - providers.{provider_id}.models.{idx}.id: must not be empty"
                ));
            }
            if entry_type == "chat" && m.context_window == Some(0) {
                errors.push(format!(
                    "  - providers.{provider_id}.models.{idx}.contextWindow: must be > 0"
                ));
            }
            if m.max_tokens == Some(0) {
                errors.push(format!(
                    "  - providers.{provider_id}.models.{idx}.maxTokens: must be > 0"
                ));
            }
        }
    }
    if let Some(overrides) = &prov.model_overrides {
        for (index, (_, ov)) in overrides.iter().enumerate() {
            let mid = format!("[{index}]");
            if ov.context_window == Some(0) {
                errors.push(format!(
                    "  - providers.{provider_id}.modelOverrides.{mid}.contextWindow: must be > 0"
                ));
            }
            if ov.max_tokens == Some(0) {
                errors.push(format!(
                    "  - providers.{provider_id}.modelOverrides.{mid}.maxTokens: must be > 0"
                ));
            }
        }
    }
    if let Some(overrides) = &prov.classifier_model_overrides {
        for (index, (_, ov)) in overrides.iter().enumerate() {
            let mid = format!("[{index}]");
            if ov.context_window == Some(0) {
                errors.push(format!(
                    "  - providers.{provider_id}.classifierModelOverrides.{mid}.contextWindow: must be > 0"
                ));
            }
        }
    }
}

/// 大小写不敏感合并请求头（后覆盖前，保留覆盖方的大小写形式）。
pub fn merge_string_headers_case_insensitive(
    base: Option<&BTreeMap<String, String>>,
    overrides: Option<&BTreeMap<String, String>>,
) -> Option<BTreeMap<String, String>> {
    if base.is_none() && overrides.is_none() {
        return None;
    }
    let mut merged: BTreeMap<String, String> = base.cloned().unwrap_or_default();
    if let Some(ov) = overrides {
        for (name, val) in ov {
            let lower = name.to_ascii_lowercase();
            merged.retain(|k, _| k.to_ascii_lowercase() != lower);
            merged.insert(name.clone(), val.clone());
        }
    }
    (!merged.is_empty()).then_some(merged)
}

fn merge_json_value_objects(base: Option<&Value>, over: Option<&Value>) -> Option<Value> {
    match (base, over) {
        (Some(Value::Object(b)), Some(Value::Object(o))) => {
            let mut m: Map<String, Value> = b.clone();
            for (k, v) in o {
                m.insert(
                    k.clone(),
                    merge_json_value_objects(m.get(k), Some(v)).expect("override value"),
                );
            }
            Some(Value::Object(m))
        }
        (_, Some(o)) => Some(o.clone()),
        (Some(b), None) => Some(b.clone()),
        (None, None) => None,
    }
}

fn merge_btree_maps<K: Ord + Clone, V: Clone>(
    base: Option<&BTreeMap<K, V>>,
    over: Option<&BTreeMap<K, V>>,
) -> Option<BTreeMap<K, V>> {
    match (base, over) {
        (Some(b), Some(o)) => {
            let mut m = b.clone();
            for (k, v) in o {
                m.insert(k.clone(), v.clone());
            }
            Some(m)
        }
        (_, Some(o)) => Some(o.clone()),
        (Some(b), None) => Some(b.clone()),
        (None, None) => None,
    }
}

fn merge_value_maps(
    base: Option<&BTreeMap<String, Value>>,
    over: Option<&BTreeMap<String, Value>>,
) -> Option<BTreeMap<String, Value>> {
    if base.is_none() && over.is_none() {
        return None;
    }
    let mut merged = base.cloned().unwrap_or_default();
    if let Some(over) = over {
        for (key, value) in over {
            merged.insert(
                key.clone(),
                merge_json_value_objects(merged.get(key), Some(value)).expect("override value"),
            );
        }
    }
    Some(merged)
}

fn merge_compat_objects(base: &mut Value, over: &Value) {
    if let (Some(base), Some(over)) = (base.as_object_mut(), over.as_object()) {
        for (key, value) in over {
            if !value.is_null() {
                base.insert(
                    key.clone(),
                    merge_json_value_objects(base.get(key), Some(value)).expect("override value"),
                );
            }
        }
    }
}

pub fn merge_provider_compat(
    base: Option<&ProviderCompat>,
    over: Option<&ProviderCompat>,
) -> Option<ProviderCompat> {
    let Some(ov) = over else {
        return base.cloned();
    };
    let Some(b) = base else {
        return Some(ov.clone());
    };

    let mut base_val = serde_json::to_value(b).unwrap_or(Value::Object(Map::new()));
    let over_val = serde_json::to_value(ov).unwrap_or(Value::Object(Map::new()));
    merge_compat_objects(&mut base_val, &over_val);
    let mut merged: ProviderCompat =
        serde_json::from_value(base_val).unwrap_or_else(|_| ov.clone());
    merged.open_router_routing = merge_json_value_objects(
        b.open_router_routing.as_ref(),
        ov.open_router_routing.as_ref(),
    );
    merged.vercel_gateway_routing = merge_json_value_objects(
        b.vercel_gateway_routing.as_ref(),
        ov.vercel_gateway_routing.as_ref(),
    );
    merged.chat_template_kwargs = merge_value_maps(
        b.chat_template_kwargs.as_ref(),
        ov.chat_template_kwargs.as_ref(),
    );
    merged.chat_template_args = merge_value_maps(
        b.chat_template_args.as_ref(),
        ov.chat_template_args.as_ref(),
    );
    Some(merged)
}

pub fn merge_input_limits(
    base: Option<&ModelInputLimits>,
    over: Option<&ModelInputLimits>,
) -> Option<ModelInputLimits> {
    let Some(ov) = over else {
        return base.cloned();
    };
    let Some(b) = base else {
        return Some(ov.clone());
    };
    let images = match (&b.images, &ov.images) {
        (Some(bi), Some(oi)) => {
            let resize = match (&bi.resize, &oi.resize) {
                (Some(br), Some(or_opt)) => Some(ModelImageResizeOptions {
                    max_width: or_opt.max_width.or(br.max_width),
                    max_height: or_opt.max_height.or(br.max_height),
                    max_bytes: or_opt.max_bytes.or(br.max_bytes),
                    jpeg_quality: or_opt.jpeg_quality.or(br.jpeg_quality),
                }),
                (_, Some(or_opt)) => Some(or_opt.clone()),
                (Some(br), None) => Some(br.clone()),
                (None, None) => None,
            };
            Some(ModelImageInputLimits {
                resize,
                max_per_message: oi.max_per_message.or(bi.max_per_message),
                max_per_request: oi.max_per_request.or(bi.max_per_request),
            })
        }
        (_, Some(oi)) => Some(oi.clone()),
        (Some(bi), None) => Some(bi.clone()),
        (None, None) => None,
    };
    Some(ModelInputLimits {
        max_request_bytes: ov.max_request_bytes.or(b.max_request_bytes),
        images,
    })
}

pub fn merge_sampling_params_by_thinking_level(
    base: Option<&BTreeMap<ModelThinkingLevel, BTreeMap<String, Value>>>,
    over: Option<&BTreeMap<ModelThinkingLevel, BTreeMap<String, Value>>>,
) -> Option<BTreeMap<ModelThinkingLevel, BTreeMap<String, Value>>> {
    let Some(ov) = over else {
        return base.cloned();
    };
    let mut merged = base.cloned().unwrap_or_default();
    for (level, params) in ov {
        let entry = merged.entry(*level).or_default();
        for (k, v) in params {
            entry.insert(
                k.clone(),
                merge_json_value_objects(entry.get(k), Some(v)).expect("override value"),
            );
        }
    }
    Some(merged)
}

pub fn apply_model_override(model: &Model, ov: &ModelsJsonModelOverride) -> Model {
    Model {
        id: model.id.clone(),
        name: ov.name.clone().unwrap_or_else(|| model.name.clone()),
        model_type: model.model_type.clone(),
        api: model.api.clone(),
        provider: model.provider.clone(),
        base_url: model.base_url.clone(),
        reasoning: ov.reasoning.unwrap_or(model.reasoning),
        thinking_level_map: merge_btree_maps(
            model.thinking_level_map.as_ref(),
            ov.thinking_level_map.as_ref(),
        ),
        input: ov.input.clone().unwrap_or_else(|| model.input.clone()),
        input_limits: merge_input_limits(model.input_limits.as_ref(), ov.input_limits.as_ref()),
        cost: match &ov.cost {
            Some(c) => ModelCost {
                input: c.input.unwrap_or(model.cost.input),
                output: c.output.unwrap_or(model.cost.output),
                cache_read: c.cache_read.unwrap_or(model.cost.cache_read),
                cache_write: c.cache_write.unwrap_or(model.cost.cache_write),
                tiers: c.tiers.clone().or_else(|| model.cost.tiers.clone()),
            },
            None => model.cost.clone(),
        },
        prompt_cache: match (&model.prompt_cache, &ov.prompt_cache) {
            (Some(b), Some(o)) => Some(ModelPromptCache {
                short: o.short.or(b.short),
                long: o.long.or(b.long),
            }),
            (_, Some(o)) => Some(o.clone()),
            (Some(b), None) => Some(b.clone()),
            (None, None) => None,
        },
        context_window: ov.context_window.unwrap_or(model.context_window),
        max_tokens: ov.max_tokens.unwrap_or(model.max_tokens),
        sampling_params: merge_btree_maps(
            model.sampling_params.as_ref(),
            ov.sampling_params.as_ref(),
        ),
        sampling_params_by_thinking_level: merge_sampling_params_by_thinking_level(
            model.sampling_params_by_thinking_level.as_ref(),
            ov.sampling_params_by_thinking_level.as_ref(),
        ),
        headers: merge_string_headers_case_insensitive(model.headers.as_ref(), ov.headers.as_ref()),
        compat: merge_provider_compat(model.compat.as_ref(), ov.compat.as_ref()),
        rank: ov.rank.or(model.rank),
        label: ov.label.clone().or_else(|| model.label.clone()),
    }
}

fn system_one_compat_from_provider(compat: Option<&ProviderCompat>) -> Option<SystemOneCompat> {
    let compat = compat?;
    if compat.image_input.is_none() && compat.send_image_opt_in_header.is_none() {
        return None;
    }
    Some(SystemOneCompat {
        image_input: compat.image_input.clone(),
        send_image_opt_in_header: compat.send_image_opt_in_header,
        ..Default::default()
    })
}

pub fn apply_classifier_model_override(
    model: &ClassifierModel,
    ov: &ModelsJsonClassifierModelOverride,
) -> ClassifierModel {
    ClassifierModel {
        model_type: model.model_type.clone(),
        id: model.id.clone(),
        name: ov.name.clone().unwrap_or_else(|| model.name.clone()),
        api: model.api.clone(),
        provider: model.provider.clone(),
        base_url: model.base_url.clone(),
        input: ov.input.clone().unwrap_or_else(|| model.input.clone()),
        input_limits: merge_input_limits(model.input_limits.as_ref(), ov.input_limits.as_ref()),
        cost: match &ov.cost {
            Some(c) => ModelCost {
                input: c.input.unwrap_or(model.cost.input),
                output: c.output.unwrap_or(model.cost.output),
                cache_read: c.cache_read.unwrap_or(model.cost.cache_read),
                cache_write: c.cache_write.unwrap_or(model.cost.cache_write),
                tiers: c.tiers.clone().or_else(|| model.cost.tiers.clone()),
            },
            None => model.cost.clone(),
        },
        headers: merge_string_headers_case_insensitive(model.headers.as_ref(), ov.headers.as_ref()),
        context_window: ov.context_window.unwrap_or(model.context_window),
        compat: merge_provider_compat(model.compat.as_ref(), ov.compat.as_ref()),
    }
}

pub fn classifier_model_from_json(
    provider_id: &str,
    def: &ModelsJsonModel,
    provider_cfg: &ModelsJsonProvider,
    replaced: Option<&ClassifierModel>,
    builtin_base_url: Option<&str>,
) -> Result<ClassifierModel, String> {
    let api = def
        .api
        .as_deref()
        .or_else(|| replaced.map(|m| m.api.as_str()))
        .ok_or_else(|| {
            format!(
                "Provider {provider_id}, model {}: no \"api\" specified. Set it on the classifier model.",
                def.id
            )
        })?;
    if valid_api(api) {
        return Err(format!(
            "Provider {provider_id}, model {}: \"{api}\" is a chat API. Remove \"type\" or set it to \"chat\".",
            def.id
        ));
    }
    if !valid_classifier_api(api) {
        return Err(format!(
            "Provider {provider_id}, model {}: unsupported classifier API \"{api}\".",
            def.id
        ));
    }
    let base_url = def
        .base_url
        .as_deref()
        .or(provider_cfg.base_url.as_deref())
        .or(builtin_base_url)
        .or_else(|| replaced.map(|m| m.base_url.as_str()))
        .filter(|u| !u.is_empty())
        .ok_or_else(|| {
            format!(
                "Provider {provider_id}, model {}: no \"baseUrl\" specified. Set it on the model or the provider.",
                def.id
            )
        })?;
    if !valid_base_url(base_url) {
        return Err("Custom classifier model requires an HTTP(S) base URL".to_owned());
    }
    let context_window = def.context_window.filter(|cw| *cw > 0).ok_or_else(|| {
        format!(
            "Provider {provider_id}, model {}: invalid contextWindow",
            def.id
        )
    })?;
    let provider_compat = system_one_compat_from_provider(provider_cfg.compat.as_ref());
    let def_compat = system_one_compat_from_provider(def.compat.as_ref());
    Ok(ClassifierModel {
        model_type: "classifier".to_owned(),
        id: def.id.clone(),
        name: def.name.clone().unwrap_or_else(|| def.id.clone()),
        api: api.to_owned(),
        provider: provider_id.to_owned(),
        base_url: base_url.to_owned(),
        input: def
            .input
            .clone()
            .unwrap_or_else(|| vec![ModelInputModality::Text]),
        input_limits: def.input_limits.clone(),
        cost: def.cost.clone().unwrap_or_default(),
        headers: merge_string_headers_case_insensitive(
            provider_cfg.headers.as_ref(),
            def.headers.as_ref(),
        ),
        context_window,
        compat: merge_provider_compat(provider_compat.as_ref(), def_compat.as_ref()),
    })
}

pub fn model_from_json(
    provider_id: &str,
    def: &ModelsJsonModel,
    provider_cfg: &ModelsJsonProvider,
    default_model: Option<&Model>,
    builtin_base_url: Option<&str>,
) -> Result<Model, String> {
    let api = def
        .api
        .as_deref()
        .or(provider_cfg.api.as_deref())
        .or_else(|| default_model.map(|m| m.api.as_str()))
        .ok_or_else(|| {
            format!(
                "Provider {provider_id}, model {}: no \"api\" specified. Set at provider or model level.",
                def.id
            )
        })?;
    let base_url = def
        .base_url
        .as_deref()
        .or(provider_cfg.base_url.as_deref())
        .or(builtin_base_url)
        .or_else(|| default_model.map(|m| m.base_url.as_str()))
        .filter(|u| !u.is_empty())
        .ok_or_else(|| {
            format!("Provider {provider_id}: \"baseUrl\" is required when defining custom models.")
        })?;
    if valid_classifier_api(api) {
        return Err(format!(
            "Provider {provider_id}, model {}: \"{api}\" is a classifier API. Set \"type\": \"classifier\".",
            def.id
        ));
    }
    if !valid_api(api) || !valid_base_url(base_url) {
        return Err("Custom model requires a supported API and an HTTP(S) base URL".to_owned());
    }
    if def.context_window == Some(0) {
        return Err(format!(
            "Provider {provider_id}, model {}: invalid contextWindow",
            def.id
        ));
    }
    if def.max_tokens == Some(0) {
        return Err(format!(
            "Provider {provider_id}, model {}: invalid maxTokens",
            def.id
        ));
    }
    Ok(Model {
        id: def.id.clone(),
        name: def.name.clone().unwrap_or_else(|| def.id.clone()),
        model_type: None,
        api: api.to_owned(),
        provider: provider_id.to_owned(),
        base_url: base_url.to_owned(),
        reasoning: def.reasoning.unwrap_or(false),
        thinking_level_map: def.thinking_level_map.clone(),
        input: def
            .input
            .clone()
            .unwrap_or_else(|| vec![ModelInputModality::Text]),
        input_limits: def.input_limits.clone(),
        cost: def.cost.clone().unwrap_or_default(),
        prompt_cache: def.prompt_cache.clone(),
        context_window: def.context_window.unwrap_or(262_144),
        max_tokens: def.max_tokens.unwrap_or(65_536),
        sampling_params: def.sampling_params.clone(),
        sampling_params_by_thinking_level: def.sampling_params_by_thinking_level.clone(),
        headers: merge_string_headers_case_insensitive(
            provider_cfg.headers.as_ref(),
            def.headers.as_ref(),
        ),
        compat: merge_provider_compat(provider_cfg.compat.as_ref(), def.compat.as_ref()),
        rank: None,
        label: None,
    })
}

fn transform_models_list(
    provider_id: &str,
    items: Vec<AnyModel>,
    provider_cfg: &ModelsJsonProvider,
    builtin_base_url: Option<&str>,
) -> Result<(Vec<AnyModel>, BTreeSet<String>), String> {
    let default_chat = items.iter().find_map(|m| match m {
        AnyModel::Chat(c) => Some(c.clone()),
        AnyModel::Classifier(_) => None,
    });

    let mut out: Vec<AnyModel> = Vec::with_capacity(items.len());
    for item in items {
        match item {
            AnyModel::Chat(mut chat) => {
                if let Some(prov_url) = &provider_cfg.base_url {
                    chat.base_url = prov_url.clone();
                }
                if let Some(prov_api) = &provider_cfg.api {
                    chat.api = prov_api.clone();
                }
                if provider_cfg.headers.is_some() {
                    chat.headers = merge_string_headers_case_insensitive(
                        chat.headers.as_ref(),
                        provider_cfg.headers.as_ref(),
                    );
                }
                if provider_cfg.compat.is_some() {
                    chat.compat =
                        merge_provider_compat(chat.compat.as_ref(), provider_cfg.compat.as_ref());
                }
                if let Some(ov) = provider_cfg
                    .model_overrides
                    .as_ref()
                    .and_then(|m| m.get(&chat.id))
                {
                    chat = apply_model_override(&chat, ov);
                }
                out.push(AnyModel::Chat(chat));
            }
            AnyModel::Classifier(mut clf) => {
                if let Some(prov_url) = &provider_cfg.base_url {
                    clf.base_url = prov_url.clone();
                }
                if provider_cfg.headers.is_some() {
                    clf.headers = merge_string_headers_case_insensitive(
                        clf.headers.as_ref(),
                        provider_cfg.headers.as_ref(),
                    );
                }
                if let Some(prov_compat) =
                    system_one_compat_from_provider(provider_cfg.compat.as_ref())
                {
                    clf.compat = merge_provider_compat(clf.compat.as_ref(), Some(&prov_compat));
                }
                if let Some(ov) = provider_cfg
                    .classifier_model_overrides
                    .as_ref()
                    .and_then(|m| m.get(&clf.id))
                {
                    clf = apply_classifier_model_override(&clf, ov);
                }
                out.push(AnyModel::Classifier(clf));
            }
        }
    }

    let mut custom_ids = BTreeSet::new();
    if let Some(custom_defs) = &provider_cfg.models {
        for def in custom_defs {
            if def.model_type.as_deref() == Some("classifier") {
                let replaced = out.iter().find_map(|e| match e {
                    AnyModel::Classifier(c) if c.id == def.id => Some(c),
                    _ => None,
                });
                let mut custom_clf = classifier_model_from_json(
                    provider_id,
                    def,
                    provider_cfg,
                    replaced,
                    builtin_base_url,
                )?;
                if let Some(ov) = provider_cfg
                    .classifier_model_overrides
                    .as_ref()
                    .and_then(|m| m.get(&custom_clf.id))
                {
                    custom_clf = apply_classifier_model_override(&custom_clf, ov);
                }
                if let Some(pos) = out
                    .iter()
                    .position(|e| matches!(e, AnyModel::Classifier(c) if c.id == custom_clf.id))
                {
                    out[pos] = AnyModel::Classifier(custom_clf);
                } else {
                    out.push(AnyModel::Classifier(custom_clf));
                }
                continue;
            }
            let mut custom_model = model_from_json(
                provider_id,
                def,
                provider_cfg,
                default_chat.as_ref(),
                builtin_base_url,
            )?;
            if let Some(ov) = provider_cfg
                .model_overrides
                .as_ref()
                .and_then(|m| m.get(&custom_model.id))
            {
                custom_model = apply_model_override(&custom_model, ov);
            }
            custom_ids.insert(custom_model.id.clone());
            if let Some(pos) = out
                .iter()
                .position(|e| matches!(e, AnyModel::Chat(c) if c.id == custom_model.id))
            {
                out[pos] = AnyModel::Chat(custom_model);
            } else {
                out.push(AnyModel::Chat(custom_model));
            }
        }
    }

    Ok((out, custom_ids))
}

/// 将内置（或扩展）`Provider` 与 `models.json` 中的 `ModelsJsonProvider` 合成为完整 `Provider`：
/// 保留原生分类器、模型过滤与动态刷新能力，并接入配置凭据、`auth_header` 与大小写无关请求头。
pub fn compose_provider_with_model_config(
    provider_id: &str,
    base_provider: Option<&Provider>,
    provider_cfg: Option<&ModelsJsonProvider>,
    resolver: &ConfigValueResolver,
) -> Result<Option<Provider>, String> {
    let Some(cfg) = provider_cfg else {
        return Ok(base_provider.cloned());
    };

    let mut opts = match base_provider {
        Some(base) => base.to_create_options(),
        None => CreateProviderOptions {
            id: provider_id.to_owned(),
            name: Some(cfg.name.clone().unwrap_or_else(|| provider_id.to_owned())),
            base_url: cfg.base_url.clone(),
            headers: None,
            auth: ProviderAuth::api_key(ApiKeyAuth::from_env(provider_id, provider_id)),
            models: Vec::new(),
            fetch_models: None,
            filter_models: None,
            api: Some(standard_chat_api_config()),
            classifiers: None,
        },
    };

    if let Some(name) = &cfg.name {
        opts.name = Some(name.clone());
    }
    let builtin_base_url = opts.base_url.clone();
    if let Some(base_url) = &cfg.base_url {
        opts.base_url = Some(base_url.clone());
    }

    let (transformed_models, custom_ids) =
        transform_models_list(provider_id, opts.models, cfg, builtin_base_url.as_deref())?;
    opts.models = transformed_models;

    // 若内置 Provider 具有 filter_models，使 models.json 显式声明的 custom_ids 绕过内置过滤（如 openrouter 自定义模型）
    if let Some(orig_filter) = opts.filter_models.take() {
        let custom_ids_clone = custom_ids.clone();
        opts.filter_models = Some(Arc::new(move |models, cred| {
            let native: Vec<Model> = models
                .iter()
                .filter(|m| !custom_ids_clone.contains(&m.id))
                .cloned()
                .collect();
            let mut filtered = orig_filter(&native, cred);
            filtered.extend(
                models
                    .iter()
                    .filter(|m| custom_ids_clone.contains(&m.id))
                    .cloned(),
            );
            filtered
        }));
    }

    // 若内置 Provider 具有动态刷新 fetch_models，对刷新返回的模型同样应用 models.json 覆写与自定义模型合并
    if let Some(orig_fetch) = opts.fetch_models.take() {
        let pid = provider_id.to_owned();
        let cfg_clone = cfg.clone();
        let b_url = builtin_base_url.clone();
        opts.fetch_models = Some(Arc::new(move |input: RefreshModelsInput| {
            let orig = orig_fetch.clone();
            let pid = pid.clone();
            let cfg_c = cfg_clone.clone();
            let b_u = b_url.clone();
            Box::pin(async move {
                let fetched = orig(input).await?;
                let (merged, _) = transform_models_list(&pid, fetched, &cfg_c, b_u.as_deref())?;
                Ok(merged)
            })
        }));
    }

    if opts.api.is_none() {
        opts.api = Some(standard_chat_api_config());
    } else if let Some(ProviderApiConfig::Single(single)) = opts.api.clone() {
        let native_apis: BTreeSet<String> = base_provider
            .into_iter()
            .flat_map(Provider::get_models)
            .map(|model| model.api)
            .collect();
        let needs_additional_api = opts
            .models
            .iter()
            .any(|model| matches!(model, AnyModel::Chat(chat) if !native_apis.contains(&chat.api)));
        if needs_additional_api {
            let mut by_api = match standard_chat_api_config() {
                ProviderApiConfig::ByApi(map) => map,
                ProviderApiConfig::Single(_) => BTreeMap::new(),
            };
            for api in native_apis {
                by_api.insert(api, single.clone());
            }
            opts.api = Some(ProviderApiConfig::ByApi(by_api));
        }
    }

    // 若配置声明了内置 typesafe-system-one 分类器且底层 Provider 未自带该实现，自动挂接内置分类器执行器（#12140）
    let needs_system_one = opts.models.iter().any(|model| {
        matches!(
            model,
            AnyModel::Classifier(clf) if clf.api == pi_ai::known_classifier_api::TYPESAFE_SYSTEM_ONE
        )
    });
    if needs_system_one {
        let classifiers = opts.classifiers.get_or_insert_with(BTreeMap::new);
        classifiers
            .entry(pi_ai::known_classifier_api::TYPESAFE_SYSTEM_ONE.to_owned())
            .or_insert_with(typesafe_system_one_classifier);
    }

    // 合成认证与请求头解析
    if cfg.api_key.is_some() || cfg.headers.is_some() || cfg.auth_header == Some(true) {
        let base_auth = opts.auth.clone();
        let allows_models_json_api_key = base_auth.api_key.as_ref().is_some_and(|a| !a.env_only)
            || (base_auth.api_key.is_none() && base_auth.oauth.is_none());
        let cfg_key = cfg.api_key.clone().filter(|_| allows_models_json_api_key);
        let cfg_headers = cfg.headers.clone();
        let auth_header = cfg.auth_header.unwrap_or(false);

        let composed_oauth = base_auth.oauth.clone().map(|mut oauth| {
            if cfg_headers.is_some() || auth_header {
                let orig_to_auth = oauth.to_auth.clone();
                let orig_to_auth_async = oauth.to_auth_async.clone();
                let headers_cfg = cfg_headers.clone();
                let resolver_oauth = resolver.clone();
                let apply_oauth_headers = Arc::new(
                    move |mut model_auth: pi_ai::ModelAuth,
                          env: Option<pi_ai::ProviderEnv>,
                          cancel: Option<tokio_util::sync::CancellationToken>|
                          -> Result<pi_ai::ModelAuth, String> {
                        if let Some(h_map) = &headers_cfg
                            && let Some(rm) = resolver_oauth.resolve_headers_or_throw(
                                Some(h_map),
                                env.as_ref(),
                                ConfigValueSource::Global,
                                cancel.as_ref(),
                            )?
                        {
                            let ph: ProviderHeaders =
                                rm.into_iter().map(|(k, v)| (k, Some(v))).collect();
                            model_auth.headers =
                                merge_provider_headers(model_auth.headers, Some(&ph));
                        }
                        if auth_header && let Some(key) = &model_auth.api_key {
                            let mut bearer = ProviderHeaders::new();
                            bearer.insert("Authorization".to_owned(), Some(format!("Bearer {key}")));
                            model_auth.headers =
                                merge_provider_headers(model_auth.headers, Some(&bearer));
                        }
                        Ok(model_auth)
                    },
                );
                let sync_apply = apply_oauth_headers.clone();
                let sync_orig = orig_to_auth.clone();
                oauth.to_auth = Arc::new(move |cred| {
                    let model_auth = sync_orig(cred)?;
                    sync_apply(model_auth, None, None)
                });
                oauth.to_auth_async = Some(Arc::new(move |cred, env, cancel| {
                    let apply = apply_oauth_headers.clone();
                    let orig_sync = orig_to_auth.clone();
                    let orig_async = orig_to_auth_async.clone();
                    Box::pin(async move {
                        let base_model_auth = if let Some(f) = orig_async {
                            f(cred, env.clone(), cancel.clone()).await?
                        } else {
                            orig_sync(cred)?
                        };
                        let cancel = cancel.map(|t| t.child_token()).unwrap_or_default();
                        let _cancel_on_drop = cancel.clone().drop_guard();
                        let worker_cancel = cancel.clone();
                        let worker = tokio::task::spawn_blocking(move || {
                            apply(base_model_auth, env, Some(worker_cancel))
                        });
                        tokio::select! { biased;
                            _ = cancel.cancelled() => Err("Request was aborted".to_owned()),
                            result = worker => result.map_err(|_| "Provider configuration resolution task failed".to_owned())?,
                        }
                    })
                }));
            }
            oauth
        });

        // 纯 OAuth 服务商（如 openai-codex）始终不暴露或接受 API Key 认证
        let should_compose_api_key = base_auth.api_key.is_some() || composed_oauth.is_none();
        let has_explicit_auth_header_cfg = allows_models_json_api_key
            && !matches!(
                provider_id,
                "cloudflare-workers-ai" | "cloudflare-ai-gateway"
            )
            && cfg_headers
                .as_ref()
                .is_some_and(|m| m.keys().any(|k| is_auth_header_name(k)));
        let composed_api_key = if should_compose_api_key {
            let resolver_clone = resolver.clone();
            let pid = provider_id.to_owned();
            let base_api_auth = base_auth.api_key.clone();
            let keyless = base_api_auth
                .as_ref()
                .is_some_and(|auth| auth.configured_without_credentials);
            let env_only = base_api_auth.as_ref().is_some_and(|auth| auth.env_only);
            let login_fn = base_api_auth.as_ref().and_then(|a| a.login_fn.clone());

            let resolve_composed = Arc::new(
                move |cred: Option<pi_ai::ApiKeyCredential>,
                      env: Option<pi_ai::ProviderEnv>,
                      cancel: Option<tokio_util::sync::CancellationToken>| {
                    let has_cred_key = cred
                        .as_ref()
                        .and_then(|c| c.key.as_ref())
                        .is_some_and(|k| !k.is_empty());

                    let base_res = if has_cred_key
                        && let Some(ref api_auth) = base_api_auth
                        && !api_auth.env_only
                    {
                        (api_auth.resolve)(cred.clone(), env.clone())?
                    } else if let Some(raw_cfg_key) = &cfg_key {
                        let merged_env =
                            match (cred.as_ref().and_then(|c| c.env.clone()), env.clone()) {
                                (Some(mut a), Some(b)) => {
                                    a.extend(b);
                                    Some(a)
                                }
                                (Some(a), None) => Some(a),
                                (None, Some(b)) => Some(b),
                                (None, None) => None,
                            };
                        let resolved_key = resolver_clone.resolve_or_throw(
                            raw_cfg_key,
                            &format!("API key for provider \"{pid}\""),
                            merged_env.as_ref(),
                            ConfigValueSource::Global,
                            cancel.as_ref(),
                        )?;
                        let cfg_source = Some(if is_command_config_value(raw_cfg_key) {
                            "models_json_command".to_owned()
                        } else {
                            "models_json_key".to_owned()
                        });
                        if let Some(ref api_auth) = base_api_auth
                            && !api_auth.env_only
                        {
                            (api_auth.resolve)(
                                Some(pi_ai::ApiKeyCredential {
                                    key: Some(resolved_key),
                                    env: cred.as_ref().and_then(|c| c.env.clone()),
                                }),
                                env.clone(),
                            )?
                            .map(|mut r| {
                                r.source = cfg_source;
                                r
                            })
                        } else {
                            Some(AuthResult {
                                auth: pi_ai::ModelAuth {
                                    api_key: Some(resolved_key),
                                    headers: None,
                                    base_url: None,
                                },
                                env: merged_env,
                                source: cfg_source,
                            })
                        }
                    } else if let Some(ref api_auth) = base_api_auth {
                        let effective_cred = if api_auth.env_only {
                            None
                        } else {
                            cred.clone()
                        };
                        (api_auth.resolve)(effective_cred, env.clone())?
                    } else {
                        None
                    };

                    if base_res.is_none() && !has_explicit_auth_header_cfg {
                        return Ok(None);
                    }

                    let env = base_res
                        .as_ref()
                        .and_then(|result| result.env.clone())
                        .or(env);
                    let final_api_key = base_res.as_ref().and_then(|r| r.auth.api_key.clone());
                    let mut source = base_res.as_ref().and_then(|r| r.source.clone());
                    let mut resolved_headers: Option<ProviderHeaders> =
                        base_res.as_ref().and_then(|r| r.auth.headers.clone());

                    if let Some(h_map) = &cfg_headers {
                        let resolved_map = resolver_clone.resolve_headers_or_throw(
                            Some(h_map),
                            env.as_ref(),
                            ConfigValueSource::Global,
                            cancel.as_ref(),
                        )?;
                        if let Some(rm) = resolved_map {
                            let ph: ProviderHeaders =
                                rm.into_iter().map(|(k, v)| (k, Some(v))).collect();
                            resolved_headers = merge_provider_headers(resolved_headers, Some(&ph));
                        }
                    }

                    if auth_header && let Some(key) = &final_api_key {
                        let mut bearer = ProviderHeaders::new();
                        bearer.insert("Authorization".to_owned(), Some(format!("Bearer {key}")));
                        resolved_headers = merge_provider_headers(resolved_headers, Some(&bearer));
                    }

                    let has_resolved_auth_header = resolved_headers.as_ref().is_some_and(|h| {
                        h.iter().any(|(k, v)| {
                            is_auth_header_name(k)
                                && v.as_ref().is_some_and(|s| !s.trim().is_empty())
                        })
                    });
                    let has_vertex_adc = pid == "google-vertex" && base_res.is_some();
                    if final_api_key.is_none() && !has_resolved_auth_header && !has_vertex_adc {
                        return Ok(None);
                    }
                    if source.is_none() && has_resolved_auth_header {
                        source = Some("models_json_headers".to_owned());
                    }

                    Ok(Some(AuthResult {
                        auth: pi_ai::ModelAuth {
                            api_key: final_api_key,
                            headers: resolved_headers,
                            base_url: base_res.and_then(|r| r.auth.base_url),
                        },
                        env,
                        source,
                    }))
                },
            );

            let sync_resolver = resolve_composed.clone();
            let resolve_fn: pi_ai::ApiKeyResolverFn =
                Arc::new(move |credential, env| sync_resolver(credential, env, None));
            let resolve_async: pi_ai::ApiKeyAsyncResolverFn = Arc::new(
                move |credential, env, cancel| {
                    let resolve = resolve_composed.clone();
                    Box::pin(async move {
                        let cancel = cancel.map(|token| token.child_token()).unwrap_or_default();
                        let _cancel_on_drop = cancel.clone().drop_guard();
                        let worker_cancel = cancel.clone();
                        let worker = tokio::task::spawn_blocking(move || {
                            resolve(credential, env, Some(worker_cancel))
                        });
                        tokio::select! { biased;
                            _ = cancel.cancelled() => Err("Request was aborted".to_owned()),
                            result = worker => result.map_err(|_| "Provider configuration resolution task failed".to_owned())?,
                        }
                    })
                },
            );

            Some(ApiKeyAuth {
                name: opts.name.clone().unwrap_or_else(|| provider_id.to_owned()),
                resolve: resolve_fn,
                resolve_async: Some(resolve_async),
                configured_without_credentials: keyless,
                env_only,
                login_fn,
            })
        } else {
            None
        };

        opts.auth = ProviderAuth {
            api_key: composed_api_key,
            oauth: composed_oauth,
        };
    }

    let mut provider = create_provider(opts)?;
    if let Some(default_fn) = base_provider.and_then(Provider::default_model_id_fn) {
        provider = provider.with_default_model_id(default_fn);
    }
    Ok(Some(provider))
}

fn is_auth_header_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("cf-aig-authorization")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("api-key")
        || name.eq_ignore_ascii_case("x-goog-api-key")
}

/// 只读检查 `models.json` 中的某服务商是否配置了可用凭据（零 Shell 命令执行）。
pub fn has_configured_models_json_auth(prov: &ModelsJsonProvider) -> Option<&'static str> {
    if let Some(key) = prov.api_key.as_deref() {
        return if is_command_config_value(key) {
            Some("models_json_command")
        } else if is_config_value_configured(key, None) {
            Some("models_json_key")
        } else {
            None
        };
    }
    let headers = prov.headers.as_ref()?;
    let mut has_auth_header = false;
    let mut has_command = false;
    for (k, v) in headers {
        if !is_auth_header_name(k) {
            continue;
        }
        if is_command_config_value(v) {
            has_auth_header = true;
            has_command = true;
        } else if is_config_value_configured(v, None) {
            has_auth_header = true;
        }
    }
    if !has_auth_header {
        None
    } else if has_command {
        Some("models_json_command")
    } else {
        Some("models_json_headers")
    }
}
