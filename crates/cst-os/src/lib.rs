//! Cross-process OS primitives shared by `cst-kit`, `cst-updater`, `cst-server`, and `cst-client`.

pub mod bitlocker_password;
pub mod discovery;
pub mod fs_safe;
pub mod image_limits;
pub mod json;
pub mod layout;
pub mod locks;
pub mod overlay_control;
pub mod process;

/// Pure helper evaluating `CST_DISABLE_RUNBOOK_EXEC` for deterministic unit tests.
pub fn is_runbook_exec_disabled_value(raw: Option<&str>) -> bool {
    raw.is_some_and(is_truthy_env_value)
}

/// Returns `true` when interactive Runbook execution is explicitly disabled via
/// `CST_DISABLE_RUNBOOK_EXEC`.
pub fn runbook_exec_opt_out() -> bool {
    let val = std::env::var("CST_DISABLE_RUNBOOK_EXEC").ok();
    is_runbook_exec_disabled_value(val.as_deref())
}

/// Resolve opt-outs before the portable launcher sanitizes the environment or elevates.
pub fn global_hotkey_opt_out() -> bool {
    [
        "CST_DISABLE_GLOBAL_HOTKEY",
        "CST_DISABLE_GLOBAL_HOTKEYS",
        "CST_DESKTOP_UX_PROBE",
        "CST_E2E_ISOLATED",
    ]
    .into_iter()
    .any(|k| std::env::var(k).is_ok_and(|s| is_truthy_env_value(&s)))
}
pub mod update_types;

pub use discovery::{
    ServerDiscoveryRecord, cleanup_discovery_file, discovery_file_path, read_discovery_file,
    write_discovery_file_with_timestamp,
};
pub use fs_safe::{
    DirectoryLease, FileIdentity, Storage, StorageError, StorageErrorKind, atomic_write_bytes_sync,
    atomic_write_json_sync, commit_open_temp_file_no_overwrite, is_reparse_or_symlink,
    is_same_existing_file, is_storage_full_io, is_transient_replace_error, link_count,
    open_exclusive_temp_file_in_pinned_dir, open_read_in_pinned_dir, pin_child_directory_handle,
    pin_directory_handle, try_open_read_in_pinned_dir, try_pin_child_directory_handle,
};
pub use image_limits::{
    ComposerImageLimitViolation, MAX_IMAGE_DIMENSION_PX, MAX_SINGLE_DECODED_BYTES,
    MAX_SUBMISSION_IMAGE_BYTES, check_composer_image_limits,
};
pub use json::{parse_local_json, parse_strict_json, strip_json_comments};
pub use layout::{
    KitLayout, LEGACY_SYSTEM_PROMPT_REL_PATH, REQUIRED_SKILL_NAMES, SYSTEM_PROMPT_REL_PATH,
    normalize_canonical_path_for_hash, resolve_kit_root, strip_windows_verbatim_prefix,
};
pub use locks::{RunbookDirectoryLock, ServerInstanceLock, SessionOwnerLock, UpdateLock};
pub use process::{
    DeElevationOutcome, ElevationOutcome, ProcessIdentity, ProcessTokenInfo, PublicOsEnvironment,
    UnelevatedChildOutcome, UnelevatedChildProcess, UnelevatedSpawnStrategy,
    attach_parent_console_if_stdio_missing, can_elevate_same_user, current_process_token_info,
    ensure_process_elevated, is_elevated, is_process_alive, launch_detached,
    probe_public_os_environment, query_machine_app_path, query_process_image_path,
    query_process_token_info, relaunch_gui_unelevated_via_shell, spawn_unelevated_child,
    system_directory, system_prefers_dark_theme, windows_directory,
};
pub use update_types::{HandoffRequest, LaunchReceipt, RestartUi, RollbackReason, UpdateReport};

/// Returns `true` when an environment variable string represents an enabled boolean flag.
pub fn is_truthy_env_value(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Pure helper evaluating `(CST_OFFLINE, PI_OFFLINE)` string values for deterministic unit tests.
pub fn is_offline_env_values(cst_offline: Option<&str>, pi_offline: Option<&str>) -> bool {
    cst_offline.is_some_and(is_truthy_env_value) || pi_offline.is_some_and(is_truthy_env_value)
}

/// Returns `true` when caller requested offline execution via `CST_OFFLINE` or `PI_OFFLINE`.
pub fn is_offline_env_enabled() -> bool {
    let cst = std::env::var("CST_OFFLINE").ok();
    let pi = std::env::var("PI_OFFLINE").ok();
    is_offline_env_values(cst.as_deref(), pi.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_env_helper_parses_truthy_and_falsy_values() {
        assert!(!is_offline_env_values(None, None));
        assert!(!is_offline_env_values(Some(""), Some("0")));
        assert!(!is_offline_env_values(Some("false"), Some("off")));
        assert!(is_offline_env_values(Some("1"), None));
        assert!(is_offline_env_values(None, Some("1")));
        assert!(is_offline_env_values(Some(" TRUE "), None));
        assert!(is_offline_env_values(None, Some("yes")));
    }

    #[test]
    fn runbook_exec_opt_out_helper_parses_truthy_and_falsy_values() {
        assert!(!is_runbook_exec_disabled_value(None));
        assert!(!is_runbook_exec_disabled_value(Some("")));
        assert!(!is_runbook_exec_disabled_value(Some("0")));
        assert!(!is_runbook_exec_disabled_value(Some("false")));
        assert!(!is_runbook_exec_disabled_value(Some("off")));
        assert!(is_runbook_exec_disabled_value(Some("1")));
        assert!(is_runbook_exec_disabled_value(Some(" true ")));
        assert!(is_runbook_exec_disabled_value(Some("YES")));
        assert!(is_runbook_exec_disabled_value(Some("on")));
    }
}
