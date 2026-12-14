use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use cst_os::strip_windows_verbatim_prefix;
use pi_agent::{AgentToolResult, BoxFuture, ToolReplayPolicy};
use pi_ai::{ImageContent, Model, ModelInputModality, TextContent, UserContentBlock};
use pi_runtime::image_process::{ProcessImageOptions, process_image_sync, resize_image_sync};
use pi_runtime::tools::read::{ReadToolInput, resolve_to_cwd};
use pi_runtime::tools::truncate::{DEFAULT_MAX_LINES, format_size};
use pi_session::{ExtensionToolContext, ToolDefinition, ToolExposure};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::diagnostics::result::diagnostic_result;
use crate::tools::MAX_OUTPUT_BYTES;
use crate::tools::path_guard::{PathGuard, VerifiedReadFile, is_windows_file_lock_error};

const JSON_META_RESERVE_BYTES: usize = 1024;
const MAX_IMAGE_FILE_BYTES: usize = 20 * 1024 * 1024;
const IMAGE_CHUNK_BYTES: usize = 64 * 1024;
const ENCODING_PROBE_BYTES: usize = 512;
const NESTED_MAX_LINES: usize = 20_000;
const NESTED_MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextEncoding {
    Utf8OrLossy,
    Utf16Le,
    Utf16Be,
}

impl TextEncoding {
    fn as_label(self) -> Option<&'static str> {
        match self {
            Self::Utf8OrLossy => None,
            Self::Utf16Le => Some("utf-16le"),
            Self::Utf16Be => Some("utf-16be"),
        }
    }
}

fn is_utf16_ascii_text_byte(b: u8) -> bool {
    matches!(b, b'\r' | b'\n' | b'\t' | 0x20..=0x7E)
}

fn detect_text_encoding(head: &[u8]) -> Result<(TextEncoding, u64), String> {
    if head.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) || head.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return Err("检测到 UTF-32 BOM，read 仅支持 UTF-8 与 UTF-16，不支持按文本读取。".into());
    }
    if head.starts_with(&[0xFF, 0xFE]) {
        return Ok((TextEncoding::Utf16Le, 2));
    }
    if head.starts_with(&[0xFE, 0xFF]) {
        return Ok((TextEncoding::Utf16Be, 2));
    }

    let sample_len = head.len() & !1;
    if sample_len >= 4 {
        let mut even_nuls = 0usize;
        let mut odd_nuls = 0usize;
        let mut double_nuls = 0usize;
        let mut ascii_nul_le = 0usize;
        let mut ascii_nul_be = 0usize;
        let mut controls_le = false;
        let mut controls_be = false;
        let is_binary_control = |b| matches!(b, 0x01..=0x1F | 0x7F) && !is_utf16_ascii_text_byte(b);

        for pair in head[..sample_len].as_chunks::<2>().0 {
            match (pair[0] == 0, pair[1] == 0) {
                (true, true) => double_nuls += 1,
                (false, true) => {
                    odd_nuls += 1;
                    controls_le |= is_binary_control(pair[0]);
                    if is_utf16_ascii_text_byte(pair[0]) {
                        ascii_nul_le += 1;
                    }
                }
                (true, false) => {
                    even_nuls += 1;
                    controls_be |= is_binary_control(pair[1]);
                    if is_utf16_ascii_text_byte(pair[1]) {
                        ascii_nul_be += 1;
                    }
                }
                (false, false) => {}
            }
        }

        if double_nuls == 0 {
            if ascii_nul_le >= 2 && !controls_le && odd_nuls > even_nuls {
                return Ok((TextEncoding::Utf16Le, 0));
            }
            if ascii_nul_be >= 2 && !controls_be && even_nuls > odd_nuls {
                return Ok((TextEncoding::Utf16Be, 0));
            }
        }
    }

    if memchr::memchr(0, head).is_some() {
        return Err(
            "目标文件包含二进制空字节，不支持按文本读取；若为二进制文件请改用 ls 或 fffind 核查体积与元数据。"
                .into(),
        );
    }
    Ok((TextEncoding::Utf8OrLossy, 0))
}

fn describe_read_io_error(action: &str, err: &std::io::Error) -> String {
    let reason = match err.kind() {
        _ if is_windows_file_lock_error(err) => "文件正被其他进程独占锁定",
        std::io::ErrorKind::PermissionDenied => "无读取权限",
        std::io::ErrorKind::Interrupted => "读取被中断",
        _ => "文件可能被占用或发生 I/O 异常",
    };
    format!("{action}失败（{reason}），请确认文件可访问后重试。")
}

struct Utf16ToUtf8Reader<R> {
    inner: R,
    decoder: encoding_rs::Decoder,
    raw_buf: [u8; 8 * 1024],
    carry_byte: Option<u8>,
    out_buf: Vec<u8>,
    out_pos: usize,
    eof_reached: bool,
    had_replacements: Arc<AtomicBool>,
}

impl<R: Read> Utf16ToUtf8Reader<R> {
    fn new(inner: R, encoding: TextEncoding, had_replacements: Arc<AtomicBool>) -> Self {
        let decoder = match encoding {
            TextEncoding::Utf16Be => encoding_rs::UTF_16BE.new_decoder_without_bom_handling(),
            _ => encoding_rs::UTF_16LE.new_decoder_without_bom_handling(),
        };
        Self {
            inner,
            decoder,
            raw_buf: [0u8; 8 * 1024],
            carry_byte: None,
            out_buf: Vec::new(),
            out_pos: 0,
            eof_reached: false,
            had_replacements,
        }
    }
}

fn decode_utf16_slice(
    decoder: &mut encoding_rs::Decoder,
    src: &[u8],
    last: bool,
    out_buf: &mut Vec<u8>,
    had_replacements: &AtomicBool,
) {
    let cap = decoder
        .max_utf8_buffer_length(src.len())
        .unwrap_or(src.len().saturating_mul(3).saturating_add(16))
        .max(16);
    let mut offset = 0usize;
    loop {
        let start_len = out_buf.len();
        out_buf.resize(start_len + cap, 0);
        let (result, read, written, replaced) =
            decoder.decode_to_utf8(&src[offset..], &mut out_buf[start_len..], last);
        out_buf.truncate(start_len + written);
        if replaced {
            had_replacements.store(true, Ordering::Relaxed);
        }
        offset += read;
        match result {
            encoding_rs::CoderResult::InputEmpty => break,
            encoding_rs::CoderResult::OutputFull => continue,
        }
    }
}

impl<R: Read> Read for Utf16ToUtf8Reader<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        loop {
            if self.out_pos < self.out_buf.len() {
                let avail = self.out_buf.len() - self.out_pos;
                let n = avail.min(dst.len());
                dst[..n].copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + n]);
                self.out_pos += n;
                return Ok(n);
            }
            if self.eof_reached {
                return Ok(0);
            }

            self.out_buf.clear();
            self.out_pos = 0;

            let prefix = if let Some(b) = self.carry_byte {
                self.raw_buf[0] = b;
                1
            } else {
                0
            };
            let n = match self.inner.read(&mut self.raw_buf[prefix..]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            self.carry_byte = None;
            if n == 0 {
                self.eof_reached = true;
                if prefix == 1 {
                    let single = [self.raw_buf[0]];
                    decode_utf16_slice(
                        &mut self.decoder,
                        &single,
                        true,
                        &mut self.out_buf,
                        &self.had_replacements,
                    );
                } else {
                    decode_utf16_slice(
                        &mut self.decoder,
                        &[],
                        true,
                        &mut self.out_buf,
                        &self.had_replacements,
                    );
                }
                continue;
            }

            let total = prefix + n;
            let even = total & !1;
            if even < total {
                self.carry_byte = Some(self.raw_buf[total - 1]);
            }
            decode_utf16_slice(
                &mut self.decoder,
                &self.raw_buf[..even],
                false,
                &mut self.out_buf,
                &self.had_replacements,
            );
        }
    }
}

fn json_escaped_len(s: &str) -> usize {
    let mut len = 0usize;
    for b in s.bytes() {
        len += match b {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

fn detect_image_mime(head: &[u8], path: &Path) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else if head.starts_with(b"BM")
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("bmp"))
    {
        Some("image/bmp")
    } else {
        None
    }
}

fn non_vision_note(model: Option<&Model>) -> Option<&'static str> {
    let m = model?;
    if m.input.contains(&ModelInputModality::Image) {
        None
    } else {
        Some("当前模型不支持视觉输入，图片将在发送给模型时省略。")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TruncReason {
    Lines,
    Bytes,
    Limit,
}

impl TruncReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lines => "lines",
            Self::Bytes => "bytes",
            Self::Limit => "limit",
        }
    }
}

struct TextScanResult {
    total_lines: usize,
    output_lines: Vec<String>,
    first_line_bytes: usize,
    first_line_exceeds_limit: bool,
    truncated_by: Option<TruncReason>,
    encoding_degraded: bool,
}

fn scan_text_bounded(
    mut reader: impl BufRead,
    start_line_0: usize,
    user_limit: Option<usize>,
    max_lines: usize,
    max_json_bytes: usize,
    cancel: &CancellationToken,
) -> Result<TextScanResult, String> {
    let mut current_line_idx = 0usize;
    let mut current_line_buf: Vec<u8> = Vec::new();
    let mut current_line_total_bytes = 0usize;
    let mut output_lines: Vec<String> = Vec::new();
    let mut output_json_bytes = 0usize;
    let mut first_line_bytes = 0usize;
    let mut first_line_exceeds_limit = false;
    let mut truncated_by: Option<TruncReason> = None;
    let mut encoding_degraded = false;
    let mut stop_collecting = false;
    let mut saw_any_byte = false;

    let end_line_exclusive = user_limit.map(|l| start_line_0.saturating_add(l));
    let raw_cap = max_json_bytes.saturating_add(1);

    let mut finish_line = |line_idx: usize,
                           line_buf: &mut Vec<u8>,
                           line_total_bytes: usize,
                           stop_collecting: &mut bool| {
        let in_window =
            line_idx >= start_line_0 && end_line_exclusive.is_none_or(|end| line_idx < end);
        if in_window {
            if line_idx == start_line_0 {
                first_line_bytes = line_total_bytes;
                if line_total_bytes > max_json_bytes {
                    first_line_exceeds_limit = true;
                    truncated_by = Some(TruncReason::Bytes);
                    *stop_collecting = true;
                }
            }
            if !*stop_collecting {
                if output_lines.len() >= max_lines {
                    truncated_by = Some(TruncReason::Lines);
                    *stop_collecting = true;
                } else {
                    let s = match std::str::from_utf8(line_buf) {
                        Ok(valid) => valid.to_owned(),
                        Err(_) => {
                            encoding_degraded = true;
                            String::from_utf8_lossy(line_buf).into_owned()
                        }
                    };
                    let sep_json = if output_lines.is_empty() { 0 } else { 2 }; // `\n` -> `\\n`
                    let line_json = json_escaped_len(&s);
                    if output_json_bytes.saturating_add(sep_json + line_json) > max_json_bytes {
                        if line_idx == start_line_0 {
                            first_line_exceeds_limit = true;
                            first_line_bytes = s.len();
                        }
                        truncated_by = Some(TruncReason::Bytes);
                        *stop_collecting = true;
                    } else {
                        output_lines.push(s);
                        output_json_bytes += sep_json + line_json;
                    }
                }
            }
        }
        line_buf.clear();
    };

    loop {
        if cancel.is_cancelled() {
            return Err("文件读取已取消。".into());
        }
        let buf = reader
            .fill_buf()
            .map_err(|e| describe_read_io_error("文件内容读取", &e))?;
        if buf.is_empty() {
            break;
        }
        if memchr::memchr(0, buf).is_some() {
            return Err(
                "目标文件包含二进制空字节，不支持按文本读取；若为二进制文件请改用 ls 或 fffind 核查体积与元数据。"
                    .into(),
            );
        }
        saw_any_byte = true;
        let len = buf.len();
        let mut start = 0usize;
        while start < len {
            if cancel.is_cancelled() {
                return Err("文件读取已取消。".into());
            }
            let slice = &buf[start..len];
            if let Some(nl_rel) = slice.iter().position(|&b| b == b'\n') {
                let segment = &slice[..nl_rel];
                current_line_total_bytes = current_line_total_bytes.saturating_add(segment.len());
                if !stop_collecting
                    && current_line_idx >= start_line_0
                    && end_line_exclusive.is_none_or(|end| current_line_idx < end)
                    && current_line_buf.len() < raw_cap
                {
                    let remain = raw_cap.saturating_sub(current_line_buf.len());
                    let take = segment.len().min(remain);
                    current_line_buf.extend_from_slice(&segment[..take]);
                }
                finish_line(
                    current_line_idx,
                    &mut current_line_buf,
                    current_line_total_bytes,
                    &mut stop_collecting,
                );
                current_line_idx += 1;
                current_line_total_bytes = 0;
                start += nl_rel + 1;
            } else {
                let segment = slice;
                current_line_total_bytes = current_line_total_bytes.saturating_add(segment.len());
                if !stop_collecting
                    && current_line_idx >= start_line_0
                    && end_line_exclusive.is_none_or(|end| current_line_idx < end)
                    && current_line_buf.len() < raw_cap
                {
                    let remain = raw_cap.saturating_sub(current_line_buf.len());
                    let take = segment.len().min(remain);
                    current_line_buf.extend_from_slice(&segment[..take]);
                }
                start = len;
            }
        }
        reader.consume(len);
    }

    if saw_any_byte && (current_line_total_bytes > 0 || current_line_idx > 0) {
        finish_line(
            current_line_idx,
            &mut current_line_buf,
            current_line_total_bytes,
            &mut stop_collecting,
        );
        current_line_idx += 1;
    }

    if truncated_by.is_none()
        && let Some(ul) = user_limit
        && start_line_0.saturating_add(ul) < current_line_idx
    {
        truncated_by = Some(TruncReason::Limit);
    }

    Ok(TextScanResult {
        total_lines: current_line_idx,
        output_lines,
        first_line_bytes,
        first_line_exceeds_limit,
        truncated_by,
        encoding_degraded,
    })
}

fn read_image_bounded(
    file: &mut VerifiedReadFile,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, String> {
    let file_size = file.size_bytes();
    if file_size > MAX_IMAGE_FILE_BYTES as u64 {
        return Err(format!(
            "图片文件大小 {} 超过 20 MiB 上限，已拒绝读取。",
            format_size(file_size as usize)
        ));
    }
    let mut raw_bytes = Vec::with_capacity((file_size as usize).min(MAX_IMAGE_FILE_BYTES));
    let mut chunk = [0u8; IMAGE_CHUNK_BYTES];
    loop {
        if cancel.is_cancelled() {
            return Err("文件读取已取消。".into());
        }
        let n = file
            .read(&mut chunk)
            .map_err(|e| describe_read_io_error("图片文件读取", &e))?;
        if n == 0 {
            break;
        }
        if raw_bytes.len().saturating_add(n) > MAX_IMAGE_FILE_BYTES {
            return Err("图片文件超过 20 MiB 上限，已中止读取。".into());
        }
        raw_bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(raw_bytes)
}

fn normalized_display_path(abs_path: &Path) -> String {
    let resolved = std::fs::canonicalize(abs_path).unwrap_or_else(|_| abs_path.to_path_buf());
    strip_windows_verbatim_prefix(&resolved)
        .to_string_lossy()
        .into_owned()
}

pub fn definition(default_root: &Path, guard: PathGuard) -> ToolDefinition {
    let default_cwd = default_root.to_string_lossy().into_owned();
    let mut def = ToolDefinition::new_typed_with_context::<ReadToolInput, _, _>(
        "read",
        "read",
        format!(
            "读取本地文本文件（UTF-8/UTF-16）或图片（png/jpg/gif/webp/bmp），统一返回 JSON 元信息；图片以多模态附件返回。文本单次最多 {DEFAULT_MAX_LINES} 行且整体受 50 KiB JSON 预算限制，可用 offset/limit 分段续读。禁止读取凭据与运行态目录。"
        ),
        move |_tool_call_id,
              input: ReadToolInput,
              _on_update,
              cancel: CancellationToken,
              ctx: ExtensionToolContext| {
            let guard = guard.clone();
            let base_cwd = default_cwd.clone();
            Box::pin(async move {
                if input.offset == Some(0) || input.limit == Some(0) {
                    return Err("offset 和 limit 必须为正整数。".into());
                }
                if cancel.is_cancelled() {
                    return Err("文件读取已取消。".into());
                }
                let effective_cwd = if ctx.cwd().is_empty() {
                    base_cwd
                } else {
                    ctx.cwd()
                };
                let current_model = ctx.model();
                let abs_path: PathBuf = resolve_to_cwd(&input.path, &effective_cwd);
                let guard = guard.with_call_context(crate::kit::current_tool_execution_ids());
                let nested_call = crate::codemode::is_nested_call();

                tokio::task::spawn_blocking(move || -> Result<AgentToolResult, String> {
                    if cancel.is_cancelled() {
                        return Err("文件读取已取消。".into());
                    }
                    let mut file = guard.session().open_file(&abs_path)?;
                    let file_size = file.size_bytes();
                    let display = normalized_display_path(&abs_path);
                    let mut head = [0u8; ENCODING_PROBE_BYTES];
                    let head_len = file
                        .read(&mut head)
                        .map_err(|e| describe_read_io_error("文件头读取", &e))?;
                    file.seek(SeekFrom::Start(0))
                        .map_err(|e| describe_read_io_error("文件读取位置重置", &e))?;

                    if let Some(mime_type) = detect_image_mime(&head[..head_len], &abs_path) {
                        let raw_bytes = read_image_bounded(&mut file, &cancel)?;
                        if cancel.is_cancelled() {
                            return Err("文件读取已取消。".into());
                        }
                        let vision_note = non_vision_note(current_model.as_ref());
                        let (ok, data, resolved_mime, resized, hints, fail_reason) =
                            if mime_type == "image/bmp" {
                                let processed = process_image_sync(
                                    &raw_bytes,
                                    mime_type,
                                    &ProcessImageOptions {
                                        auto_resize_images: Some(true),
                                        resize_options: None,
                                    },
                                );
                                let bmp_reason = if processed.ok {
                                    None
                                } else {
                                    Some("BMP 图片损坏或无法转换为 PNG，未附带图片。".to_owned())
                                };
                                (
                                    processed.ok,
                                    processed.data,
                                    processed.mime_type,
                                    processed.dimension_note.is_some(),
                                    processed.hints,
                                    bmp_reason,
                                )
                            } else {
                                let encoded = BASE64_STANDARD.encode(&raw_bytes);
                                let img = resize_image_sync(
                                    &ImageContent {
                                        data: encoded,
                                        mime_type: mime_type.to_owned(),
                                    },
                                    None,
                                );
                                if img.width == 0 || img.height == 0 {
                                    (
                                        false,
                                        String::new(),
                                        mime_type.to_owned(),
                                        false,
                                        Vec::new(),
                                        Some("图片文件已损坏或无法解码。".to_owned()),
                                    )
                                } else {
                                    let mut hints = Vec::new();
                                    if img.was_resized {
                                        hints.push(format!(
                                            "[Image: original {}x{}, scaled to {}x{}.]",
                                            img.original_width,
                                            img.original_height,
                                            img.width,
                                            img.height
                                        ));
                                    }
                                    (
                                        true,
                                        img.data,
                                        img.mime_type,
                                        img.was_resized,
                                        hints,
                                        None,
                                    )
                                }
                            };
                        if !ok {
                            let reason =
                                fail_reason.unwrap_or_else(|| "图片解码或缩放失败。".into());
                            let mut notice = format!("图片处理失败，未附带图片：{reason}");
                            if let Some(vn) = vision_note {
                                notice.push(' ');
                                notice.push_str(vn);
                            }
                            let meta = json!({
                                "path": display,
                                "kind": "image",
                                "mimeType": mime_type,
                                "bytes": raw_bytes.len(),
                                "resized": false,
                                "hints": [],
                                "imageAttached": false,
                                "degraded": true,
                                "collectionErrors": [{"source": "image", "message": reason}],
                                "notice": notice,
                            });
                            return diagnostic_result(meta);
                        }
                        let mut notice = "图片已附带于本条工具结果中。".to_owned();
                        if let Some(vn) = vision_note {
                            notice.push(' ');
                            notice.push_str(vn);
                        }
                        let meta = json!({
                            "path": display,
                            "kind": "image",
                            "mimeType": resolved_mime,
                            "bytes": raw_bytes.len(),
                            "resized": resized,
                            "hints": hints,
                            "imageAttached": true,
                            "notice": notice,
                        });
                        let meta_text = serde_json::to_string(&meta)
                            .map_err(|_| "图片元信息编码失败。".to_owned())?;
                        return Ok(AgentToolResult {
                            content: vec![
                                UserContentBlock::Text(TextContent::new(meta_text)),
                                UserContentBlock::Image(ImageContent {
                                    data,
                                    mime_type: resolved_mime,
                                }),
                            ],
                            details: meta,
                            structured_content: None,
                            usage: None,
                            is_error: false,
                            terminate: None,
                        });
                    }

                    let (text_encoding, bom_skip) = detect_text_encoding(&head[..head_len])?;
                    if bom_skip > 0 {
                        file.seek(SeekFrom::Start(bom_skip))
                            .map_err(|e| describe_read_io_error("文件跳过编码标识", &e))?;
                    }

                    let start_line_0 = input.offset.map_or(0, |o| o.saturating_sub(1));
                    let start_line_display = start_line_0 + 1;
                    let content_bytes = file_size.saturating_sub(bom_skip);
                    if (content_bytes == 0 && start_line_0 > 0)
                        || (start_line_0 as u64) > content_bytes
                    {
                        return Err(format!(
                            "起始行 offset={} 超出文件有效范围（文件共 {} 字节）。",
                            input.offset.unwrap_or(1),
                            content_bytes
                        ));
                    }
                    let max_lines = if nested_call {
                        NESTED_MAX_LINES
                    } else {
                        DEFAULT_MAX_LINES
                    };
                    let max_output_bytes = if nested_call {
                        NESTED_MAX_OUTPUT_BYTES
                    } else {
                        MAX_OUTPUT_BYTES
                    };
                    let effective_limit = input.limit.unwrap_or(max_lines);
                    let max_json_content_bytes = max_output_bytes
                        .saturating_sub(JSON_META_RESERVE_BYTES + json_escaped_len(&display));

                    let utf16_replacements = Arc::new(AtomicBool::new(false));
                    let scanned = match text_encoding {
                        TextEncoding::Utf8OrLossy => scan_text_bounded(
                            BufReader::with_capacity(16 * 1024, file),
                            start_line_0,
                            input.limit,
                            max_lines,
                            max_json_content_bytes,
                            &cancel,
                        )?,
                        TextEncoding::Utf16Le | TextEncoding::Utf16Be => scan_text_bounded(
                            BufReader::with_capacity(
                                16 * 1024,
                                Utf16ToUtf8Reader::new(
                                    file,
                                    text_encoding,
                                    Arc::clone(&utf16_replacements),
                                ),
                            ),
                            start_line_0,
                            input.limit,
                            max_lines,
                            max_json_content_bytes,
                            &cancel,
                        )?,
                    };
                    let encoding_degraded =
                        scanned.encoding_degraded || utf16_replacements.load(Ordering::Relaxed);

                    if scanned.total_lines == 0 {
                        if start_line_0 > 0 {
                            return Err(format!(
                                "起始行 offset={} 超出文件总行数（共 0 行）。",
                                input.offset.unwrap_or(1)
                            ));
                        }
                    } else if start_line_0 >= scanned.total_lines {
                        return Err(format!(
                            "起始行 offset={} 超出文件总行数（共 {} 行）。",
                            input.offset.unwrap_or(1),
                            scanned.total_lines
                        ));
                    }

                    let content = if scanned.first_line_exceeds_limit {
                        String::new()
                    } else {
                        scanned.output_lines.join("\n")
                    };
                    let output_lines = if scanned.first_line_exceeds_limit {
                        0
                    } else {
                        scanned.output_lines.len()
                    };
                    let output_bytes = content.len();
                    let truncated = scanned.truncated_by.is_some();

                    let mut obj = Map::new();
                    obj.insert("path".into(), json!(display));
                    obj.insert("kind".into(), json!("text"));
                    obj.insert("offset".into(), json!(start_line_display));
                    obj.insert("limit".into(), json!(effective_limit));
                    obj.insert("outputLines".into(), json!(output_lines));
                    obj.insert("totalLines".into(), json!(scanned.total_lines));
                    obj.insert("outputBytes".into(), json!(output_bytes));
                    obj.insert("truncated".into(), json!(truncated));

                    if let Some(enc) = text_encoding.as_label() {
                        obj.insert("encoding".into(), json!(enc));
                    }
                    if let Some(reason) = scanned.truncated_by {
                        obj.insert("truncatedBy".into(), json!(reason.as_str()));
                    }
                    if encoding_degraded {
                        obj.insert("encodingDegraded".into(), json!(true));
                    }
                    let mut notice_parts = Vec::new();
                    if scanned.first_line_exceeds_limit {
                        obj.insert("firstLineExceedsLimit".into(), json!(true));
                        obj.insert("firstLineBytes".into(), json!(scanned.first_line_bytes));
                        let next_offset = start_line_display + 1;
                        if next_offset <= scanned.total_lines {
                            obj.insert("nextOffset".into(), json!(next_offset));
                            notice_parts.push(format!(
                                "第 {start_line_display} 行长度 {} 超过单次读取预算，未返回该行正文；可使用 ffgrep 按关键字检索该文件，或传 offset={next_offset} 跳过该行继续读取。",
                                format_size(scanned.first_line_bytes)
                            ));
                        } else {
                            notice_parts.push(format!(
                                "第 {start_line_display} 行长度 {} 超过单次读取预算，未返回该行正文；该行已是文件末行，可使用 ffgrep 按关键字检索该文件。",
                                format_size(scanned.first_line_bytes)
                            ));
                        }
                    } else if truncated {
                        let next_offset = start_line_display + output_lines;
                        obj.insert("nextOffset".into(), json!(next_offset));
                        let reason_label = match scanned.truncated_by {
                            Some(TruncReason::Lines) => "行数上限",
                            Some(TruncReason::Bytes) => "字节预算",
                            Some(TruncReason::Limit) => "limit 上限",
                            None => "上限",
                        };
                        notice_parts.push(format!(
                            "已按{reason_label}截断（第 {start_line_display}-{} 行，共 {} 行），可传 offset={next_offset} 继续读取。",
                            start_line_display + output_lines.saturating_sub(1),
                            scanned.total_lines
                        ));
                    }
                    if encoding_degraded {
                        notice_parts.push("文件包含无法解码的字节序列，已按替换字符降级解码。".into());
                    }
                    if !notice_parts.is_empty() {
                        obj.insert("notice".into(), json!(notice_parts.join(" ")));
                    }
                    obj.insert("content".into(), json!(content));

                    let value = Value::Object(obj);
                    if nested_call {
                        let text = serde_json::to_string(&value)
                            .map_err(|_| "文件内容无法序列化为 JSON，请缩小 limit 后重试。".to_owned())?;
                        Ok(AgentToolResult {
                            content: vec![UserContentBlock::Text(TextContent::new(text))],
                            details: value,
                            structured_content: None,
                            usage: None,
                            is_error: false,
                            terminate: None,
                        })
                    } else {
                        diagnostic_result(value)
                    }
                })
                .await
                .map_err(|e| format!("文件读取任务异常中断: {e}"))?
            }) as BoxFuture<'static, Result<AgentToolResult, String>>
        },
    )
    .with_prompt_snippet("读取文本或图片，统一返回 JSON 元信息；禁止读取凭据文件和运行态目录。")
    .with_prompt_guidelines(vec![
        "读取大文本文件时按返回中的 nextOffset 分段续读。".to_owned(),
    ])
    .with_exposure(ToolExposure::Direct)
    .with_replay_policy(ToolReplayPolicy::Safe);
    def.output_schema = Some(json!({
        "type": "object",
        "required": ["path", "kind"],
        "properties": {
            "path": { "type": "string" },
            "kind": { "type": "string", "enum": ["text", "image"] },
            "content": { "type": "string" },
            "offset": { "type": "integer" },
            "limit": { "type": "integer" },
            "outputLines": { "type": "integer" },
            "totalLines": { "type": "integer" },
            "truncated": { "type": "boolean" },
            "nextOffset": { "type": "integer" },
            "encoding": { "type": "string" },
            "mimeType": { "type": "string" },
            "bytes": { "type": "integer" },
            "data": { "type": "string" },
            "notice": { "type": "string" }
        }
    }));
    def
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_session::{ExtensionRunner, NoOpUiContext};
    use std::fs;
    use std::sync::Arc;

    fn make_runner(root: &Path) -> ExtensionRunner {
        let runner = ExtensionRunner::empty(root.to_string_lossy().into_owned());
        runner.set_ui_context(
            Some(Arc::new(NoOpUiContext::new())),
            pi_session::ExtensionMode::Print,
        );
        runner
    }

    #[tokio::test]
    async fn read_text_returns_json_and_respects_50kib_escaped_budget() {
        let root = std::env::temp_dir().join(format!("cst-read-json-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("app")).unwrap();
        let file = root.join("sample.log");
        let line = "quote=\"hello\"\\path\\next";
        let big = (0..3000)
            .map(|i| format!("{i:04}: {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&file, big).unwrap();

        let guard = PathGuard::new(&root).unwrap();
        let def = definition(&root, guard);
        let runner = make_runner(&root);
        let ctx = runner.create_tool_context("tc-1", Some(CancellationToken::new()));
        let res = (def.execute)(
            "tc-1".into(),
            json!({"path": "sample.log"}),
            None,
            None,
            ctx,
        )
        .await
        .unwrap();
        assert!(!res.is_error);
        let UserContentBlock::Text(text) = &res.content[0] else {
            panic!("expected text block");
        };
        assert!(text.text.len() <= MAX_OUTPUT_BYTES);
        let parsed: Value = serde_json::from_str(&text.text).unwrap();
        assert_eq!(parsed["kind"], "text");
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["truncatedBy"], "bytes");
        assert!(parsed["nextOffset"].as_u64().unwrap() > 1);
        assert!(parsed["outputTruncated"].is_null());

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn read_image_returns_dual_blocks_without_base64_in_details() {
        // Minimal valid 1x1 red PNG
        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let root = std::env::temp_dir().join(format!("cst-read-img-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("app")).unwrap();
        let img_path = root.join("dot.png");
        fs::write(&img_path, TINY_PNG).unwrap();

        let guard = PathGuard::new(&root).unwrap();
        let def = definition(&root, guard);
        let runner = make_runner(&root);
        let ctx = runner.create_tool_context("tc-2", Some(CancellationToken::new()));
        let res = (def.execute)("tc-2".into(), json!({"path": "dot.png"}), None, None, ctx)
            .await
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(res.content.len(), 2);
        let UserContentBlock::Text(meta) = &res.content[0] else {
            panic!("expected text");
        };
        assert!(matches!(res.content[1], UserContentBlock::Image(_)));
        let parsed: Value = serde_json::from_str(&meta.text).unwrap();
        assert_eq!(parsed["kind"], "image");
        assert_eq!(parsed["mimeType"], "image/png");
        assert_eq!(parsed["imageAttached"], true);
        assert!(res.details.get("data").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn read_first_line_exceeds_limit_has_no_bash_sed_hint() {
        let root = std::env::temp_dir().join(format!("cst-read-long-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(root.join("one.txt"), "A".repeat(60_000)).unwrap();

        let guard = PathGuard::new(&root).unwrap();
        let def = definition(&root, guard);
        let runner = make_runner(&root);
        let ctx = runner.create_tool_context("tc-3", Some(CancellationToken::new()));
        let res = (def.execute)("tc-3".into(), json!({"path": "one.txt"}), None, None, ctx)
            .await
            .unwrap();
        assert_eq!(res.details["firstLineExceedsLimit"], true);
        assert_eq!(res.details["content"], "");
        let notice = res.details["notice"].as_str().unwrap();
        assert!(!notice.contains("sed"));
        assert!(!notice.contains("bash"));

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn read_handles_empty_binary_non_utf8_and_corrupt_image_cleanly() {
        let root = std::env::temp_dir().join(format!("cst-read-edge-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(root.join("empty.txt"), b"").unwrap();
        fs::write(root.join("bin.dat"), b"abc\0def").unwrap();
        fs::write(root.join("gbk.log"), b"ok\n\xB2\xE2\xCA\xD4\n").unwrap();
        // PNG signature followed by garbage bytes
        fs::write(root.join("broken.png"), b"\x89PNG\r\n\x1a\nnot-a-valid-png").unwrap();

        let guard = PathGuard::new(&root).unwrap();
        let def = definition(&root, guard);
        let runner = make_runner(&root);

        // 0-byte empty file: offset=1 succeeds with totalLines=0; offset=2 errors.
        let ctx = runner.create_tool_context("tc-e1", Some(CancellationToken::new()));
        let empty = (def.execute)(
            "tc-e1".into(),
            json!({"path": "empty.txt"}),
            None,
            None,
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(empty.details["totalLines"], 0);
        assert_eq!(empty.details["outputLines"], 0);
        assert_eq!(empty.details["content"], "");

        let ctx = runner.create_tool_context("tc-e2", Some(CancellationToken::new()));
        assert!(
            (def.execute)(
                "tc-e2".into(),
                json!({"path": "empty.txt", "offset": 2}),
                None,
                None,
                ctx,
            )
            .await
            .is_err()
        );

        // Binary NUL file is rejected.
        let ctx = runner.create_tool_context("tc-e3", Some(CancellationToken::new()));
        assert!(
            (def.execute)("tc-e3".into(), json!({"path": "bin.dat"}), None, None, ctx)
                .await
                .is_err()
        );

        // Non-UTF-8 text sets encodingDegraded=true.
        let ctx = runner.create_tool_context("tc-e4", Some(CancellationToken::new()));
        let non_utf8 = (def.execute)("tc-e4".into(), json!({"path": "gbk.log"}), None, None, ctx)
            .await
            .unwrap();
        assert_eq!(non_utf8.details["encodingDegraded"], true);

        // Corrupt PNG does not attach garbage image; returns degraded single text block.
        let ctx = runner.create_tool_context("tc-e5", Some(CancellationToken::new()));
        let corrupt = (def.execute)(
            "tc-e5".into(),
            json!({"path": "broken.png"}),
            None,
            None,
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(corrupt.content.len(), 1);
        assert_eq!(corrupt.details["imageAttached"], false);
        assert_eq!(corrupt.details["degraded"], true);

        let _ = fs::remove_dir_all(&root);
    }

    fn encode_utf16_le(text: &str, with_bom: bool) -> Vec<u8> {
        let mut out = if with_bom {
            vec![0xFF, 0xFE]
        } else {
            Vec::new()
        };
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    fn encode_utf16_be(text: &str, with_bom: bool) -> Vec<u8> {
        let mut out = if with_bom {
            vec![0xFE, 0xFF]
        } else {
            Vec::new()
        };
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_be_bytes());
        }
        out
    }

    #[test]
    fn utf16_stream_preserves_split_units_across_interrupted_reads_and_flushes_eof() {
        struct ByteReader<'a> {
            bytes: &'a [u8],
            interrupt: bool,
        }
        impl Read for ByteReader<'_> {
            fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                self.interrupt = !self.interrupt;
                if self.interrupt {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let Some((&b, rest)) = self.bytes.split_first() else {
                    return Ok(0);
                };
                dst[0] = b;
                self.bytes = rest;
                Ok(1)
            }
        }
        for (encoding, mut bytes) in [
            (TextEncoding::Utf16Le, encode_utf16_le("中🚀\n", false)),
            (TextEncoding::Utf16Be, encode_utf16_be("中🚀\n", false)),
        ] {
            bytes.push(0xFF);
            let replaced = Arc::new(AtomicBool::new(false));
            let mut reader = Utf16ToUtf8Reader::new(
                ByteReader {
                    bytes: &bytes,
                    interrupt: false,
                },
                encoding,
                replaced.clone(),
            );
            let mut out = String::new();
            reader.read_to_string(&mut out).unwrap();
            assert_eq!(out, "中🚀\n\u{fffd}");
            assert!(replaced.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn utf16_probe_rejects_utf32_and_detects_bomless_be() {
        for bom in [[0xFF, 0xFE, 0, 0], [0, 0, 0xFE, 0xFF]] {
            assert!(detect_text_encoding(&bom).is_err());
        }
        assert!(matches!(
            detect_text_encoding(&encode_utf16_be("ab中é", false)),
            Ok((TextEncoding::Utf16Be, 0))
        ));
        assert!(detect_text_encoding(&[b'A', 0, b'B', 0, 1, 0]).is_err());
    }

    #[test]
    fn utf16_pagination_still_rejects_nul_after_the_requested_page() {
        let text = format!("first\n{}\0", "中".repeat(9000));
        let bytes = encode_utf16_le(&text, false);
        let reader = Utf16ToUtf8Reader::new(&bytes[..], TextEncoding::Utf16Le, Arc::default());
        assert!(
            scan_text_bounded(
                BufReader::new(reader),
                0,
                Some(1),
                10,
                100,
                &CancellationToken::new()
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn read_supports_utf16_le_be_with_or_without_bom_and_pagination() {
        let root = std::env::temp_dir().join(format!("cst-read-utf16-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("app")).unwrap();

        fs::write(
            root.join("reg_le_bom.reg"),
            encode_utf16_le(
                "Windows Registry Editor Version 5.00\n\"Item\"=\"中文测试 🚀\"\nLine3",
                true,
            ),
        )
        .unwrap();
        fs::write(
            root.join("be_bom.log"),
            encode_utf16_be("HEADER=OK\n内容=支持大端 UTF-16BE", true),
        )
        .unwrap();
        fs::write(
            root.join("le_nobom.log"),
            encode_utf16_le("Key=Value\nStatus=无BOM中文", false),
        )
        .unwrap();
        fs::write(root.join("empty_bom.txt"), [0xFF, 0xFE]).unwrap();
        fs::write(
            root.join("utf16_bin_nul.dat"),
            [0xFF, 0xFE, b'A', 0x00, 0x00, 0x00, b'B', 0x00],
        )
        .unwrap();
        // UTF-16LE BOM + valid char + unpaired high surrogate 0xD800
        fs::write(
            root.join("utf16_bad_surrogate.txt"),
            [0xFF, 0xFE, b'o', 0x00, b'k', 0x00, 0x00, 0xD8],
        )
        .unwrap();

        // Large > 16 KiB UTF-16LE file crossing raw 8 KiB chunk boundaries with surrogate pairs
        let mut large_text = String::new();
        for idx in 1..=300 {
            large_text.push_str(&format!("row-{idx:03}: 诊断日志条目 🚀\n"));
        }
        fs::write(
            root.join("large_utf16.log"),
            encode_utf16_le(&large_text, true),
        )
        .unwrap();

        let guard = PathGuard::new(&root).unwrap();
        let def = definition(&root, guard);
        let runner = make_runner(&root);

        let le = (def.execute)(
            "t-le".into(),
            json!({"path": "reg_le_bom.reg"}),
            None,
            None,
            runner.create_tool_context("t-le", Some(CancellationToken::new())),
        )
        .await
        .unwrap();
        assert_eq!(le.details["encoding"], "utf-16le");
        assert_eq!(le.details["totalLines"], 3);
        assert!(le.details["encodingDegraded"].is_null());
        assert_eq!(
            le.details["content"],
            "Windows Registry Editor Version 5.00\n\"Item\"=\"中文测试 🚀\"\nLine3"
        );

        let be = (def.execute)(
            "t-be".into(),
            json!({"path": "be_bom.log"}),
            None,
            None,
            runner.create_tool_context("t-be", Some(CancellationToken::new())),
        )
        .await
        .unwrap();
        assert_eq!(be.details["encoding"], "utf-16be");
        assert_eq!(be.details["content"], "HEADER=OK\n内容=支持大端 UTF-16BE");

        let nobom = (def.execute)(
            "t-nobom".into(),
            json!({"path": "le_nobom.log"}),
            None,
            None,
            runner.create_tool_context("t-nobom", Some(CancellationToken::new())),
        )
        .await
        .unwrap();
        assert_eq!(nobom.details["encoding"], "utf-16le");
        assert_eq!(nobom.details["content"], "Key=Value\nStatus=无BOM中文");

        let empty_bom = (def.execute)(
            "t-eb".into(),
            json!({"path": "empty_bom.txt"}),
            None,
            None,
            runner.create_tool_context("t-eb", Some(CancellationToken::new())),
        )
        .await
        .unwrap();
        assert_eq!(empty_bom.details["encoding"], "utf-16le");
        assert_eq!(empty_bom.details["totalLines"], 0);
        assert_eq!(empty_bom.details["content"], "");

        // Embedded U+0000 inside UTF-16 is rejected as binary NUL.
        assert!(
            (def.execute)(
                "t-nul".into(),
                json!({"path": "utf16_bin_nul.dat"}),
                None,
                None,
                runner.create_tool_context("t-nul", Some(CancellationToken::new())),
            )
            .await
            .is_err()
        );

        let bad = (def.execute)(
            "t-bad".into(),
            json!({"path": "utf16_bad_surrogate.txt"}),
            None,
            None,
            runner.create_tool_context("t-bad", Some(CancellationToken::new())),
        )
        .await
        .unwrap();
        assert_eq!(bad.details["encodingDegraded"], true);
        assert!(bad.details["content"].as_str().unwrap().starts_with("ok"));

        let page2 = (def.execute)(
            "t-page".into(),
            json!({"path": "large_utf16.log", "offset": 200, "limit": 5}),
            None,
            None,
            runner.create_tool_context("t-page", Some(CancellationToken::new())),
        )
        .await
        .unwrap();
        assert_eq!(page2.details["totalLines"], 301);
        assert_eq!(page2.details["outputLines"], 5);
        assert_eq!(page2.details["nextOffset"], 205);
        assert!(
            page2.details["content"]
                .as_str()
                .unwrap()
                .contains("row-200: 诊断日志条目 🚀")
        );

        let _ = fs::remove_dir_all(&root);
    }
}
