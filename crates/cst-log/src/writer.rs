use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;

use chrono::{Local, NaiveDate};
use cst_collect::{EventOrigin, ProcessRole};
use cst_os::{KitLayout, Storage, is_reparse_or_symlink, link_count};

use crate::cleanup::{open_logs_storage, parse_date_dir_name, run_cleanup};
use crate::panic_hook::update_verified_crash_file_path;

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
    file: Option<File>,
}

impl RoleStream {
    fn new(role_prefix: &'static str) -> Self {
        Self {
            role_prefix,
            current_date: String::new(),
            next_seq: 0,
            current_bytes: 0,
            file: None,
        }
    }

    fn flush_and_close_handle(&mut self) -> bool {
        if let Some(mut f) = self.file.take() {
            let ok = f.flush().is_ok() && f.sync_data().is_ok();
            self.current_bytes = 0;
            ok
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
    cleanup_done_once: bool,
    read_only_fallback: bool,
    had_io_error: bool,
    primary_stream: RoleStream,
    web_stream: RoleStream,
    ring: BoundedRingBuffer,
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
            cleanup_done_once: false,
            read_only_fallback: false,
            had_io_error: false,
            primary_stream: RoleStream::new(process_role.as_str()),
            web_stream: RoleStream::new("web"),
            ring: BoundedRingBuffer::default(),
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

    pub fn ring_snapshot(&self) -> Vec<String> {
        self.ring.snapshot()
    }

    fn prepare_crash_channel_for_today(&mut self) {
        let today = Local::now().date_naive();
        let date_str = today.format("%Y-%m-%d").to_string();
        match self.ensure_verified_daily_dir(&date_str, today) {
            Ok((storage, date_rel)) => {
                let verified_dir = storage.root.join(date_rel);
                update_verified_crash_file_path(
                    self.process_role,
                    self.pid,
                    &self.instance_id,
                    &verified_dir,
                );
            }
            Err(_) => {
                self.read_only_fallback = true;
            }
        }
    }

    pub fn write_projected_line(&mut self, origin: EventOrigin, local_date: &str, line: &[u8]) {
        if self.read_only_fallback {
            self.ring.push_line(line);
            return;
        }

        let date_str = if parse_date_dir_name(local_date).is_some() {
            local_date.to_owned()
        } else {
            Local::now().format("%Y-%m-%d").to_string()
        };

        let use_web_stream =
            self.process_role == ProcessRole::Server && origin == EventOrigin::WebFrontend;

        let need_new_slice = {
            let stream = if use_web_stream {
                &mut self.web_stream
            } else {
                &mut self.primary_stream
            };
            if stream.current_date != date_str {
                let _ = stream.flush_and_close_handle();
                stream.current_date = date_str.clone();
                stream.next_seq = 0;
                true
            } else if stream.file.is_none() {
                true
            } else if stream.current_bytes > 0
                && stream.current_bytes.saturating_add(line.len() as u64) > self.max_slice_bytes
            {
                let _ = stream.flush_and_close_handle();
                true
            } else {
                false
            }
        };

        if need_new_slice && self.open_next_slice(use_web_stream, &date_str).is_err() {
            self.read_only_fallback = true;
            self.had_io_error = true;
            self.close_all_handles();
            self.ring.push_line(line);
            return;
        }

        let stream = if use_web_stream {
            &mut self.web_stream
        } else {
            &mut self.primary_stream
        };
        let Some(file) = stream.file.as_mut() else {
            self.read_only_fallback = true;
            self.ring.push_line(line);
            return;
        };

        let write_ok = file.write_all(line).is_ok()
            && (!self.sync_every_write || (file.flush().is_ok() && file.sync_data().is_ok()));
        if write_ok {
            stream.current_bytes = stream.current_bytes.saturating_add(line.len() as u64);
        } else {
            let _ = stream.flush_and_close_handle();
            self.read_only_fallback = true;
            self.had_io_error = true;
            self.ring.push_line(line);
        }
    }

    pub fn flush_and_close_all(&mut self) -> bool {
        let ok1 = self.primary_stream.flush_and_close_handle();
        let ok2 = self.web_stream.flush_and_close_handle();
        if !ok1 || !ok2 {
            self.had_io_error = true;
        }
        ok1 && ok2
    }

    fn close_all_handles(&mut self) {
        let _ = self.primary_stream.flush_and_close_handle();
        let _ = self.web_stream.flush_and_close_handle();
    }

    fn ensure_verified_daily_dir(
        &mut self,
        date_str: &str,
        parsed_date: NaiveDate,
    ) -> Result<(Storage, std::path::PathBuf), String> {
        let (storage, logs_rel) = open_logs_storage(&self.layout)?;
        let date_rel = logs_rel.join(date_str);
        // Pin ONLY briefly to create/verify without holding long-lived directory handles!
        {
            let _lease = storage.pin_directory(&date_rel, true)?;
        }
        if !self.cleanup_done_once {
            self.cleanup_done_once = true;
            let _ = run_cleanup(
                &self.layout,
                self.pid,
                parsed_date,
                self.retention_days,
                self.max_total_bytes,
            );
        }
        Ok((storage, date_rel))
    }

    fn open_next_slice(&mut self, use_web_stream: bool, date_str: &str) -> Result<(), String> {
        let parsed_date =
            parse_date_dir_name(date_str).unwrap_or_else(|| Local::now().date_naive());
        let had_prior_cleanup = self.cleanup_done_once;
        let (storage, date_rel) = self.ensure_verified_daily_dir(date_str, parsed_date)?;
        let verified_dir = storage.root.join(&date_rel);

        if !use_web_stream {
            update_verified_crash_file_path(
                self.process_role,
                self.pid,
                &self.instance_id,
                &verified_dir,
            );
        }

        let stream = if use_web_stream {
            &mut self.web_stream
        } else {
            &mut self.primary_stream
        };

        // Short-lived directory pin while creating the exclusive `<role>-<pid>.<seq>.jsonl` file.
        let file = {
            let _lease = storage.pin_directory(&date_rel, true)?;
            let mut opened: Option<File> = None;
            for _attempt in 0..1024 {
                let seq = stream.next_seq;
                stream.next_seq = stream.next_seq.saturating_add(1);
                let file_name = format!("{}-{}.{seq}.jsonl", stream.role_prefix, self.pid);
                let target = verified_dir.join(&file_name);
                match open_exclusive_slice_file(&target) {
                    Ok(f) => {
                        opened = Some(f);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(format!("创建日志分片失败：{e}")),
                }
            }
            opened.ok_or_else(|| "日志分片序号耗尽".to_owned())?
        };

        stream.current_bytes = 0;
        stream.file = Some(file);

        // Capacity-first check on subsequent slice rollovers.
        if had_prior_cleanup {
            let _ = run_cleanup(
                &self.layout,
                self.pid,
                parsed_date,
                self.retention_days,
                self.max_total_bytes,
            );
        }
        Ok(())
    }
}

fn open_exclusive_slice_file(target: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // `GENERIC_WRITE` (via `.write(true)`) + `FILE_SHARE_READ` (`1`), omitting `FILE_SHARE_WRITE`
        // and `FILE_SHARE_DELETE` so `FlushFileBuffers` succeeds, live readers (`File::open`) succeed,
        // and no external actor can overwrite or delete an active slice!
        opts.share_mode(0x0001);
    }
    let file = opts.open(target)?;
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
    Ok(file)
}
