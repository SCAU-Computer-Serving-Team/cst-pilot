use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::types::{ConstrainedSamplingConfig, Tool, ToolConstrainedSampling};

const UNSUPPORTED_STRICT_SCHEMA_KEYS: &[&str] = &[
    "$ref",
    "$defs",
    "definitions",
    "allOf",
    "oneOf",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
    "unevaluatedProperties",
    "propertyNames",
    "contains",
    "prefixItems",
    "not",
    "if",
    "then",
    "else",
];

fn is_structured_schema(schema: &Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return false;
    };
    let type_has_structured = match obj.get("type") {
        Some(Value::String(s)) => matches!(s.as_str(), "object" | "array"),
        Some(Value::Array(arr)) => arr
            .iter()
            .any(|v| matches!(v.as_str(), Some("object" | "array"))),
        _ => false,
    };
    type_has_structured || obj.contains_key("properties") || obj.contains_key("items")
}

fn schema_allows_null(schema: &Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return false;
    };
    if obj.get("const").is_some_and(|v| !v.is_null())
        || obj
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| !values.iter().any(Value::is_null))
    {
        return false;
    }
    let type_allows_null = match obj.get("type") {
        Some(Value::String(name)) => name == "null",
        Some(Value::Array(types)) => types.iter().any(|t| t == "null"),
        None => true,
        _ => false,
    };
    type_allows_null
        && obj
            .get("anyOf")
            .and_then(Value::as_array)
            .is_none_or(|variants| variants.iter().any(schema_allows_null))
}

pub type UnsupportedStrictKeywordFn<'a> = &'a dyn Fn(&str, &Value) -> bool;

fn make_node_strict(
    schema: &mut Value,
    unsupported_keyword: Option<UnsupportedStrictKeywordFn<'_>>,
) -> Result<(), String> {
    let Some(obj) = schema.as_object_mut() else {
        return Err("boolean schemas are unsupported".to_owned());
    };
    for &key in UNSUPPORTED_STRICT_SCHEMA_KEYS {
        if obj.contains_key(key) {
            return Err(format!("{key} schemas are unsupported"));
        }
    }
    if let Some(check) = unsupported_keyword {
        for (key, value) in obj.iter() {
            if check(key, value) {
                return Err(format!("{key} keyword is unsupported in strict mode"));
            }
        }
    }
    // OpenAI/Anthropic strict mode rejects nodes without a type; a bare enum counts as typed, a bare const does not.
    if !obj.contains_key("type") && !obj.contains_key("anyOf") && !obj.contains_key("enum") {
        return Err("schemas without a type are unsupported".to_owned());
    }

    if let Some(any_of) = obj.get_mut("anyOf") {
        let Some(variants) = any_of.as_array_mut() else {
            return Err("anyOf must contain at least one schema".to_owned());
        };
        if variants.is_empty() {
            return Err("anyOf must contain at least one schema".to_owned());
        }
        for variant in variants.iter_mut() {
            if is_structured_schema(variant) {
                return Err("object and array unions are unsupported".to_owned());
            }
            make_node_strict(variant, unsupported_keyword)?;
        }
    }

    if let Some(items) = obj.get_mut("items") {
        if items.is_array() {
            return Err("tuple schemas are unsupported".to_owned());
        }
        make_node_strict(items, unsupported_keyword)?;
    }

    let is_object = matches!(obj.get("type"), Some(Value::String(s)) if s == "object");
    if obj.contains_key("properties") && !is_object {
        return Err("properties require type object".to_owned());
    }
    if !is_object {
        return Ok(());
    }
    if let Some(addl) = obj.get("additionalProperties")
        && addl != &Value::Bool(false)
    {
        return Err("schema-valued or true additionalProperties is unsupported".to_owned());
    }
    if let Some(props) = obj.get("properties")
        && !props.is_object()
    {
        return Err("object properties must be a schema map".to_owned());
    }
    let mut required = BTreeSet::new();
    if let Some(req) = obj.get("required") {
        let Some(arr) = req.as_array() else {
            return Err("object required must be a string array".to_owned());
        };
        for item in arr {
            let Some(name) = item.as_str() else {
                return Err("object required must be a string array".to_owned());
            };
            required.insert(name.to_owned());
        }
    }

    let props_map = obj
        .entry("properties".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let props = props_map
        .as_object_mut()
        .ok_or_else(|| "object properties must be a schema map".to_owned())?;
    let prop_names: Vec<String> = props.keys().cloned().collect();
    if required.iter().any(|k| !props.contains_key(k)) {
        return Err("required contains an unknown property".to_owned());
    }
    for key in &prop_names {
        let prop = props.get_mut(key).expect("property exists");
        make_node_strict(prop, unsupported_keyword)?;
        if !required.contains(key) && !schema_allows_null(prop) {
            let original = prop.clone();
            *prop = json!({ "anyOf": [original, { "type": "null" }] });
        }
    }
    obj.insert(
        "required".to_owned(),
        Value::Array(prop_names.into_iter().map(Value::String).collect()),
    );
    obj.insert("additionalProperties".to_owned(), Value::Bool(false));
    Ok(())
}

/// 将工具参数 schema 转换为严格模式子集（支持提供方自定义的禁用关键词校验）。
pub fn make_strict_json_schema_with(
    schema: &Value,
    unsupported_keyword: Option<UnsupportedStrictKeywordFn<'_>>,
) -> Result<Value, String> {
    let mut cloned = schema.clone();
    let is_root_object = cloned
        .as_object()
        .and_then(|o| o.get("type"))
        .and_then(Value::as_str)
        == Some("object");
    if !is_root_object {
        return Err("root schema must have type object".to_owned());
    }
    make_node_strict(&mut cloned, unsupported_keyword)?;
    Ok(cloned)
}

/// 将工具参数 schema 转换为严格模式子集（对照 `makeStrictJsonSchema`）。
pub fn make_strict_json_schema(schema: &Value) -> Result<Value, String> {
    make_strict_json_schema_with(schema, None)
}

/// 判断工具是否声明了 `strict: "prefer"` 的 JSON Schema 受限采样。
pub fn prefers_json_schema_strict_sampling(tool: &Tool) -> bool {
    matches!(
        tool.constrained_sampling,
        Some(ToolConstrainedSampling::Config(
            ConstrainedSamplingConfig::JsonSchema { ref strict }
        )) if strict == "prefer"
    )
}

/// 解析单个工具在当前模型下是否启用严格 JSON Schema 采样（支持提供方自定义禁用关键词校验）。
/// 返回 `Ok(Some(true))` 表示启用严格模式，`Ok(None)` 表示非严格，`Err` 表示 `strict: "require"` 无法满足。
pub fn resolve_json_schema_strict_sampling_with(
    tool: &Tool,
    supports_strict_mode: bool,
    unsupported_keyword: Option<UnsupportedStrictKeywordFn<'_>>,
) -> Result<Option<bool>, String> {
    let Some(ToolConstrainedSampling::Config(ConstrainedSamplingConfig::JsonSchema { strict })) =
        &tool.constrained_sampling
    else {
        return Ok(None);
    };
    if supports_strict_mode {
        match make_strict_json_schema_with(&tool.parameters, unsupported_keyword) {
            Ok(_) => Ok(Some(true)),
            Err(reason) => {
                if strict == "require" {
                    Err(format!(
                        "Tool \"{}\" requires JSON-schema constrained sampling, but {reason}.",
                        tool.name
                    ))
                } else {
                    Ok(None)
                }
            }
        }
    } else if strict == "require" {
        Err(format!(
            "Tool \"{}\" requires JSON-schema constrained sampling, but strict tools are unsupported.",
            tool.name
        ))
    } else {
        Ok(None)
    }
}

/// 解析单个工具在当前模型下是否启用严格 JSON Schema 采样。
pub fn resolve_json_schema_strict_sampling(
    tool: &Tool,
    supports_strict_mode: bool,
) -> Result<Option<bool>, String> {
    resolve_json_schema_strict_sampling_with(tool, supports_strict_mode, None)
}

/// 根据严格模式选择返回转换后或原始的工具参数 schema。
pub fn get_json_schema_tool_parameters(tool: &Tool, strict: bool) -> Result<Value, String> {
    if strict {
        make_strict_json_schema(&tool.parameters)
    } else {
        Ok(tool.parameters.clone())
    }
}
