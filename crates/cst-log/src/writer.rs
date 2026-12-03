use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{Local, NaiveDate};
use cst_collect::{EventOrigin, ProcessRole};
use cst_os::{
    DirectoryLease, FileIdentity, KitLayout, fs_safe::create_read_shared_file_in_pinned_dir,
    is_reparse_or_symlink, link_count, pin_child_directory_handle,
};

use crate::cleanup::{parse_date_dir_name, pin_verified_data_and_logs, run_cleanup_with_context};
use crate::panic_hook::{clear_verified_crash_target, update_verified_crash_target};

/// Bounded in-memory fallback ring size (`2 MiB`) when disk is read-only, full, or unavailable.
pub const READ_ONLY_RING_CAP_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct BoundedRingBuffer {
    lines: VecDeque<String>,
    total_bytes: usize,
}

impl BoundedRingBuffer {
    pub fn push_line(&mut self, raw_bytes: &[u8]) {
        let Ok(line) = std::str::from_utf8(raw_bytes) else {
            return;
        };
        let trimmed = line.trim_end_matches('\n');
        let cost = trimmed.len();
        if cost > READ_ONLY_RING_CAP_BYTES {
            return;
        }
        while self.total_bytes + cost > READ_ONLY_RING_CAP_BYTES {
            if let Some(evicted) = self.lines.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            } else {
                break;
            }
        }
        self.total_bytes += cost;
        self.lines.push_back(trimmed.to_owned());
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }
}

struct RoleStream {
    role_prefix: &'static str,
    current_date: String,
    next_seq: u32,
    current_bytes: u64,
    current_path: Option<PathBuf>,
    current_identity: Option<FileIdentity>,
    file: Option<File>,
}

impl RoleStream {
    fn new(role_prefix: &'static str) -> Self {
        Self {
            role_prefix,
            current_date: String::new(),
            next_seq: 0,
            current_bytes: 0,
            current_path: None,
            current_identity: None,
            file: None,
        }
    }

    fn flush_and_close_handle(&mut self) -> bool {
        self.current_path = None;
        self.current_identity = None;
        self.current_bytes = 0;
        if let Some(mut f) = self.file.take() {
            f.flush().is_ok() && f.sync_data().is_ok()
        } else {
            true
        }
    }
}

/// Single-writer per-instance `.jsonl` slice manager (`GENERIC_WRITE` + `FILE_SHARE_READ`).
pub struct SliceWriter {
    layout: KitLayout,
    process_role: ProcessRole,
    pid: u32,
    instance_id: String,
    retention_days: u16,
    max_total_bytes: u64,
    max_slice_bytes: u64,
    sync_every_write: bool,
    observe_panics: bool,
    cleanup_done_once: bool,
    read_only_fallback: bool,
    had_io_error: bool,
    active_date_str: String,
    active_logs_lease: Option<DirectoryLease>,
    active_daily_dir_handle: Option<File>,
    active_daily_dir_path: Option<PathBuf>,
    primary_stream: RoleStream,
    web_stream: RoleStream,
    ring: Arc<Mutex<BoundedRingBuffer>>,
}

impl SliceWriter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        layout: KitLayout,
        process_role: ProcessRole,
        pid: u32,
        instance_id: String,
        retention_days: u16,
        max_total_bytes: u64,
        max_slice_bytes: u64,
        sync_every_write: bool,
        observe_panics: bool,
        ring: Arc<Mutex<BoundedRingBuffer>>,
    ) -> Self {
        let mut writer = Self {
            layout,
            process_role,
            pid,
            instance_id,
            retention_days,
            max_total_bytes,
            max_slice_bytes: max_slice_bytes.max(16 * 1024),
            sync_every_write,
            observe_panics,
            cleanup_done_once: false,
            read_only_fallback: false,
            had_io_error: false,
            active_date_str: String::new(),
            active_logs_lease: None,
            active_daily_dir_handle: None,
            active_daily_dir_path: None,
            primary_stream: RoleStream::new(process_role.as_str()),
            web_stream: RoleStream::new("web"),
            ring,
        };
        writer.prepare_crash_channel_for_today();
        writer
    }

    pub fn is_read_only_fallback(&self) -> bool {
        self.read_only_fallback
    }

    pub fn had_io_error(&self) -> bool {
        self.had_io_error
    }

    fn push_to_ring(&self, line: &[u8]) {
        if let Ok(mut guard) = self.ring.lock() {
            guard.push_line(line);
        }
    }

    fn prepare_crash_channel_for_today(&mut self) {
        let now = Local::now();
        let today = now.date_naive();
        let date_str = today.format("%Y-%m-%d").to_string();
        if self.ensure_pinned_daily_dir(&date_str, today).is_err() {
            self.enter_read_only_fallback(false);
        }
    }

    fn enter_read_only_fallback(&mut self, mark_io_error: bool) {
        self.read_only_fallback = true;
        if mark_io_error {
            self.had_io_error = true;
        }
        self.release_all_handles_inner();
    }

    fn run_bounded_cleanup(&self, parsed_date: NaiveDate) {
        let mut ids: Vec<&FileIdentity> = Vec::with_capacity(2);
        let mut paths: Vec<&Path> = Vec::with_capacity(2);
        for stream in [&self.primary_stream, &self.web_stream] {
            if let Some(ref id) = stream.current_identity {
                ids.push(id);
            }
            if let Some(ref p) = stream.current_path {
                paths.push(p.as_path());
            }
        }
        let reserved = self.max_slice_bytes.min(self.max_total_bytes / 4);
        let _ = run_cleanup_with_context(
            &self.layout,
            parsed_date,
            self.retention_days,
            self.max_total_bytes,
            reserved,
            &ids,
            &paths,
        );
    }

    pub fn write_projected_line(&mut self, origin: EventOrigin, local_date: &str, line: &[u8]) {
        if self.read_only_fallback {
            self.push_to_ring(line);
            return;
        }

        let date_str = if parse_date_dir_name(local_date).is_some() {
            local_date.to_owned()
        } else {
            Local::now().format("%Y-%m-%d").to_string()
        };

        let use_web_stream =
            self.process_role == ProcessRole::Server && origin == EventOrigin::WebFrontend;

        let mut rollover_flush_failed = false;
        let need_new_slice = {
            let stream = if use_web_stream {
                &mut self.web_stream
            } else {
                &mut self.primary_stream
            };
            if stream.current_date != date_str {
                if !stream.flush_and_close_handle() {
                    rollover_flush_failed = true;
                }
                stream.current_date = date_str.clone();
                stream.next_seq = 0;
                true
            } else if stream.file.is_none() {
                true
            } else if stream.current_bytes > 0
                && stream.current_bytes.saturating_add(line.len() as u64) > self.max_slice_bytes
            {
                if !stream.flush_and_close_handle() {
                    rollover_flush_failed = true;
                }
                true
            } else {
                false
            }
        };

        if rollover_flush_failed {
            self.enter_read_only_fallback(true);
            self.push_to_ring(line);
            return;
        }

        if need_new_slice && self.open_next_slice(use_web_stream, &date_str).is_err() {
            self.enter_read_only_fallback(true);
            self.push_to_ring(line);
            return;
        }

        let stream = if use_web_stream {
            &mut self.web_stream
        } else {
            &mut self.primary_stream
        };
        let Some(file) = stream.file.as_mut() else {
            self.enter_read_only_fallback(false);
            self.push_to_ring(line);
            return;
        };

        let write_ok = file.write_all(line).is_ok()
            && (!self.sync_every_write || (file.flush().is_ok() && file.sync_data().is_ok()));
        if write_ok {
            stream.current_bytes = stream.current_bytes.saturating_add(line.len() as u64);
        } else {
            self.enter_read_only_fallback(true);
            self.push_to_ring(line);
        }
    }

    pub fn flush_and_close_all(&mut self) -> bool {
        let ok1 = self.primary_stream.flush_and_close_handle();
        let ok2 = self.web_stream.flush_and_close_handle();
        self.active_daily_dir_handle = None;
        self.active_daily_dir_path = None;
        self.active_logs_lease = None;
        self.active_date_str.clear();
        if self.observe_panics {
            clear_verified_crash_target(&self.instance_id);
        }
        if !ok1 || !ok2 {
            self.had_io_error = true;
        }
        ok1 && ok2
    }

    fn release_all_handles_inner(&mut self) {
        let ok1 = self.primary_stream.flush_and_close_handle();
        let ok2 = self.web_stream.flush_and_close_handle();
        if !ok1 || !ok2 {
            self.had_io_error = true;
        }
        self.active_daily_dir_handle = None;
        self.active_daily_dir_path = None;
        self.active_logs_lease = None;
        self.active_date_str.clear();
        if self.observe_panics {
            clear_verified_crash_target(&self.instance_id);
        }
    }

    fn ensure_pinned_daily_dir(
        &mut self,
        date_str: &str,
        parsed_date: NaiveDate,
    ) -> Result<PathBuf, String> {
        if self.active_date_str == date_str
            && self.active_daily_dir_handle.is_some()
            && let Some(ref p) = self.active_daily_dir_path
        {
            return Ok(p.clone());
        }

        // Release previous day's directory handle before pinning the new day.
        self.active_daily_dir_handle = None;
        self.active_daily_dir_path = None;
        self.active_logs_lease = None;

        let (storage, logs_lease) = pin_verified_data_and_logs(&self.layout, true)?
            .ok_or_else(|| "无法准备运行日志根目录。".to_owned())?;
        let logs_h = logs_lease
            .leaf_handle()
            .ok_or_else(|| "运行日志目录租约无效。".to_owned())?;
        let daily_path = storage.root.join("logs").join(date_str);
        let (daily_h, _) =
            pin_child_directory_handle(logs_h, &daily_path, OsStr::new(date_str), true)?;
        if self.observe_panics {
            if let Ok(crash_clone) = daily_h.try_clone() {
                update_verified_crash_target(
                    self.process_role,
                    self.pid,
                    &self.instance_id,
                    crash_clone,
                    &daily_path,
                    Local::now().offset().local_minus_utc(),
                );
            } else {
                clear_verified_crash_target(&self.instance_id);
            }
        }

        self.active_date_str = date_str.to_owned();
        self.active_logs_lease = Some(logs_lease);
        self.active_daily_dir_handle = Some(daily_h);
        self.active_daily_dir_path = Some(daily_path.clone());

        if !self.cleanup_done_once {
            self.cleanup_done_once = true;
            self.run_bounded_cleanup(parsed_date);
        }

        Ok(daily_path)
    }

    fn open_next_slice(&mut self, use_web_stream: bool, date_str: &str) -> Result<(), String> {
        let parsed_date =
            parse_date_dir_name(date_str).unwrap_or_else(|| Local::now().date_naive());
        let had_prior_cleanup = self.cleanup_done_once;
        let verified_dir = self.ensure_pinned_daily_dir(date_str, parsed_date)?;

        // Run capacity-first eviction (including this process's own just-closed historical slice!)
        // BEFORE opening the next slice, reserving headroom for the incoming slice (`P1-03`).
        if had_prior_cleanup {
            self.run_bounded_cleanup(parsed_date);
        }

        let stream = if use_web_stream {
            &mut self.web_stream
        } else {
            &mut self.primary_stream
        };

        let daily_h = self
            .active_daily_dir_handle
            .as_ref()
            .ok_or_else(|| "当日日志目录租约无效。".to_owned())?;
        let mut opened: Option<(File, FileIdentity, PathBuf)> = None;
        for _attempt in 0..1024 {
            let seq = stream.next_seq;
            stream.next_seq = stream.next_seq.saturating_add(1);
            let file_name = format!("{}-{}.{seq}.jsonl", stream.role_prefix, self.pid);
            let target = verified_dir.join(&file_name);
            match open_exclusive_slice_file(daily_h, &target, OsStr::new(&file_name)) {
                Ok((f, id)) => {
                    opened = Some((f, id, target));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("创建日志分片失败：{e}")),
            }
        }
        let (file, file_id, target_path) = opened.ok_or_else(|| "日志分片序号耗尽".to_owned())?;
        stream.current_bytes = 0;
        stream.current_identity = Some(file_id);
        stream.current_path = Some(target_path);
        stream.file = Some(file);
        Ok(())
    }
}

impl Drop for SliceWriter {
    fn drop(&mut self) {
        self.release_all_handles_inner();
    }
}

fn open_exclusive_slice_file(
    parent: &File,
    target: &Path,
    leaf: &OsStr,
) -> std::io::Result<(File, FileIdentity)> {
    let file = create_read_shared_file_in_pinned_dir(parent, target, leaf)?;
    let meta = file.metadata()?;
    if is_reparse_or_symlink(&meta) || !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "slice is reparse point or non-file",
        ));
    }
    if link_count(&file).unwrap_or(2) != 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "slice has multiple hard links",
        ));
    }
    let file_id = FileIdentity::from_file(&file).map_err(std::io::Error::other)?;
    Ok((file, file_id))
}
