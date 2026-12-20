//! Local structured JSONL runtime logging system (`crates/cst-log`) consuming [`cst_collect`]
//! events into per-instance `<role>-<pid>.<seq>.jsonl` slices (`8 MiB` slice cap, `8 KiB` line cap).

pub mod cleanup;
pub mod filter;
pub mod panic_hook;
pub mod projector;
pub mod subscriber;
pub mod writer;

pub use cleanup::{
    ManagedLogFile, parse_date_dir_name, parse_managed_log_filename, resolve_logs_open_target,
    run_cleanup,
};
pub use filter::LogFilter;
pub use panic_hook::install_panic_hook;
pub use projector::{LogRecord, MAX_LOG_LINE_BYTES, PanicDetail, project_jsonl_line};
pub use subscriber::{
    FlushOutcome, LogOptions, LoggerHandle, MAX_QUEUE_RECORDS, install_global_diagnostic_bridge,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use chrono::{Local, NaiveDate};
    use cst_collect::{
        CollectedPayload, ErrorDetail, EventDomain, LifecycleAttributes, ProcessAttributes,
        ProcessRole, SeverityLevel, emit_collected,
    };
    use cst_os::KitLayout;
    use serde_json::Value;

    use super::*;

    pub(super) struct TempKit(pub(super) std::path::PathBuf);
    impl TempKit {
        pub(super) fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "cst-log-test-{tag}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(dir.join("app/prompts")).unwrap();
            fs::write(dir.join("app/prompts/AGENTS.md"), "# prompt\n").unwrap();
            Self(dir)
        }

        fn layout(&self) -> KitLayout {
            KitLayout::with_data_dir(&self.0, self.0.join("data")).unwrap()
        }
    }

    impl Drop for TempKit {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn async_flush_handles_maximum_timeout() {
        let kit = TempKit::new("flush-timeout");
        let mut opts = LogOptions::new(ProcessRole::Server, kit.layout());
        opts.install_panic_observer = false;
        let (_hub, logger) = LoggerHandle::init(opts);
        assert_eq!(logger.flush_and_close(Duration::MAX), FlushOutcome::Flushed);
    }

    #[test]
    fn writes_per_instance_slices_rotates_on_size_and_allows_live_shared_reads() {
        let kit = TempKit::new("slice");
        let layout = kit.layout();
        let mut opts = LogOptions::new(ProcessRole::Server, layout.clone());
        opts.max_slice_bytes = 16 * 1024;
        opts.install_panic_observer = false;
        opts.filter_override = Some("debug".to_owned());

        let (hub, logger) = LoggerHandle::init(opts);
        for idx in 0..80 {
            emit_collected!(
                &hub,
                EventDomain::Process,
                SeverityLevel::Info,
                "process.start",
                format!("启动记录 #{idx} {}", "x".repeat(260)) => |d| d.with_attributes(
                    CollectedPayload::process(ProcessAttributes {
                        kit_version: Some("0.7.0".to_owned()),
                        is_admin: Some(true),
                        root_dir: Some(layout.display_root().to_string_lossy().into_owned()),
                        ..Default::default()
                    })
                )
            );
        }

        logger.record_web_event(
            SeverityLevel::Warn,
            "web.worker_state",
            "SharedWorker 重连完成".to_owned(),
            None,
            Some("req_web_01".to_owned()),
            LifecycleAttributes {
                worker_state: Some("reconnected".to_owned()),
                worker_shard_count: Some(2),
                ..Default::default()
            },
            None,
        );

        let today = Local::now().format("%Y-%m-%d").to_string();
        let daily_dir = layout.daily_logs_dir(&today);
        let outcome = logger.flush_and_close(Duration::from_secs(5));
        assert_eq!(outcome, FlushOutcome::Flushed);

        let pid = std::process::id();
        let slice0 = daily_dir.join(format!("server-{pid}.0.jsonl"));
        let slice1 = daily_dir.join(format!("server-{pid}.1.jsonl"));
        let web0 = daily_dir.join(format!("web-{pid}.0.jsonl"));
        assert!(slice0.is_file(), "expected {}", slice0.display());
        assert!(slice1.is_file(), "expected {}", slice1.display());
        assert!(web0.is_file(), "expected {}", web0.display());
        assert!(fs::metadata(&slice0).unwrap().len() <= 16 * 1024);

        let web_text = fs::read_to_string(&web0).unwrap();
        let web_json: Value = serde_json::from_str(web_text.trim()).unwrap();
        assert_eq!(web_json["processName"], "server");
        assert_eq!(web_json["eventOrigin"], "web");
        assert_eq!(web_json["crateName"], "web-frontend");
        assert_eq!(web_json["eventName"], "web.worker_state");
    }

    #[test]
    fn reserved_zone_override_degrades_cleanly_into_bounded_memory_ring() {
        let kit = TempKit::new("ro-fallback");
        let bad_layout = KitLayout::with_data_dir(&kit.0, kit.0.join("app/illegal_logs")).unwrap();
        let mut opts = LogOptions::new(ProcessRole::Desktop, bad_layout);
        opts.install_panic_observer = false;

        let (hub, logger) = LoggerHandle::init(opts);
        emit_collected!(
            &hub,
            EventDomain::Desktop,
            SeverityLevel::Error,
            "desktop.shader_pipeline_state",
            "D3D11 回退软光栅" => |d| d.with_error(ErrorDetail::new("gpu_fallback", "WARP adapter"))
        );

        let outcome = logger.flush_and_close(Duration::from_millis(500));
        assert_eq!(outcome, FlushOutcome::ReadOnlyFallback);
        let ring = logger.ring_snapshot();
        assert_eq!(ring.len(), 1);
        assert!(ring[0].contains("desktop.shader_pipeline_state"));
        assert!(!kit.0.join("app/illegal_logs").exists());
    }

    #[test]
    fn cleanup_enforces_retention_and_capacity_without_touching_foreign_files() {
        let kit = TempKit::new("cleanup");
        let layout = kit.layout();
        let old_dir = layout.daily_logs_dir("2026-10-01");
        let mid_dir = layout.daily_logs_dir("2026-11-28");
        let cur_dir = layout.daily_logs_dir("2026-12-02");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&mid_dir).unwrap();
        fs::create_dir_all(&cur_dir).unwrap();

        fs::write(old_dir.join("server-999991.0.jsonl"), vec![b'a'; 1024]).unwrap();
        fs::write(mid_dir.join("server-999992.0.jsonl"), vec![b'b'; 4096]).unwrap();
        fs::write(mid_dir.join("keep-user-note.txt"), b"never delete").unwrap();
        fs::write(cur_dir.join("server-999993.0.jsonl"), vec![b'c'; 2048]).unwrap();

        let today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let removed = run_cleanup(&layout, std::process::id(), today, 14, 3000).unwrap();
        assert!(removed >= 5120);
        assert!(!old_dir.exists(), "empty expired date dir must be removed");
        assert!(!mid_dir.join("server-999992.0.jsonl").exists());
        assert!(
            mid_dir.join("keep-user-note.txt").exists(),
            "non-whitelisted files must never be deleted"
        );
        assert!(cur_dir.join("server-999993.0.jsonl").exists());
    }

    #[test]
    #[cfg(windows)]
    fn cleanup_counts_open_slices_without_removing_them_or_hard_links() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;

        let kit = TempKit::new("cleanup-open");
        let layout = kit.layout();
        let date = "2026-12-02";
        let daily = layout.daily_logs_dir(date);
        fs::create_dir_all(&daily).unwrap();
        let closed = daily.join("server-1.0.jsonl");
        let active = daily.join("web-2.0.jsonl");
        let other = kit.0.join("foreign.txt");
        let linked_slice = daily.join("web-3.0.jsonl");
        fs::write(&closed, [b'a'; 2048]).unwrap();
        fs::write(&other, b"unchanged").unwrap();
        fs::hard_link(&other, &linked_slice).unwrap();
        let mut writer = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(1)
            .open(&active)
            .unwrap();
        writer.write_all(&[b'b'; 2048]).unwrap();
        assert_eq!(fs::read(&active).unwrap().len(), 2048);

        let removed = run_cleanup(
            &layout,
            std::process::id(),
            NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            14,
            3000,
        )
        .unwrap();
        assert_eq!(removed, 2048);
        assert!(!closed.exists());
        assert!(active.exists());
        assert!(linked_slice.exists());
        assert_eq!(fs::read(&other).unwrap(), b"unchanged");
    }

    #[test]
    fn synchronous_logger_stops_and_resumes_writes() {
        let kit = TempKit::new("sync-shutdown");
        let layout = kit.layout();
        let mut opts = LogOptions::new(ProcessRole::Updater, layout.clone());
        opts.install_panic_observer = false;
        opts.filter_override = Some("info".to_owned());
        let (hub, logger) = LoggerHandle::init(opts);
        let emit = || {
            emit_collected!(
                &hub,
                EventDomain::Process,
                SeverityLevel::Info,
                "process.start",
                "测试记录"
            );
        };
        let daily = layout.daily_logs_dir(&Local::now().format("%Y-%m-%d").to_string());
        emit();
        assert_eq!(
            logger.flush_and_close(Duration::from_secs(1)),
            FlushOutcome::Flushed
        );
        emit();
        assert_eq!(fs::read_dir(&daily).unwrap().count(), 1);
        logger.resume_accepting();
        emit();
        assert_eq!(
            logger.flush_and_close(Duration::from_secs(1)),
            FlushOutcome::Flushed
        );
        assert_eq!(fs::read_dir(&daily).unwrap().count(), 2);
    }

    #[test]
    fn injected_timestamp_with_chinese_at_date_boundary_does_not_drop_the_record() {
        let kit = TempKit::new("clock-boundary");
        let mut opts = LogOptions::new(ProcessRole::Updater, kit.layout());
        opts.install_panic_observer = false;
        opts.filter_override = Some("info".to_owned());
        let hub = cst_collect::CollectionHub::new(
            ProcessRole::Updater,
            std::process::id(),
            "upd_clock",
            std::sync::Arc::new(|| "日期不合法".to_owned()),
        );
        let logger = LoggerHandle::attach_to_hub(hub.clone(), opts);
        emit_collected!(
            &hub,
            EventDomain::Process,
            SeverityLevel::Info,
            "process.start",
            "测试"
        );
        assert_eq!(hub.callback_error_count(), 0);
        assert_eq!(
            logger.flush_and_close(Duration::from_secs(1)),
            FlushOutcome::Flushed
        );
    }

    #[test]
    fn long_running_process_evicts_own_closed_slices_while_protecting_open_slice() {
        let kit = TempKit::new("self-evict");
        let layout = kit.layout();
        let mut opts = LogOptions::new(ProcessRole::Server, layout.clone());
        opts.max_slice_bytes = 16 * 1024;
        opts.max_total_bytes = 36 * 1024;
        opts.install_panic_observer = false;
        opts.filter_override = Some("debug".to_owned());

        let (hub, logger) = LoggerHandle::init(opts);
        for idx in 0..220 {
            emit_collected!(
                &hub,
                EventDomain::Process,
                SeverityLevel::Info,
                "process.start",
                format!("分片轮转容量上限验证 #{idx} {}", "z".repeat(280))
            );
        }
        let outcome = logger.flush_and_close(Duration::from_secs(5));
        assert_eq!(outcome, FlushOutcome::Flushed);

        let today = Local::now().format("%Y-%m-%d").to_string();
        let daily_dir = layout.daily_logs_dir(&today);
        let pid = std::process::id();
        let slice0 = daily_dir.join(format!("server-{pid}.0.jsonl"));
        assert!(
            !slice0.exists(),
            "earliest closed self-slice must be evicted when exceeding max_total_bytes"
        );
        let remaining_bytes: u64 = fs::read_dir(&daily_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum();
        assert!(
            remaining_bytes <= 36 * 1024,
            "remaining_bytes={remaining_bytes} exceeded max_total_bytes"
        );
    }

    #[test]
    fn panic_observer_writes_safe_crash_record_without_raw_secret_payload() {
        let kit = TempKit::new("panic-safe");
        let layout = kit.layout();
        let mut opts = LogOptions::new(ProcessRole::Updater, layout.clone());
        opts.install_panic_observer = true;
        let (_hub, logger) = LoggerHandle::init(opts);
        // A secondary logger with panic observation disabled must not replace the crash target.
        let secondary_kit = TempKit::new("panic-disabled");
        let mut secondary_opts = LogOptions::new(ProcessRole::Server, secondary_kit.layout());
        secondary_opts.install_panic_observer = false;
        let (_secondary_hub, _secondary_logger) = LoggerHandle::init(secondary_opts);
        let today = Local::now().format("%Y-%m-%d").to_string();
        let daily_dir = layout.daily_logs_dir(&today);

        let secret = "Bearer sk-panicSecret9876543210 and 111111-222222-333333-444444-555555-666666-777777-888888";
        let caught = std::panic::catch_unwind(|| {
            panic!("{secret}");
        });
        assert!(caught.is_err());

        let crash_files: Vec<_> = fs::read_dir(&daily_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("crash-updater-")
            })
            .collect();
        assert!(!crash_files.is_empty(), "expected crash-updater-*.jsonl");
        let content = fs::read_to_string(crash_files[0].path()).unwrap();
        assert!(!content.contains("sk-panicSecret9876543210"));
        assert!(!content.contains("111111-222222"));
        let parsed: Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(parsed["eventName"], "process.panic_observed");
        assert_eq!(parsed["level"], "fatal");
        assert!(parsed["panic"]["payloadKind"].is_string());

        let _ = logger.flush_and_close(Duration::from_millis(500));
    }
}
