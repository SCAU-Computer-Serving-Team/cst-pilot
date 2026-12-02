#![cfg_attr(windows, windows_subsystem = "windows")]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cst_collect::{
    CollectedPayload, ErrorDetail, EventDomain, LifecycleAttributes, ProcessAttributes,
    ProcessRole, SeverityLevel, emit_collected,
};
use cst_log::{LogOptions, LoggerHandle};
use cst_updater::{
    applier::{Applier, ApplyOutcome, Recovery},
    handoff,
    manifest::ReleaseKey,
};

enum UpdaterMode {
    Recover,
    Request(String),
}

struct ParsedUpdaterArgs {
    root: PathBuf,
    mode: UpdaterMode,
    data_dir: Option<PathBuf>,
    log_filter: Option<String>,
}

fn parse_updater_args(args: &[OsString], usage: &str) -> Result<ParsedUpdaterArgs, String> {
    if args.len() < 3 || args[0] != "--root" {
        return Err(usage.to_owned());
    }
    let root = PathBuf::from(&args[1]);
    let mut idx = 2usize;
    let mode = if args[idx] == "--recover" {
        idx += 1;
        UpdaterMode::Recover
    } else if args[idx] == "--request" {
        if idx + 1 >= args.len() {
            return Err(usage.to_owned());
        }
        let id = args[idx + 1]
            .to_str()
            .ok_or_else(|| "升级交接标识无效。".to_owned())?
            .to_owned();
        idx += 2;
        UpdaterMode::Request(id)
    } else {
        return Err(usage.to_owned());
    };

    let mut data_dir: Option<PathBuf> = None;
    let mut log_filter: Option<String> = None;
    while idx < args.len() {
        if args[idx] == "--data-dir" {
            if idx + 1 >= args.len() {
                return Err(usage.to_owned());
            }
            data_dir = Some(PathBuf::from(&args[idx + 1]));
            idx += 2;
        } else if args[idx] == "--log-filter" {
            if idx + 1 >= args.len() {
                return Err(usage.to_owned());
            }
            log_filter = args[idx + 1].to_str().map(str::to_owned);
            idx += 2;
        } else {
            return Err(usage.to_owned());
        }
    }

    Ok(ParsedUpdaterArgs {
        root,
        mode,
        data_dir,
        log_filter,
    })
}

fn load_handoff_log_hints(root: &Path, req_id: &str) -> (Option<PathBuf>, Option<String>) {
    if !uuid::Uuid::parse_str(req_id).is_ok_and(|id| id.to_string() == req_id) {
        return (None, None);
    }
    let Ok(storage) = cst_os::Storage::new(root) else {
        return (None, None);
    };
    let req_path = storage
        .root
        .join(format!(".state/update/requests/{req_id}.json"));
    let Ok(Some(bytes)) = storage.read_limited(&req_path, 64 * 1024) else {
        return (None, None);
    };
    let Ok(val) = cst_updater::json::parse(&bytes) else {
        return (None, None);
    };
    let Ok(req) = serde_json::from_value::<cst_os::HandoffRequest>(val) else {
        return (None, None);
    };
    if req.v != 1 || req.id != req_id {
        return (None, None);
    }
    (req.data_dir, req.log_filter)
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "--key-fingerprint") {
        cst_os::attach_parent_console_if_stdio_missing();
    }
    if let Err(error) = run(&args) {
        cst_os::attach_parent_console_if_stdio_missing();
        let _ = writeln!(std::io::stderr(), "{error}");
        let _ = std::io::stderr().flush();
        std::process::exit(1);
    }
    let _ = std::io::stdout().flush();
}

fn run(args: &[OsString]) -> Result<(), String> {
    let usage = "用法：cst-updater --root <工具包目录> --request <交接标识> [--data-dir <目录>] [--log-filter <规则>]，--root <工具包目录> --recover [--data-dir <目录>] [--log-filter <规则>]，或 --key-fingerprint";
    // Pre-init read-only fast paths: zero directory creation, zero log file writes.
    if args.len() == 1 && args[0] == "--help" {
        let _ = writeln!(std::io::stdout(), "{usage}");
        let _ = std::io::stdout().flush();
        return Ok(());
    }
    if args.len() == 1 && args[0] == "--key-fingerprint" {
        let _ = cst_updater::manifest::compiled_manifest_url()?;
        let key = ReleaseKey::compiled()?;
        let _ = writeln!(std::io::stdout(), "{}", key.fingerprint());
        let _ = std::io::stdout().flush();
        return Ok(());
    }

    let parsed = parse_updater_args(args, usage)?;
    // Never accept a public key or arbitrary executable through command-line input.
    let key = ReleaseKey::compiled()?;

    let (hint_data_dir, hint_filter) = match &parsed.mode {
        UpdaterMode::Request(req_id) => load_handoff_log_hints(&parsed.root, req_id),
        UpdaterMode::Recover => (None, None),
    };
    let effective_data_dir = parsed.data_dir.clone().or(hint_data_dir);
    let effective_filter = parsed.log_filter.clone().or(hint_filter);

    let resolved_layout = match effective_data_dir {
        Some(custom_data) => cst_os::KitLayout::with_data_dir(&parsed.root, custom_data).ok(),
        None => cst_os::KitLayout::new(&parsed.root).ok(),
    };

    let logger_pair = resolved_layout.map(|layout| {
        let mut opts = LogOptions::new(ProcessRole::Updater, layout.clone());
        opts.filter_override = effective_filter;
        opts.install_diagnostic_bridge = true;
        let (hub, logger) = LoggerHandle::init(opts);
        let pub_env = cst_os::probe_public_os_environment();
        let cur_ver = cst_updater::layout::read_version(&parsed.root).ok();
        emit_collected!(
            &hub,
            EventDomain::Process,
            SeverityLevel::Info,
            "process.start",
            "独立更新器进程启动" => |d| d.with_attributes(CollectedPayload::process(
                ProcessAttributes {
                    kit_version: cur_ver,
                    is_admin: pub_env.is_admin,
                    root_dir: Some(layout.display_root().to_string_lossy().into_owned()),
                    data_dir: Some(layout.display_data_dir().to_string_lossy().into_owned()),
                    ..Default::default()
                },
            ))
        );
        emit_collected!(
            &hub,
            EventDomain::Process,
            SeverityLevel::Info,
            "process.environment_ready",
            "更新器公开宿主环境已采集" => |d| d.with_attributes(CollectedPayload::process(
                ProcessAttributes {
                    is_admin: pub_env.is_admin,
                    os_platform: Some(pub_env.os_platform),
                    os_name: pub_env.os_name,
                    os_version: (!pub_env.os_version.is_empty()).then_some(pub_env.os_version),
                    os_display_version: pub_env.os_display_version,
                    os_arch: pub_env.os_arch,
                    is_windows_pe: pub_env.is_windows_pe,
                    ..Default::default()
                },
            ))
        );
        (hub, logger)
    });

    enum StepSuccess {
        Recovered(Recovery),
        Applied(ApplyOutcome),
    }

    let started = Instant::now();
    if let Some((ref hub, _)) = logger_pair {
        let begin_phase = match &parsed.mode {
            UpdaterMode::Recover => "recover_started",
            UpdaterMode::Request(_) => "handoff_started",
        };
        emit_collected!(
            hub,
            EventDomain::Lifecycle,
            SeverityLevel::Info,
            "update.transaction_step",
            format!("更新器开始执行阶段：{begin_phase}") => |d| d.with_attributes(
                CollectedPayload::lifecycle(LifecycleAttributes {
                    update_phase: Some(begin_phase.to_owned()),
                    ..Default::default()
                })
            )
        );
    }

    let result: Result<StepSuccess, String> = match &parsed.mode {
        UpdaterMode::Recover => Applier::new(&parsed.root, key)
            .and_then(|applier| applier.recover())
            .map(StepSuccess::Recovered),
        UpdaterMode::Request(req_id) => handoff::run_request_with_overrides(
            &parsed.root,
            req_id,
            key,
            parsed.data_dir,
            parsed.log_filter,
        )
        .map(StepSuccess::Applied),
    };

    if let Some((hub, logger)) = logger_pair {
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match &result {
            Ok(StepSuccess::Applied(ApplyOutcome::Updated { restarted })) => {
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Info,
                    "update.probe_completed",
                    "升级切换后二进制健康检查探测通过" => |d| d.with_attributes(
                        CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some("health_check".to_owned()),
                            probe_exit_code: Some(0),
                            ..Default::default()
                        })
                    )
                );
                let phase = if *restarted {
                    "apply_updated_restarted"
                } else {
                    "apply_updated_restart_failed"
                };
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Info,
                    "update.transaction_step",
                    format!("更新器已完成版本切换：{phase}") => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some(phase.to_owned()),
                            ..Default::default()
                        }))
                );
                emit_collected!(
                    &hub,
                    EventDomain::Process,
                    SeverityLevel::Info,
                    "process.stop",
                    "独立更新器正常退出" => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::process(ProcessAttributes {
                            exit_reason: Some("completed".to_owned()),
                            stop_origin: Some("updater".to_owned()),
                            ..Default::default()
                        }))
                );
            }
            Ok(StepSuccess::Applied(ApplyOutcome::RolledBack)) => {
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Error,
                    "update.probe_completed",
                    "升级切换或健康检查未通过，已回滚原版本" => |d| d
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some("health_check_or_install_rollback".to_owned()),
                            probe_exit_code: Some(1),
                            ..Default::default()
                        }))
                        .with_error(ErrorDetail::new(
                            "update_rolled_back",
                            "新版程序安装或健康检查未通过，已自动恢复上一版本",
                        ))
                );
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Warn,
                    "update.transaction_step",
                    "更新器事务已回滚至上一版本" => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some("apply_rolled_back".to_owned()),
                            ..Default::default()
                        }))
                );
                emit_collected!(
                    &hub,
                    EventDomain::Process,
                    SeverityLevel::Info,
                    "process.stop",
                    "独立更新器回滚后退出" => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::process(ProcessAttributes {
                            exit_reason: Some("rolled_back".to_owned()),
                            stop_origin: Some("updater".to_owned()),
                            ..Default::default()
                        }))
                );
            }
            Ok(StepSuccess::Recovered(recovery)) => {
                let phase = match recovery {
                    Recovery::CompletedCleanup => "recover_completed_cleanup",
                    Recovery::RolledBack => "recover_rolled_back",
                    Recovery::None => "recover_noop",
                };
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Info,
                    "update.transaction_step",
                    format!("更新器恢复检查完成：{phase}") => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some(phase.to_owned()),
                            ..Default::default()
                        }))
                );
                emit_collected!(
                    &hub,
                    EventDomain::Process,
                    SeverityLevel::Info,
                    "process.stop",
                    "独立更新器恢复模式退出" => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::process(ProcessAttributes {
                            exit_reason: Some("completed".to_owned()),
                            stop_origin: Some("updater".to_owned()),
                            ..Default::default()
                        }))
                );
            }
            Err(err_msg) => {
                let fail_phase = match &parsed.mode {
                    UpdaterMode::Recover => "recover_failed",
                    UpdaterMode::Request(_) => "apply_failed",
                };
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Fatal,
                    "update.transaction_step",
                    format!("更新器事务失败：{fail_phase}") => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some(fail_phase.to_owned()),
                            ..Default::default()
                        }))
                        .with_error(ErrorDetail::new("updater_transaction_error", err_msg.clone()))
                );
                emit_collected!(
                    &hub,
                    EventDomain::Process,
                    SeverityLevel::Info,
                    "process.stop",
                    "独立更新器异常退出" => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::process(ProcessAttributes {
                            exit_reason: Some("error".to_owned()),
                            stop_origin: Some("updater".to_owned()),
                            ..Default::default()
                        }))
                );
            }
        }
        let _ = logger.flush_and_close(Duration::from_millis(500));
    }

    result.map(|_| ())
}
