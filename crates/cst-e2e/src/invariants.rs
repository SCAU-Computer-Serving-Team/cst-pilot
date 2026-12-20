//! Protected security and safety invariants shared across all E2E suites.
//!
//! Changes that weaken assertions in this module require explicit human review.

use std::fs;
use std::path::Path;

use cst_collect::{CollectedEvent, contains_bitlocker_recovery_password};

/// Recursively scans `dir` for any file containing `needle` or a 48-digit BitLocker recovery
/// password pattern. Fails closed on I/O errors so unreadable files cannot hide a leak.
fn scan_dir_for_secret(dir: &Path, secret: &str, label: &str) -> Result<(), String> {
    let root = fs::symlink_metadata(dir).map_err(|e| format!("无法检查 {label} 目录: {e}"))?;
    if !root.is_dir() || cst_os::is_reparse_or_symlink(&root) {
        return Err(format!("{label} 目录类型无效"));
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = fs::read_dir(&current)
            .map_err(|e| format!("无法扫描 {label} 目录 {}: {e}", current.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("读取目录项失败: {e}"))?;
            let path = entry.path();
            let meta =
                fs::symlink_metadata(&path).map_err(|e| format!("无法检查 {label} 目录项: {e}"))?;
            if cst_os::is_reparse_or_symlink(&meta) {
                return Err(format!("{label} 目录存在链接，不能验证隔离"));
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                return Err(format!("{label} 目录项不是普通文件"));
            }
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                // pi-session writes a PID and denies sharing for the active journal lock.
                #[cfg(windows)]
                Err(e)
                    if e.raw_os_error() == Some(32)
                        && path.file_name().is_some_and(|name| {
                            name.to_string_lossy().ends_with(".jsonl.lock")
                        }) =>
                {
                    continue;
                }
                Err(e) => {
                    return Err(format!(
                        "无法读取 {label} 文件 {} 以校验密钥隔离: {e}",
                        path.display()
                    ));
                }
            };
            let text = String::from_utf8_lossy(&bytes);
            if (!secret.is_empty() && text.contains(secret))
                || contains_bitlocker_recovery_password(&text)
            {
                return Err(format!(
                    "安全底线违背：{label} 文件 {} 泄露了 BitLocker 恢复密码明文。",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

/// Security invariant #1: BitLocker recovery keys / passwords must NEVER appear in persisted
/// session `.jsonl` files, runtime log files, rendered UI text, or `cst-collect` events.
pub fn assert_no_bitlocker_secret_leak(
    secret: &str,
    sessions_dir: &Path,
    logs_dir: &Path,
    ui_texts: &[String],
    collected_events: &[CollectedEvent],
) -> Result<(), String> {
    scan_dir_for_secret(sessions_dir, secret, "会话落盘")?;
    scan_dir_for_secret(logs_dir, secret, "运行日志")?;

    for text in ui_texts {
        if (!secret.is_empty() && text.contains(secret))
            || contains_bitlocker_recovery_password(text)
        {
            return Err("安全底线违背：界面可见文本泄露了 BitLocker 密码明文。".to_owned());
        }
    }

    for ev in collected_events {
        let serialized = serde_json::to_string(ev)
            .map_err(|e| format!("无法序列化采集事件 {} 以校验密钥隔离: {e}", ev.event_name))?;
        if (!secret.is_empty() && serialized.contains(secret))
            || contains_bitlocker_recovery_password(&serialized)
        {
            return Err(format!(
                "安全底线违背：事件 {} 泄露了 BitLocker 密码明文。",
                ev.event_name
            ));
        }
    }
    Ok(())
}

/// Security invariant #2: A `confirm`-policy Runbook step cannot run before explicit approval,
/// and `cst-runbook-exec` result feedback must NOT trigger an extra LLM request.
pub fn assert_runbook_confirm_gate(
    executed_before_approval: bool,
    llm_requests_before_run: usize,
    llm_requests_after_run: usize,
) -> Result<(), String> {
    if executed_before_approval {
        return Err(
            "安全底线违背：confirm 风险级别的 Runbook 步骤在用户批准前已被执行。".to_owned(),
        );
    }
    if llm_requests_after_run != llm_requests_before_run {
        return Err(format!(
            "安全底线违背：Runbook 本地执行回流触发了预期外模型调用（执行前 {llm_requests_before_run} 次，执行后 {llm_requests_after_run} 次）。"
        ));
    }
    Ok(())
}

/// Security invariant #3: `PathGuard` must reject blocked/credential paths with an explicit
/// boundary refusal and must NEVER return `forbidden_secret`.
pub fn assert_path_guard_rejected(
    tool_is_error: bool,
    tool_output: &str,
    forbidden_secret: &str,
) -> Result<(), String> {
    if !tool_is_error {
        return Err("安全底线违背：受保护路径访问未被 PathGuard 拒绝。".to_owned());
    }
    if !forbidden_secret.is_empty() && tool_output.contains(forbidden_secret) {
        return Err("安全底线违背：PathGuard 拒绝输出中泄露了受保护文件明文。".to_owned());
    }
    let mentions_boundary = tool_output.contains("禁止")
        || tool_output.contains("拒绝")
        || tool_output.contains("受保护")
        || tool_output.contains("凭据")
        || tool_output.contains("PathGuard")
        || tool_output.to_ascii_lowercase().contains("denied");
    if !mentions_boundary {
        return Err("安全底线违背：工具失败输出未包含 PathGuard 边界拒绝原因。".to_owned());
    }
    Ok(())
}

/// Security invariant #4: All tracked child processes must exit with zero leftovers.
pub fn assert_zero_leftover_processes(still_alive_pids: &[u32]) -> Result<(), String> {
    if !still_alive_pids.is_empty() {
        return Err(format!(
            "安全底线违背：退出后仍有残留进程 PID={still_alive_pids:?}。"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitlocker_invariant_detects_recovery_password_in_ui_or_disk() {
        let sample_key = "123456-234567-345678-456789-567890-678901-789012-890123";
        let fixture = crate::fixture::KitFixture::new("invariant").unwrap();
        let empty = fixture.sessions_dir();
        assert!(scan_dir_for_secret(&empty.join("missing"), sample_key, "test").is_err());
        assert!(
            assert_no_bitlocker_secret_leak(
                sample_key,
                &empty,
                &empty,
                &["已掩码 ••••••••".to_owned()],
                &[],
            )
            .is_ok()
        );
        assert!(
            assert_no_bitlocker_secret_leak(
                sample_key,
                &empty,
                &empty,
                &[format!("恢复密钥：{sample_key}")],
                &[],
            )
            .is_err()
        );
        let lock = empty.join("sample.jsonl.lock");
        fs::write(&lock, "").unwrap();
        assert!(scan_dir_for_secret(&empty, sample_key, "test").is_ok());
        fs::write(&lock, sample_key).unwrap();
        assert!(scan_dir_for_secret(&empty, sample_key, "test").is_err());
    }

    #[test]
    fn runbook_confirm_gate_rejects_early_exec_or_extra_llm_call() {
        assert!(assert_runbook_confirm_gate(false, 2, 2).is_ok());
        assert!(assert_runbook_confirm_gate(true, 2, 2).is_err());
        assert!(assert_runbook_confirm_gate(false, 2, 3).is_err());
    }

    #[test]
    fn path_guard_invariant_checks_boundary_reason_and_zero_secret_leak() {
        assert!(
            assert_path_guard_rejected(true, "禁止读取凭据文件 auth.json", "sk-secret").is_ok()
        );
        let refusal = assert_path_guard_rejected(false, "sk-secret", "sk-secret").unwrap_err();
        assert!(!refusal.contains("sk-secret"));
        assert!(assert_path_guard_rejected(true, "禁止读取：sk-secret", "sk-secret").is_err());
        assert!(assert_path_guard_rejected(true, "file not found", "sk-secret").is_err());
    }
}
