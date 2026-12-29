//! 运行时环境变更感知 Hook：通过 `pi-session` 的 `before_agent_start` 在首轮、环境字段变化
//! 或上下文压缩裁剪掉旧快照后，向模型注入一次隐藏的 `cst-env-snapshot` 自定义消息。
//! 静态系统提示词保持不变，不破坏 Prompt Cache。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pi_ai::Model;
use pi_session::{
    BeforeAgentStartCustomMessageDraft, BeforeAgentStartEventResult, CustomMessageContent,
    ExtensionRegistrar, SessionEntry, build_context_entries,
};
use serde::{Deserialize, Serialize};

pub const ENV_SNAPSHOT_CUSTOM_TYPE: &str = "cst-env-snapshot";

/// 注入给模型的轻量运行时快照（不含用户名、主机名、硬件序列号或 MachineGuid 等敏感信息）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEnvSnapshot {
    pub model: String,
    pub os: String,
    pub is_windows_pe: bool,
    pub is_admin: bool,
    pub web_search_enabled: bool,
    pub kit_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwsh_runtime: Option<String>,
}

pub type EnvSnapshotProbeFn = Arc<dyn Fn(Option<&Model>) -> RuntimeEnvSnapshot + Send + Sync>;

/// 环境变更 Hook 句柄，挂载于 `CstPilotExtension`。
#[derive(Clone)]
pub struct EnvSnapshotHook {
    probe: EnvSnapshotProbeFn,
}

impl EnvSnapshotHook {
    pub fn for_kit_paths(kit_root: &Path, config_dir: &Path) -> Self {
        let root: PathBuf = kit_root.to_path_buf();
        let cfg: PathBuf = config_dir.to_path_buf();
        Self::with_probe(Arc::new(move |model| {
            probe_runtime_env_snapshot(&root, &cfg, model)
        }))
    }

    pub fn with_probe(probe: EnvSnapshotProbeFn) -> Self {
        Self { probe }
    }

    pub fn register(&self, api: &mut ExtensionRegistrar) {
        let probe = self.probe.clone();
        api.on_before_agent_start(Arc::new(move |_ev, ctx| {
            let probe = probe.clone();
            Box::pin(async move {
                let branch = ctx.session_branch();
                let active_model = ctx.model();
                let current = probe(active_model.as_ref());
                Ok(build_env_change_result(&branch, &current))
            })
        }));
    }
}

/// 采集当前宿主的公开运行环境快照（纯 Win32 注册表/Token/配置文件读取，无子进程开销）。
pub fn probe_runtime_env_snapshot(
    kit_root: &Path,
    config_dir: &Path,
    model: Option<&Model>,
) -> RuntimeEnvSnapshot {
    let public_os = cst_os::probe_public_os_environment();
    let web_search_enabled = !cst_os::is_offline_env_enabled()
        && crate::tools::web_access::WebSearchConfig::load_from_file(
            &config_dir.join("web-search.json"),
        )
        .is_ok_and(|cfg| cfg.enabled);
    let pwsh_runtime = match crate::pwsh::runtime_snapshot(kit_root) {
        Ok(verified) => Some(if public_os.is_windows_pe.unwrap_or(false) {
            format!(
                "内置 PowerShell 7.6 LTS · {} · WinPE 尽力兼容",
                verified.runtime_version
            )
        } else {
            format!("内置 PowerShell 7.6 LTS · {}", verified.runtime_version)
        }),
        Err(reason) => Some(format!(
            "不可用 · {}",
            reason.replace(['（', '）', '(', ')'], " ")
        )),
    };
    RuntimeEnvSnapshot {
        model: format_model_identity(model),
        os: format_os_summary(&public_os),
        is_windows_pe: public_os.is_windows_pe.unwrap_or(false),
        is_admin: public_os.is_admin.unwrap_or(false),
        web_search_enabled,
        kit_root: cst_os::strip_windows_verbatim_prefix(kit_root)
            .to_string_lossy()
            .into_owned(),
        pwsh_runtime,
    }
}

/// 格式化当前模型标识为 `provider/model_id`，例如 `google-vertex/gemini-2.5-pro`。
pub fn format_model_identity(model: Option<&Model>) -> String {
    let Some(model) = model else {
        return "未指定".to_owned();
    };
    let id = model.id.trim();
    let provider = model.provider.trim();
    match (provider.is_empty(), id.is_empty()) {
        (false, false) => format!("{provider}/{id}"),
        (true, false) => id.to_owned(),
        (false, true) => provider.to_owned(),
        (true, true) => {
            let name = model.name.trim();
            if name.is_empty() {
                "未指定".to_owned()
            } else {
                name.to_owned()
            }
        }
    }
}

/// 将 `PublicOsEnvironment` 格式化为简洁无括号单行描述，例如 `Windows 11 Pro 25H2 10.0.26200 x64`。
pub fn format_os_summary(env: &cst_os::PublicOsEnvironment) -> String {
    let mut parts = Vec::new();
    if let Some(name) = env
        .os_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(name.to_owned());
    } else if !env.os_platform.trim().is_empty() {
        parts.push(env.os_platform.trim().to_owned());
    }
    if let Some(display) = env
        .os_display_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(display.to_owned());
    }
    if !env.os_version.trim().is_empty() {
        parts.push(env.os_version.trim().to_owned());
    }
    if let Some(arch) = env
        .os_arch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(arch.to_owned());
    }
    if parts.is_empty() {
        "Unknown OS".to_owned()
    } else {
        parts.join(" ")
    }
}

/// 从当前分支的有效上下文（自动遵守最新 `Compaction` 裁剪边界）中提取最近一次环境快照。
pub fn latest_active_env_snapshot(branch: &[SessionEntry]) -> Option<RuntimeEnvSnapshot> {
    let active_entries = build_context_entries(branch, None, None);
    active_entries.iter().rev().find_map(|entry| {
        let SessionEntry::CustomMessage(cm) = entry else {
            return None;
        };
        if cm.custom_type != ENV_SNAPSHOT_CUSTOM_TYPE {
            return None;
        }
        let details = cm.details.as_ref()?;
        serde_json::from_value::<RuntimeEnvSnapshot>(details.clone()).ok()
    })
}

/// 对比当前快照与有效上下文中最近一次快照；一致时返回 `None`（零注入）。
pub fn build_env_change_result(
    branch: &[SessionEntry],
    current: &RuntimeEnvSnapshot,
) -> Option<BeforeAgentStartEventResult> {
    let previous = latest_active_env_snapshot(branch);
    if previous.as_ref() == Some(current) {
        return None;
    }

    let content = format_snapshot_message(previous.as_ref(), current);
    let details = serde_json::to_value(current).ok();
    Some(BeforeAgentStartEventResult {
        message: Some(BeforeAgentStartCustomMessageDraft {
            custom_type: ENV_SNAPSHOT_CUSTOM_TYPE.to_owned(),
            content: CustomMessageContent::Text(content),
            display: false,
            details,
        }),
        system_prompt: None,
    })
}

fn env_mode_label(is_windows_pe: bool) -> &'static str {
    if is_windows_pe {
        "WinPE"
    } else if cfg!(windows) {
        "常规 Windows"
    } else {
        "常规系统"
    }
}

fn privilege_label(is_admin: bool) -> &'static str {
    if is_admin {
        "管理员权限"
    } else {
        "普通用户权限"
    }
}

fn web_search_label(enabled: bool) -> &'static str {
    if enabled { "已开启" } else { "已关闭" }
}

fn describe_changes(previous: &RuntimeEnvSnapshot, current: &RuntimeEnvSnapshot) -> Vec<String> {
    let mut changes = Vec::new();
    if previous.model != current.model {
        changes.push(format!("当前模型：{} -> {}", previous.model, current.model));
    }
    if previous.os != current.os {
        changes.push(format!("系统：{} -> {}", previous.os, current.os));
    }
    if previous.is_windows_pe != current.is_windows_pe {
        changes.push(format!(
            "环境：{} -> {}",
            env_mode_label(previous.is_windows_pe),
            env_mode_label(current.is_windows_pe)
        ));
    }
    if previous.is_admin != current.is_admin {
        changes.push(format!(
            "权限：{} -> {}",
            privilege_label(previous.is_admin),
            privilege_label(current.is_admin)
        ));
    }
    if previous.web_search_enabled != current.web_search_enabled {
        changes.push(format!(
            "联网检索：{} -> {}",
            web_search_label(previous.web_search_enabled),
            web_search_label(current.web_search_enabled)
        ));
    }
    if previous.kit_root != current.kit_root {
        changes.push(format!(
            "工具箱目录：{} -> {}",
            previous.kit_root, current.kit_root
        ));
    }
    if previous.pwsh_runtime != current.pwsh_runtime {
        changes.push(format!(
            "内置 PowerShell：{} -> {}",
            previous.pwsh_runtime.as_deref().unwrap_or("未记录"),
            current.pwsh_runtime.as_deref().unwrap_or("未记录")
        ));
    }
    changes
}

fn format_snapshot_message(
    previous: Option<&RuntimeEnvSnapshot>,
    current: &RuntimeEnvSnapshot,
) -> String {
    let mut lines = Vec::with_capacity(8);
    if let Some(prev) = previous {
        lines.push("[运行环境已变更]".to_owned());
        let changes = describe_changes(prev, current);
        if !changes.is_empty() {
            lines.push(format!("变更项：{}", changes.join("；")));
        }
    } else {
        lines.push("[运行环境快照]".to_owned());
    }
    lines.push(format!("- 当前模型：{}", current.model));
    lines.push(format!("- 系统：{}", current.os));
    lines.push(format!("- 环境：{}", env_mode_label(current.is_windows_pe)));
    lines.push(format!("- 权限：{}", privilege_label(current.is_admin)));
    lines.push(format!(
        "- 联网检索：{}",
        web_search_label(current.web_search_enabled)
    ));
    lines.push(format!("- 工具箱目录：{}", current.kit_root));
    if let Some(rt) = &current.pwsh_runtime {
        lines.push(format!("- 内置 PowerShell：{rt}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_session::{CompactionEntry, CustomMessageEntry};

    fn sample_snapshot() -> RuntimeEnvSnapshot {
        RuntimeEnvSnapshot {
            model: "google-vertex/gemini-2.5-pro".to_owned(),
            os: "Windows 11 Pro 25H2 10.0.26200 x64".to_owned(),
            is_windows_pe: false,
            is_admin: false,
            web_search_enabled: true,
            kit_root: r"D:\CST-Pilot".to_owned(),
            pwsh_runtime: Some("内置 PowerShell 7.6 LTS · 7.6.11-cst.1".to_owned()),
        }
    }

    fn custom_entry(
        id: &str,
        parent_id: Option<&str>,
        snapshot: &RuntimeEnvSnapshot,
    ) -> SessionEntry {
        SessionEntry::CustomMessage(CustomMessageEntry {
            id: id.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            timestamp: "2026-12-07T00:00:00Z".to_owned(),
            custom_type: ENV_SNAPSHOT_CUSTOM_TYPE.to_owned(),
            content: CustomMessageContent::Text(format_snapshot_message(None, snapshot)),
            details: Some(serde_json::to_value(snapshot).expect("serialize snapshot")),
            display: false,
        })
    }

    #[test]
    fn first_turn_injects_hidden_snapshot_without_touching_system_prompt() {
        let current = sample_snapshot();
        let result = build_env_change_result(&[], &current).expect("should inject on first turn");
        assert!(result.system_prompt.is_none());
        let draft = result.message.expect("custom message draft");
        assert_eq!(draft.custom_type, ENV_SNAPSHOT_CUSTOM_TYPE);
        assert!(!draft.display);
        let text = match draft.content {
            CustomMessageContent::Text(t) => t,
            other => panic!("expected text content, got {other:?}"),
        };
        assert_eq!(
            text,
            format!(
                "[运行环境快照]\n\
             - 当前模型：google-vertex/gemini-2.5-pro\n\
             - 系统：Windows 11 Pro 25H2 10.0.26200 x64\n\
             - 环境：{mode}\n\
             - 权限：普通用户权限\n\
             - 联网检索：已开启\n\
             - 工具箱目录：D:\\CST-Pilot\n\
             - 内置 PowerShell：内置 PowerShell 7.6 LTS · 7.6.11-cst.1",
                mode = env_mode_label(false)
            )
        );
        assert_eq!(
            serde_json::from_value::<RuntimeEnvSnapshot>(draft.details.expect("details")).unwrap(),
            current
        );
    }

    #[test]
    fn unchanged_environment_injects_nothing() {
        let current = sample_snapshot();
        let branch = vec![custom_entry("e1", None, &current)];
        assert!(build_env_change_result(&branch, &current).is_none());
    }

    #[test]
    fn changed_environment_injects_diff_and_updated_snapshot() {
        let prev = sample_snapshot();
        let mut next = prev.clone();
        next.model = "anthropic/claude-sonnet-4".to_owned();
        next.is_admin = true;
        next.web_search_enabled = false;
        next.is_windows_pe = true;
        next.kit_root = r"X:\CST-Pilot".to_owned();

        let branch = vec![custom_entry("e1", None, &prev)];
        let result = build_env_change_result(&branch, &next).expect("should inject on change");
        assert!(result.system_prompt.is_none());
        let draft = result.message.expect("draft");
        assert!(!draft.display);
        let text = match draft.content {
            CustomMessageContent::Text(t) => t,
            other => panic!("expected text content, got {other:?}"),
        };
        assert!(text.starts_with("[运行环境已变更]"));
        assert!(
            text.contains("当前模型：google-vertex/gemini-2.5-pro -> anthropic/claude-sonnet-4")
        );
        assert!(text.contains(&format!("环境：{} -> WinPE", env_mode_label(false))));
        assert!(text.contains("权限：普通用户权限 -> 管理员权限"));
        assert!(text.contains("联网检索：已开启 -> 已关闭"));
        assert!(text.contains(r"工具箱目录：D:\CST-Pilot -> X:\CST-Pilot"));
        assert!(text.contains("\n- 环境：WinPE\n"));
        assert!(text.contains("\n- 联网检索：已关闭\n"));
        assert!(!text.contains('（') && !text.contains('('));
    }

    #[test]
    fn compaction_dropping_prior_snapshot_triggers_fresh_injection() {
        let current = sample_snapshot();
        let kept_user = SessionEntry::Message(pi_session::SessionMessageEntry {
            id: "e2".to_owned(),
            parent_id: Some("e1".to_owned()),
            timestamp: "2026-12-07T00:01:00Z".to_owned(),
            message: pi_agent::AgentMessage::User(pi_ai::UserMessage {
                content: pi_ai::UserContent::Text("继续排查".to_owned()),
                timestamp: 1,
            }),
        });
        let compaction = SessionEntry::Compaction(CompactionEntry {
            id: "e3".to_owned(),
            parent_id: Some("e2".to_owned()),
            timestamp: "2026-12-07T00:02:00Z".to_owned(),
            summary: "前序排查总结".to_owned(),
            first_kept_entry_id: "e2".to_owned(),
            first_kept_entry_index: None,
            tokens_before: 10000,
            tokens_after: None,
            duration_ms: None,
            trigger: None,
            details: None,
            usage: None,
            from_hook: None,
            system_message: None,
        });
        let branch = vec![custom_entry("e1", None, &current), kept_user, compaction];

        // e1 is before first_kept_entry_id ("e2"), so active context no longer has the snapshot.
        let result = build_env_change_result(&branch, &current)
            .expect("should re-inject after compaction drops old snapshot");
        let text = match result.message.expect("draft").content {
            CustomMessageContent::Text(t) => t,
            other => panic!("expected text content, got {other:?}"),
        };
        assert!(text.starts_with("[运行环境快照]"));
    }

    #[test]
    fn compaction_keeping_prior_snapshot_does_not_reinject() {
        let current = sample_snapshot();
        let compaction = SessionEntry::Compaction(CompactionEntry {
            id: "e2".to_owned(),
            parent_id: Some("e1".to_owned()),
            timestamp: "2026-12-07T00:02:00Z".to_owned(),
            summary: "总结".to_owned(),
            first_kept_entry_id: "e1".to_owned(),
            first_kept_entry_index: None,
            tokens_before: 10000,
            tokens_after: None,
            duration_ms: None,
            trigger: None,
            details: None,
            usage: None,
            from_hook: None,
            system_message: None,
        });
        let branch = vec![custom_entry("e1", None, &current), compaction];
        assert!(build_env_change_result(&branch, &current).is_none());
    }

    #[test]
    fn format_os_summary_handles_full_and_partial_fields() {
        let full = cst_os::PublicOsEnvironment {
            os_platform: "win32".to_owned(),
            os_name: Some("Windows 11 Pro".to_owned()),
            os_version: "10.0.26200".to_owned(),
            os_display_version: Some("25H2".to_owned()),
            os_arch: Some("x64".to_owned()),
            is_windows_pe: Some(false),
            is_admin: Some(true),
        };
        assert_eq!(
            format_os_summary(&full),
            "Windows 11 Pro 25H2 10.0.26200 x64"
        );

        let minimal = cst_os::PublicOsEnvironment {
            os_platform: "linux".to_owned(),
            os_name: None,
            os_version: String::new(),
            os_display_version: None,
            os_arch: Some("x86_64".to_owned()),
            is_windows_pe: Some(false),
            is_admin: Some(false),
        };
        assert_eq!(format_os_summary(&minimal), "linux x86_64");
    }

    #[test]
    fn probe_reads_web_search_enabled_from_config_file() {
        let root = std::env::temp_dir().join(format!("cst-env-ws-{}", uuid::Uuid::new_v4()));
        let cfg_dir = root.join("config");
        std::fs::create_dir_all(&cfg_dir).unwrap();

        let snap_default = probe_runtime_env_snapshot(&root, &cfg_dir, None);
        assert_eq!(snap_default.model, "未指定");
        assert_eq!(
            snap_default.web_search_enabled,
            !cst_os::is_offline_env_enabled()
        );

        std::fs::write(
            cfg_dir.join("web-search.json"),
            r#"{"version":2,"enabled":false}"#,
        )
        .unwrap();
        let snap_disabled = probe_runtime_env_snapshot(&root, &cfg_dir, None);
        assert!(!snap_disabled.web_search_enabled);

        let _ = std::fs::remove_dir_all(&root);
    }
}
