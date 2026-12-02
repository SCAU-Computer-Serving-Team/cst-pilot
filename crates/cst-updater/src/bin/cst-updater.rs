#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cst_collect::{
    CollectedPayload, ErrorDetail, EventDomain, LifecycleAttributes, ProcessAttributes,
    ProcessRole, SeverityLevel, emit_collected,
};
use cst_log::{LogOptions, LoggerHandle};
use cst_updater::{applier::Applier, handoff, manifest::ReleaseKey};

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

fn run(args: &[std::ffi::OsString]) -> Result<(), String> {
    let usage = "用法：cst-updater --root <工具包目录> --request <交接标识>，--root <工具包目录> --recover，或 --key-fingerprint";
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
    if args.len() < 3 || args[0] != "--root" {
        return Err(usage.into());
    }
    let root = PathBuf::from(&args[1]);
    // Never accept a public key or arbitrary executable through command-line input.
    let key = ReleaseKey::compiled()?;

    let logger_pair = cst_os::KitLayout::new(&root).ok().map(|layout| {
        let opts = LogOptions::new(ProcessRole::Updater, layout.clone());
        let (hub, logger) = LoggerHandle::init(opts);
        let pub_env = cst_os::probe_public_os_environment();
        let cur_ver = cst_updater::layout::read_version(&root).ok();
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

    let started = Instant::now();
    let (step_name, outcome): (&str, Result<(), String>) = if args.len() == 3
        && args[2] == "--recover"
    {
        (
            "recover",
            Applier::new(&root, key)
                .and_then(|applier| applier.recover())
                .map(|_| ()),
        )
    } else if args.len() == 4 && args[2] == "--request" {
        let id = args[3]
            .to_str()
            .ok_or_else(|| "升级交接标识无效。".to_owned());
        (
            "apply_request",
            id.and_then(|req_id| handoff::run_request(&root, req_id, key))
                .map(|_| ()),
        )
    } else {
        ("invalid_args", Err(usage.into()))
    };

    if let Some((hub, logger)) = logger_pair {
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match &outcome {
            Ok(()) => {
                if step_name == "apply_request" {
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
                }
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Info,
                    "update.transaction_step",
                    format!("更新器事务完成：{step_name}") => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some(step_name.to_owned()),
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
            Err(err_msg) => {
                emit_collected!(
                    &hub,
                    EventDomain::Lifecycle,
                    SeverityLevel::Fatal,
                    "update.transaction_step",
                    format!("更新器事务失败或已触发回滚：{step_name}") => |d| d
                        .with_duration_ms(Some(elapsed_ms))
                        .with_attributes(CollectedPayload::lifecycle(LifecycleAttributes {
                            update_phase: Some(step_name.to_owned()),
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

    outcome
}
