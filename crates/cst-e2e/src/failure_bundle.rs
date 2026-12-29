//! Machine-readable E2E failure bundle writer designed for fast Agentic Engineering diagnosis.
//!
//! Writes a compact `summary.json` (targeting 3-5 KB) to
//! `E:\tmp\<YYYY-MM-DD>\e2e-failures\<case>\summary.json` (or `CST_E2E_FAILURE_DIR` / OS temp)
//! containing step history, assertion diff, last 20 redacted `cst-collect` events, last 15 SSE
//! frames, pruned UI snapshot, console errors, and optional screenshot path.

use std::fs;
use std::path::PathBuf;

use chrono::Local;
use cst_collect::{CollectedEvent, redact_hard_credentials};
use serde::{Deserialize, Serialize};

use crate::driver::UiSnapshot;

const MAX_RECENT_LOGS: usize = 20;
const MAX_RECENT_SSE_FRAMES: usize = 15;
const MAX_STRING_LEN: usize = 280;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactLogEntry {
    pub timestamp: String,
    pub level: String,
    pub event_name: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureBundle {
    pub case_name: String,
    pub surface: String,
    pub timestamp: String,
    pub failed_step: String,
    pub assertion_message: String,
    pub step_trail: Vec<String>,
    pub ui_snapshot: UiSnapshot,
    pub recent_logs: Vec<CompactLogEntry>,
    pub recent_sse_frames: Vec<String>,
    pub screenshot_path: Option<String>,
}

fn truncate_redacted(raw: &str, max_chars: usize) -> String {
    let redacted = redact_hard_credentials(raw);
    let mut out = String::new();
    for (idx, ch) in redacted.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

fn sanitize_case_dir(case_name: &str) -> String {
    let clean: String = case_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if clean.is_empty() {
        "unknown-case".to_owned()
    } else {
        clean
    }
}

pub fn failure_bundle_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("CST_E2E_FAILURE_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    let preferred = PathBuf::from(r"E:\tmp");
    if preferred.is_dir() {
        return preferred.join(today).join("e2e-failures");
    }
    std::env::temp_dir().join("cst-e2e-failures").join(today)
}

pub(crate) fn case_failure_dir(case_name: &str) -> PathBuf {
    failure_bundle_root().join(sanitize_case_dir(case_name))
}

pub struct FailureBundleInput<'a> {
    pub case_name: &'a str,
    pub surface: &'a str,
    pub failed_step: &'a str,
    pub assertion_message: &'a str,
    pub step_trail: Vec<String>,
    pub ui_snapshot: UiSnapshot,
    pub collected_events: &'a [CollectedEvent],
    pub sse_frames: &'a [String],
    pub screenshot_path: Option<String>,
}

impl FailureBundle {
    pub fn build(input: FailureBundleInput<'_>) -> Self {
        let log_skip = input.collected_events.len().saturating_sub(MAX_RECENT_LOGS);
        let recent_logs = input
            .collected_events
            .iter()
            .skip(log_skip)
            .map(|ev| {
                let raw_msg = match &ev.error {
                    Some(err) => format!(
                        "{} [error {}: {}]",
                        ev.message,
                        err.error_code.as_deref().unwrap_or("-"),
                        err.error_message
                    ),
                    None => ev.message.clone(),
                };
                CompactLogEntry {
                    timestamp: ev.timestamp.clone(),
                    level: format!("{:?}", ev.level),
                    event_name: ev.event_name.to_string(),
                    message: truncate_redacted(&raw_msg, MAX_STRING_LEN),
                }
            })
            .collect();

        let sse_skip = input.sse_frames.len().saturating_sub(MAX_RECENT_SSE_FRAMES);
        let recent_sse_frames = input
            .sse_frames
            .iter()
            .skip(sse_skip)
            .map(|f| truncate_redacted(f.trim(), MAX_STRING_LEN))
            .collect();

        let mut pruned_ui = input.ui_snapshot;
        pruned_ui.route = truncate_redacted(&pruned_ui.route, MAX_STRING_LEN);
        pruned_ui.visible_nodes.truncate(48);
        pruned_ui.active_modals.truncate(12);
        for label in pruned_ui
            .visible_nodes
            .iter_mut()
            .chain(&mut pruned_ui.active_modals)
        {
            *label = truncate_redacted(label, 160);
        }
        pruned_ui.visible_texts = pruned_ui
            .visible_texts
            .into_iter()
            .take(24)
            .map(|t| truncate_redacted(&t, 160))
            .collect();
        pruned_ui.console_errors = pruned_ui
            .console_errors
            .into_iter()
            .take(12)
            .map(|e| truncate_redacted(&e, MAX_STRING_LEN))
            .collect();

        Self {
            case_name: input.case_name.to_owned(),
            surface: input.surface.to_owned(),
            timestamp: Local::now().to_rfc3339(),
            failed_step: truncate_redacted(input.failed_step, MAX_STRING_LEN),
            assertion_message: truncate_redacted(input.assertion_message, 512),
            step_trail: input
                .step_trail
                .into_iter()
                .rev()
                .take(20)
                .rev()
                .map(|step| truncate_redacted(&step, MAX_STRING_LEN))
                .collect(),
            ui_snapshot: pruned_ui,
            recent_logs,
            recent_sse_frames,
            screenshot_path: input.screenshot_path,
        }
    }

    pub fn write_to_disk(&self) -> Result<PathBuf, String> {
        let case_dir = case_failure_dir(&self.case_name);
        fs::create_dir_all(&case_dir)
            .map_err(|e| format!("无法创建失败现场目录 {}: {e}", case_dir.display()))?;
        let summary_path = case_dir.join("summary.json");
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("序列化 FailureBundle 失败: {e}"))?;
        fs::write(&summary_path, json)
            .map_err(|e| format!("写入失败现场 {} 失败: {e}", summary_path.display()))?;
        Ok(summary_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_bundle_redacts_secrets_and_caps_payload_size() {
        let sse: Vec<String> = (0..25)
            .map(|i| format!("data: {{\"idx\":{i},\"token\":\"Bearer sk-secret-123456\"}}"))
            .collect();
        let bundle = FailureBundle::build(FailureBundleInput {
            case_name: "unit-redact-check",
            surface: "desktop",
            failed_step: "verify_stream Bearer secret-xyz",
            assertion_message: "expected text with Authorization: Bearer secret-xyz",
            step_trail: vec!["step1".into(), "Bearer secret-xyz".into()],
            ui_snapshot: UiSnapshot {
                visible_nodes: vec!["Bearer secret-xyz".into()],
                active_modals: vec!["Bearer secret-xyz".into()],
                ..Default::default()
            },
            collected_events: &[],
            sse_frames: &sse,
            screenshot_path: None,
        });
        assert_eq!(bundle.recent_sse_frames.len(), MAX_RECENT_SSE_FRAMES);
        assert!(
            !serde_json::to_string(&bundle)
                .unwrap()
                .contains("secret-xyz")
        );
        assert!(
            bundle
                .recent_sse_frames
                .iter()
                .all(|f| !f.contains("sk-secret-123456"))
        );
    }
}
