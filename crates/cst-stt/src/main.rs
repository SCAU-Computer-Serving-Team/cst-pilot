mod audio;
mod engine;
mod postprocess;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Hard ceiling for a single newline-delimited JSON request frame (18 MiB covers 12 MiB audio
/// base64-encoded to ~16 MiB plus JSON envelope).
const MAX_REQUEST_LINE_BYTES: usize = 18 * 1024 * 1024;
const MAX_ID_BYTES: usize = 128;
const MAX_CMD_BYTES: usize = 32;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerRequest {
    id: String,
    cmd: String,
    #[serde(default)]
    sample_rate: Option<u32>,
    #[serde(default)]
    pcm16_base64: Option<String>,
    #[serde(default)]
    wav_base64: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkerResponse {
    id: String,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pong: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speech_detected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decode_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl WorkerResponse {
    fn err(id: String, error_kind: &'static str, msg: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            pong: None,
            text: None,
            raw_text: None,
            speech_detected: None,
            duration_ms: None,
            decode_ms: None,
            error_kind: Some(error_kind),
            error: Some(msg.into()),
        }
    }
}

struct CliArgs {
    model_dir: PathBuf,
    threads: i32,
    self_check: bool,
    mock: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut model_dir: Option<PathBuf> = None;
    let default_threads = std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 4) as i32)
        .unwrap_or(4);
    let mut threads = default_threads;
    let mut self_check = false;
    let mut mock = false;

    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--model-dir" => {
                let val = iter.next().ok_or("缺少 --model-dir 参数值。")?;
                model_dir = Some(PathBuf::from(val));
            }
            "--threads" => {
                let val = iter.next().ok_or("缺少 --threads 参数值。")?;
                threads = val
                    .parse::<i32>()
                    .map_err(|_| "--threads 必须为正整数。")?
                    .clamp(1, 8);
            }
            "--self-check" => self_check = true,
            "--mock" => mock = true,
            other => return Err(format!("不支持的命令行参数：{other}")),
        }
    }

    let model_dir = match model_dir {
        Some(dir) => dir,
        None => std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(".")),
    };

    Ok(CliArgs {
        model_dir,
        threads,
        self_check,
        mock,
    })
}

fn write_json_line(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let line =
        serde_json::to_string(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

enum BoundedLine {
    Eof,
    Line(String),
    TooLong,
}

/// Reads at most `max_bytes` until `\n` without allocating unbounded memory; if a frame exceeds
/// `max_bytes`, drains bytes until the next `\n` (or EOF) and reports `BoundedLine::TooLong`.
fn read_bounded_line(reader: &mut impl BufRead, max_bytes: usize) -> io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if oversized {
                return Ok(BoundedLine::TooLong);
            }
            if buf.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            let text = String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(BoundedLine::Line(text));
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if !oversized && buf.len().saturating_add(take) <= max_bytes {
                buf.extend_from_slice(&available[..take]);
            } else {
                oversized = true;
            }
            reader.consume(take);
            if oversized {
                return Ok(BoundedLine::TooLong);
            }
            let text = String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(BoundedLine::Line(text));
        }
        let avail_len = available.len();
        if !oversized && buf.len().saturating_add(avail_len) <= max_bytes {
            buf.extend_from_slice(available);
        } else {
            oversized = true;
            buf.clear();
        }
        reader.consume(avail_len);
    }
}

fn handle_request(eng: &mut dyn engine::SttEngine, req: WorkerRequest) -> (WorkerResponse, bool) {
    if req.id.len() > MAX_ID_BYTES || req.cmd.len() > MAX_CMD_BYTES {
        return (
            WorkerResponse::err(
                req.id.chars().take(64).collect(),
                "invalid_input",
                "请求标识或指令字段超出长度上限。",
            ),
            false,
        );
    }
    match req.cmd.as_str() {
        "ping" => (
            WorkerResponse {
                id: req.id,
                ok: true,
                pong: Some(true),
                text: None,
                raw_text: None,
                speech_detected: None,
                duration_ms: None,
                decode_ms: None,
                error_kind: None,
                error: None,
            },
            false,
        ),
        "shutdown" => (
            WorkerResponse {
                id: req.id,
                ok: true,
                pong: None,
                text: None,
                raw_text: None,
                speech_detected: None,
                duration_ms: None,
                decode_ms: None,
                error_kind: None,
                error: None,
            },
            true,
        ),
        "transcribe" => {
            let decoded = match audio::decode_audio_to_16k_mono(
                req.pcm16_base64.as_deref(),
                req.wav_base64.as_deref(),
                req.sample_rate,
            ) {
                Ok(d) => d,
                Err(msg) => return (WorkerResponse::err(req.id, "invalid_input", msg), false),
            };
            match eng.transcribe(&decoded) {
                Ok(res) => (
                    WorkerResponse {
                        id: req.id,
                        ok: true,
                        pong: None,
                        text: Some(res.text),
                        raw_text: Some(res.raw_text),
                        speech_detected: Some(res.speech_detected),
                        duration_ms: Some(res.duration_ms),
                        decode_ms: Some(res.decode_ms),
                        error_kind: None,
                        error: None,
                    },
                    false,
                ),
                Err(msg) => (WorkerResponse::err(req.id, "engine_error", msg), false),
            }
        }
        other => (
            WorkerResponse::err(req.id, "invalid_input", format!("不支持的指令：{other}")),
            false,
        ),
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };

    let t0 = Instant::now();
    let mut eng = match engine::create_engine(&args.model_dir, args.threads, args.mock) {
        Ok(e) => e,
        Err(msg) => {
            let mut stdout = io::stdout().lock();
            let _ = write_json_line(
                &mut stdout,
                &serde_json::json!({
                    "type": "error",
                    "error": msg,
                }),
            );
            std::process::exit(1);
        }
    };
    let load_ms = t0.elapsed().as_millis() as u64;

    let mut stdout = io::stdout().lock();
    let ready_payload = serde_json::json!({
        "type": "ready",
        "engine": eng.engine_name(),
        "model": eng.model_name(),
        "loadMs": load_ms,
    });
    if write_json_line(&mut stdout, &ready_payload).is_err() {
        std::process::exit(1);
    }
    if args.self_check {
        return;
    }

    let mut stdin = io::stdin().lock();
    loop {
        let line = match read_bounded_line(&mut stdin, MAX_REQUEST_LINE_BYTES) {
            Ok(BoundedLine::Eof) => break,
            Ok(BoundedLine::TooLong) => {
                if write_json_line(
                    &mut stdout,
                    &WorkerResponse::err(
                        String::new(),
                        "invalid_input",
                        "单条请求长度超出安全上限。",
                    ),
                )
                .is_err()
                {
                    break;
                }
                continue;
            }
            Ok(BoundedLine::Line(s)) => s,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: WorkerRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(_) => {
                if write_json_line(
                    &mut stdout,
                    &WorkerResponse::err(String::new(), "invalid_input", "请求 JSON 格式无效。"),
                )
                .is_err()
                {
                    break;
                }
                continue;
            }
        };
        let (resp, should_exit) = handle_request(eng.as_mut(), req);
        if write_json_line(&mut stdout, &resp).is_err() {
            break;
        }
        if should_exit {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::io::Cursor;

    #[test]
    fn bounded_line_reader_rejects_oversized_frame_and_recovers() {
        let input = b"12345678901234567890\nok\n";
        let mut cursor = Cursor::new(&input[..]);
        assert!(matches!(
            read_bounded_line(&mut cursor, 10).unwrap(),
            BoundedLine::TooLong
        ));
        let next = read_bounded_line(&mut cursor, 10).unwrap();
        match next {
            BoundedLine::Line(s) => assert_eq!(s.trim(), "ok"),
            _ => panic!("expected next line to recover cleanly"),
        }
    }

    #[test]
    fn mock_worker_handles_ping_silence_speech_and_shutdown() {
        let mut eng = engine::MockEngine::new("test-model");

        let (ping_resp, exit) = handle_request(
            &mut eng,
            WorkerRequest {
                id: "1".into(),
                cmd: "ping".into(),
                sample_rate: None,
                pcm16_base64: None,
                wav_base64: None,
            },
        );
        assert!(ping_resp.ok && ping_resp.pong == Some(true) && !exit);

        let silent_pcm = vec![0u8; 3200];
        let (sil_resp, _) = handle_request(
            &mut eng,
            WorkerRequest {
                id: "2".into(),
                cmd: "transcribe".into(),
                sample_rate: Some(16_000),
                pcm16_base64: Some(STANDARD.encode(silent_pcm)),
                wav_base64: None,
            },
        );
        assert!(sil_resp.ok);
        assert_eq!(sil_resp.speech_detected, Some(false));
        assert_eq!(sil_resp.text.as_deref(), Some(""));

        let loud_pcm: Vec<u8> = (0..1600)
            .flat_map(|i| (((i % 32) as i16) * 500).to_le_bytes())
            .collect();
        let (sp_resp, _) = handle_request(
            &mut eng,
            WorkerRequest {
                id: "3".into(),
                cmd: "transcribe".into(),
                sample_rate: Some(16_000),
                pcm16_base64: Some(STANDARD.encode(loud_pcm)),
                wav_base64: None,
            },
        );
        assert!(sp_resp.ok);
        assert_eq!(sp_resp.speech_detected, Some(true));
        assert!(sp_resp.text.as_deref().unwrap_or("").contains("100ms"));

        let (bad_resp, _) = handle_request(
            &mut eng,
            WorkerRequest {
                id: "bad".into(),
                cmd: "transcribe".into(),
                sample_rate: Some(1000),
                pcm16_base64: Some(STANDARD.encode([0u8; 4])),
                wav_base64: None,
            },
        );
        assert!(!bad_resp.ok);
        assert_eq!(bad_resp.error_kind, Some("invalid_input"));

        let (sd_resp, exit) = handle_request(
            &mut eng,
            WorkerRequest {
                id: "4".into(),
                cmd: "shutdown".into(),
                sample_rate: None,
                pcm16_base64: None,
                wav_base64: None,
            },
        );
        assert!(sd_resp.ok && exit);
    }
}
