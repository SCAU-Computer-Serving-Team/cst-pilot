//! Shared PowerShell 7 runtime integrity check and per-entry availability model
//! (separating shared runtime verification from per-mode config switches and sandbox cooldown).

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::worker::verify_pwsh_runtime;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RuntimeIntegrityState {
    Ready {
        runtime_version: String,
        protocol_version: u32,
        unsigned_dev: bool,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EntryAvailability {
    Ready,
    DisabledByConfig { reason: String },
    Unavailable { reason: String },
}

impl EntryAvailability {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Ready => None,
            Self::DisabledByConfig { reason } | Self::Unavailable { reason } => Some(reason),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PwshCapabilities {
    pub runtime: RuntimeIntegrityState,
    pub sandbox: EntryAvailability,
    pub runbook: EntryAvailability,
    pub shell: EntryAvailability,
    pub is_admin: bool,
}

impl PwshCapabilities {
    pub fn evaluate(
        kit_root: &Path,
        pwsh_tool_enabled: bool,
        runbook_exec_disabled: bool,
        sandbox_degraded_reason: Option<String>,
        shell_blocked_reason: Option<String>,
        is_admin: bool,
    ) -> Self {
        let runtime = match verify_pwsh_runtime(kit_root) {
            Ok(verified) => RuntimeIntegrityState::Ready {
                runtime_version: verified.runtime_version,
                protocol_version: verified.protocol_version,
                unsigned_dev: verified.unsigned_dev,
            },
            Err(reason) => RuntimeIntegrityState::Unavailable { reason },
        };

        let runtime_err = match &runtime {
            RuntimeIntegrityState::Ready { .. } => None,
            RuntimeIntegrityState::Unavailable { reason } => Some(reason.clone()),
        };

        let sandbox = if !pwsh_tool_enabled {
            EntryAvailability::DisabledByConfig {
                reason: "已在设置中关闭只读 PowerShell 诊断工具。".to_owned(),
            }
        } else if let Some(reason) = &runtime_err {
            EntryAvailability::Unavailable {
                reason: reason.clone(),
            }
        } else if let Some(degraded) = sandbox_degraded_reason {
            EntryAvailability::Unavailable { reason: degraded }
        } else {
            EntryAvailability::Ready
        };

        let runbook = if runbook_exec_disabled {
            EntryAvailability::DisabledByConfig {
                reason: "已通过配置禁用命令清单运行，仅支持复制与导出。".to_owned(),
            }
        } else if let Some(reason) = &runtime_err {
            EntryAvailability::Unavailable {
                reason: reason.clone(),
            }
        } else {
            EntryAvailability::Ready
        };

        let shell = if let Some(reason) = &runtime_err {
            EntryAvailability::Unavailable {
                reason: reason.clone(),
            }
        } else if let Some(blocked) = shell_blocked_reason {
            EntryAvailability::Unavailable { reason: blocked }
        } else {
            EntryAvailability::Ready
        };

        Self {
            runtime,
            sandbox,
            runbook,
            shell,
            is_admin,
        }
    }
}
