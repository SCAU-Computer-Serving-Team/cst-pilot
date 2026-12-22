mod audio;
mod engine;
mod postprocess;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};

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
    streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_final: Option<bool>,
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
    segments: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl WorkerResponse {
    fn ok(id: String) -> Self {
        Self {
            id,
            ok: true,
            pong: None,
            streaming: None,
            is_final: None,
            text: None,
            raw_text: None,
            speech_detected: None,
            duration_ms: None,
            decode_ms: None,
            segments: None,
            error_kind: None,
            error: None,
        }
    }

    fn err(id: String, error_kind: &'static str, msg: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            pong: None,
            streaming: None,
            is_final: None,
            text: None,
            raw_text: None,
            speech_detected: None,
            duration_ms: None,
            decode_ms: None,
            segments: None,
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

fn handle_request(
    eng: &mut dyn engine::SttEngine,
    resampler: &mut audio::StreamResampler,
    req: WorkerRequest,
) -> (WorkerResponse, bool) {
    match req.cmd.as_str() {
        "ping" => {
            let mut resp = WorkerResponse::ok(req.id);
            resp.pong = Some(true);
            resp.streaming = Some(eng.supports_streaming());
            (resp, false)
        }
        "shutdown" => (WorkerResponse::ok(req.id), true),
        "stream_start" => match eng.stream_start() {
            Ok(()) => {
                *resampler = audio::StreamResampler::default();
                let mut resp = WorkerResponse::ok(req.id);
                resp.streaming = Some(eng.supports_streaming());
                (resp, false)
            }
            Err(msg) => (WorkerResponse::err(req.id, "engine_error", msg), false),
        },
        "stream_chunk" => {
            let samples =
                match resampler.decode(req.pcm16_base64.as_deref(), req.sample_rate, false) {
                    Ok(s) => s,
                    Err(msg) => return (WorkerResponse::err(req.id, "invalid_input", msg), false),
                };
            match eng.stream_chunk(&samples) {
                Ok(res) => {
                    let mut resp = WorkerResponse::ok(req.id);
                    resp.is_final = Some(false);
                    resp.text = Some(res.text);
                    resp.raw_text = Some(res.raw_text);
                    (resp, false)
                }
                Err(msg) => (WorkerResponse::err(req.id, "invalid_input", msg), false),
            }
        }
        "stream_finish" => {
            let tail = match std::mem::take(resampler).decode(
                req.pcm16_base64.as_deref(),
                req.sample_rate,
                true,
            ) {
                Ok(s) => s,
                Err(msg) => {
                    eng.stream_cancel();
                    return (WorkerResponse::err(req.id, "invalid_input", msg), false);
                }
            };
            match eng.stream_finish(&tail) {
                Ok(res) => {
                    let mut resp = WorkerResponse::ok(req.id);
                    resp.is_final = Some(true);
                    resp.text = Some(res.text);
                    resp.raw_text = Some(res.raw_text);
                    resp.speech_detected = Some(res.speech_detected);
                    resp.duration_ms = Some(res.duration_ms);
                    resp.decode_ms = Some(res.decode_ms);
                    if !res.segments.is_empty() {
                        resp.segments = Some(res.segments);
                    }
                    (resp, false)
                }
                Err(msg) => (WorkerResponse::err(req.id, "invalid_input", msg), false),
            }
        }
        "stream_cancel" => {
            eng.stream_cancel();
            *resampler = audio::StreamResampler::default();
            (WorkerResponse::ok(req.id), false)
        }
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
                Ok(res) => {
                    let mut resp = WorkerResponse::ok(req.id);
                    resp.is_final = Some(true);
                    resp.text = Some(res.text);
                    resp.raw_text = Some(res.raw_text);
                    resp.speech_detected = Some(res.speech_detected);
                    resp.duration_ms = Some(res.duration_ms);
                    resp.decode_ms = Some(res.decode_ms);
                    if !res.segments.is_empty() {
                        resp.segments = Some(res.segments);
                    }
                    (resp, false)
                }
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
        "streaming": eng.supports_streaming(),
        "loadMs": load_ms,
    });
    if write_json_line(&mut stdout, &ready_payload).is_err() {
        std::process::exit(1);
    }
    if args.self_check {
        return;
    }

    let mut resampler = audio::StreamResampler::default();
    let stdin = io::stdin().lock();
    for line in stdin.lines() {
        let Ok(line) = line else {
            break;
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
        let (resp, should_exit) = handle_request(eng.as_mut(), &mut resampler, req);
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

    #[test]
    fn mock_worker_handles_ping_silence_speech_and_shutdown() {
        let mut resampler = audio::StreamResampler::default();
        let mut eng = engine::MockEngine::new("test-model");

        let (ping_resp, exit) = handle_request(
            &mut eng,
            &mut resampler,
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
            &mut resampler,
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
            &mut resampler,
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
            &mut resampler,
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
            &mut resampler,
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

    #[test]
    fn invalid_finish_releases_the_stream() {
        let mut resampler = audio::StreamResampler::default();
        let mut eng = engine::MockEngine::new("test-stream");
        let request = |cmd: &str| WorkerRequest {
            id: "test".into(),
            cmd: cmd.into(),
            sample_rate: Some(16_000),
            pcm16_base64: Some(STANDARD.encode([0])),
            wav_base64: None,
        };
        assert!(
            handle_request(&mut eng, &mut resampler, request("stream_start"))
                .0
                .ok
        );
        assert!(
            !handle_request(&mut eng, &mut resampler, request("stream_finish"))
                .0
                .ok
        );
        assert!(engine::SttEngine::stream_chunk(&mut eng, &[1.0]).is_err());
    }

    #[test]
    fn mock_worker_handles_streaming_lifecycle_and_cancel() {
        let mut resampler = audio::StreamResampler::default();
        let mut eng = engine::MockEngine::new("test-stream");
        let (st, _) = handle_request(
            &mut eng,
            &mut resampler,
            WorkerRequest {
                id: "s1".into(),
                cmd: "stream_start".into(),
                sample_rate: None,
                pcm16_base64: None,
                wav_base64: None,
            },
        );
        assert!(st.ok && st.streaming == Some(true));

        let loud_pcm: Vec<u8> = (0..3200)
            .flat_map(|i| (((i % 32) as i16) * 500).to_le_bytes())
            .collect();
        let (ch, _) = handle_request(
            &mut eng,
            &mut resampler,
            WorkerRequest {
                id: "s2".into(),
                cmd: "stream_chunk".into(),
                sample_rate: Some(16_000),
                pcm16_base64: Some(STANDARD.encode(&loud_pcm)),
                wav_base64: None,
            },
        );
        assert!(ch.ok && ch.is_final == Some(false));
        assert!(ch.text.as_deref().unwrap_or("").contains("200ms"));

        let (fin, _) = handle_request(
            &mut eng,
            &mut resampler,
            WorkerRequest {
                id: "s3".into(),
                cmd: "stream_finish".into(),
                sample_rate: Some(16_000),
                pcm16_base64: Some(STANDARD.encode(&loud_pcm)),
                wav_base64: None,
            },
        );
        assert!(fin.ok && fin.is_final == Some(true) && fin.speech_detected == Some(true));
        assert_eq!(fin.duration_ms, Some(400));
        assert_eq!(fin.segments, Some(vec![fin.text.clone().unwrap()]));
        assert_eq!(
            serde_json::to_value(&fin).unwrap()["segments"][0],
            fin.text.unwrap()
        );

        let (st2, _) = handle_request(
            &mut eng,
            &mut resampler,
            WorkerRequest {
                id: "s4".into(),
                cmd: "stream_start".into(),
                sample_rate: None,
                pcm16_base64: None,
                wav_base64: None,
            },
        );
        assert!(st2.ok);
        let (can, _) = handle_request(
            &mut eng,
            &mut resampler,
            WorkerRequest {
                id: "s5".into(),
                cmd: "stream_cancel".into(),
                sample_rate: None,
                pcm16_base64: None,
                wav_base64: None,
            },
        );
        assert!(can.ok);
    }
}
