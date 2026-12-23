use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use crate::session_resources::register_session_resource_cleanup;

const MAX_SESSIONS_WITH_REJECTED_STRICT_TOOLS: usize = 10_000;

const STRICT_TOOL_LIMIT_ERROR_MESSAGES: &[&str] = &[
    "The compiled grammar is too large",
    "Too many strict tools (",
    "Schemas contains too many parameters with union types (",
];

// Claude 5.6+ rejects non-JSON-Schema keywords (e.g. `nullable`, `x-order`) in strict tool schemas.
const STRICT_TOOL_SCHEMA_ERROR_MESSAGE: &str =
    "is not supported, because it is not a JSON Schema keyword";

pub const SCHEMA_ENFORCEMENT_FAILED: &str = "schema_enforcement_failed";

/// Claude 拒绝严格工具的原因分类（对照 `StrictToolRejectionReason`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrictToolRejectionReason {
    StrictToolLimitsExceeded,
    StrictToolSchemaUnsupported,
    SchemaEnforcementFailed,
}

impl StrictToolRejectionReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::StrictToolLimitsExceeded => "strict_tool_limits_exceeded",
            Self::StrictToolSchemaUnsupported => "strict_tool_schema_unsupported",
            Self::SchemaEnforcementFailed => "schema_enforcement_failed",
        }
    }
}

/// 判断服务商报错文本是否属于 Claude 严格工具拒绝原因。
pub fn strict_tool_rejection_reason(message: &str) -> Option<StrictToolRejectionReason> {
    if STRICT_TOOL_LIMIT_ERROR_MESSAGES
        .iter()
        .any(|needle| message.contains(needle))
    {
        return Some(StrictToolRejectionReason::StrictToolLimitsExceeded);
    }
    if message.contains(STRICT_TOOL_SCHEMA_ERROR_MESSAGE) {
        return Some(StrictToolRejectionReason::StrictToolSchemaUnsupported);
    }
    None
}

fn rejected_sessions() -> &'static Mutex<VecDeque<String>> {
    static SESSIONS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    SESSIONS.get_or_init(|| {
        let _ = register_session_resource_cleanup(Arc::new(|session_id| {
            let mut guard = rejected_sessions()
                .lock()
                .expect("strict tool rejection set poisoned");
            if let Some(id) = session_id {
                guard.retain(|entry| entry != id);
            } else {
                guard.clear();
            }
        }));
        Mutex::new(VecDeque::new())
    })
}

/// 标记某会话的严格工具已被 Claude 拒绝；后续请求直接以非严格模式发送 `strict: "prefer"` 工具。
pub fn mark_strict_tools_rejected(session_id: Option<&str>) {
    let Some(id) = session_id else {
        return;
    };
    let mut guard = rejected_sessions()
        .lock()
        .expect("strict tool rejection set poisoned");
    if guard.iter().any(|existing| existing == id) {
        return;
    }
    guard.push_back(id.to_owned());
    while guard.len() > MAX_SESSIONS_WITH_REJECTED_STRICT_TOOLS {
        guard.pop_front();
    }
}

/// 返回该会话此前是否已触发 Claude 严格工具回退。
pub fn have_strict_tools_been_rejected(session_id: Option<&str>) -> bool {
    let Some(id) = session_id else {
        return false;
    };
    rejected_sessions()
        .lock()
        .expect("strict tool rejection set poisoned")
        .iter()
        .any(|existing| existing == id)
}
