use std::path::Path;
use std::time::Instant;

use crate::audio::DecodedAudio;

#[derive(Debug, Clone)]
pub struct TranscribeResult {
    pub text: String,
    pub raw_text: String,
    pub speech_detected: bool,
    pub duration_ms: u64,
    pub decode_ms: u64,
}

pub trait SttEngine: Send {
    fn engine_name(&self) -> &'static str;
    fn model_name(&self) -> &str;
    fn transcribe(&mut self, audio: &DecodedAudio) -> Result<TranscribeResult, String>;
}

/// Deterministic mock engine used in hermetic integration tests (`--mock`).
pub struct MockEngine {
    model_name: String,
}

impl MockEngine {
    pub fn new(model_name: impl Into<String>) -> Self {
        Self {
            model_name: model_name.into(),
        }
    }
}

impl SttEngine for MockEngine {
    fn engine_name(&self) -> &'static str {
        "mock"
    }

    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn transcribe(&mut self, audio: &DecodedAudio) -> Result<TranscribeResult, String> {
        let started = Instant::now();
        let peak = audio
            .samples_16k
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()));
        if audio.samples_16k.is_empty() || peak < 0.005 {
            return Ok(TranscribeResult {
                text: String::new(),
                raw_text: String::new(),
                speech_detected: false,
                duration_ms: audio.duration_ms,
                decode_ms: started.elapsed().as_millis() as u64,
            });
        }
        let raw = format!("模拟语音转写（{}ms）", audio.duration_ms);
        let text = crate::postprocess::clean_transcript(&raw);
        Ok(TranscribeResult {
            text,
            raw_text: raw,
            speech_detected: true,
            duration_ms: audio.duration_ms,
            decode_ms: started.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(feature = "sherpa")]
struct ExclusiveTempDir(Option<std::path::PathBuf>);

#[cfg(feature = "sherpa")]
impl ExclusiveTempDir {
    fn create() -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static SEQ: AtomicU64 = AtomicU64::new(1);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..16 {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("cst-stt-{pid}-{stamp:x}-{seq}"));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(Some(dir))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("无法创建临时识别工作目录：{e}")),
            }
        }
        Err("无法分配独占临时识别工作目录。".into())
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("temp dir initialized")
    }
}

#[cfg(feature = "sherpa")]
impl Drop for ExclusiveTempDir {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[cfg(feature = "sherpa")]
pub struct SherpaEngine {
    recognizer: sherpa_onnx::OfflineRecognizer,
    vad: sherpa_onnx::VoiceActivityDetector,
    model_name: String,
    _temp_dir: Option<ExclusiveTempDir>,
}

#[cfg(feature = "sherpa")]
impl SherpaEngine {
    pub fn load(model_dir: &Path, threads: i32) -> Result<Self, String> {
        use sherpa_onnx::{
            OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
            SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
        };

        let model_sub = if model_dir.join("model").is_dir() {
            model_dir.join("model")
        } else {
            model_dir.to_path_buf()
        };

        let encoder = find_first_matching(&model_sub, "encoder", ".onnx")
            .ok_or("语音包缺少 encoder 模型文件。")?;
        let decoder = find_first_matching(&model_sub, "decoder", ".onnx")
            .ok_or("语音包缺少 decoder 模型文件。")?;
        let joiner = find_first_matching(&model_sub, "joiner", ".onnx")
            .ok_or("语音包缺少 joiner 模型文件。")?;
        let tokens = model_sub.join("tokens.txt");
        if !tokens.is_file() {
            return Err("语音包缺少 tokens.txt 词表文件。".into());
        }

        // Require and initialize Silero VAD up front so `--self-check` catches missing/corrupt VAD.
        let vad_candidates = [
            model_dir.join("vad").join("silero_vad.onnx"),
            model_dir.join("silero_vad.onnx"),
        ];
        let vad_model_path = vad_candidates
            .into_iter()
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or("语音包缺少静音检测模型 silero_vad.onnx。")?;

        let vad_cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(vad_model_path),
                threshold: 0.45,
                min_silence_duration: 0.35,
                min_speech_duration: 0.15,
                window_size: 512,
                max_speech_duration: 30.0,
            },
            sample_rate: crate::audio::TARGET_SAMPLE_RATE as i32,
            num_threads: 1,
            provider: Some("cpu".to_owned()),
            ..VadModelConfig::default()
        };
        let vad = VoiceActivityDetector::create(&vad_cfg, 180.0)
            .ok_or("静音检测模型 silero_vad.onnx 初始化失败。")?;

        let mut cfg = OfflineRecognizerConfig::default();
        cfg.model_config.transducer = OfflineTransducerModelConfig {
            encoder: Some(encoder.to_string_lossy().into_owned()),
            decoder: Some(decoder.to_string_lossy().into_owned()),
            joiner: Some(joiner.to_string_lossy().into_owned()),
        };
        cfg.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
        cfg.model_config.num_threads = threads.clamp(1, 8);
        cfg.model_config.provider = Some("cpu".to_owned());

        // Prepare vocab-validated hotwords in an exclusive temp directory cleaned up on Drop.
        let mut temp_dir: Option<ExclusiveTempDir> = None;
        let tokens_text = std::fs::read_to_string(&tokens).unwrap_or_default();
        let vocab_path = if model_sub.join("bpe.vocab").is_file() {
            Some(model_sub.join("bpe.vocab"))
        } else if !tokens_text.is_empty() {
            let td = ExclusiveTempDir::create()?;
            let gen_path = td.path().join("bpe.vocab");
            let vocab_content = crate::postprocess::generate_vocab_from_tokens(&tokens_text);
            std::fs::write(&gen_path, vocab_content)
                .map_err(|e| format!("写入临时词表失败：{e}"))?;
            temp_dir = Some(td);
            Some(gen_path)
        } else {
            None
        };

        let raw_hotwords = [
            model_dir.join("hotwords.txt"),
            model_sub.join("hotwords.txt"),
        ]
        .into_iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_else(|| crate::postprocess::DEFAULT_IT_HOTWORDS.to_owned());

        let mut configured_beam = false;
        if let Some(ref vp) = vocab_path
            && let Ok(vocab_text) = std::fs::read_to_string(vp)
        {
            let filtered = crate::postprocess::filter_hotwords_by_vocab(&raw_hotwords, &vocab_text);
            if !filtered.is_empty() {
                if temp_dir.is_none() {
                    temp_dir = Some(ExclusiveTempDir::create()?);
                }
                let hw_path = temp_dir
                    .as_ref()
                    .expect("temp dir created")
                    .path()
                    .join("hotwords.filtered.txt");
                if std::fs::write(&hw_path, filtered).is_ok() {
                    cfg.decoding_method = Some("modified_beam_search".to_owned());
                    cfg.max_active_paths = 4;
                    // X-ASR-zh-en stores CJK tokens with SentencePiece `▁` prefix (`▁的`), requiring pure `bpe` mode.
                    let modeling_unit = if tokens_text.contains("▁的") {
                        "bpe"
                    } else {
                        "cjkchar+bpe"
                    };
                    cfg.model_config.modeling_unit = Some(modeling_unit.to_owned());
                    cfg.model_config.bpe_vocab = Some(vp.to_string_lossy().into_owned());
                    cfg.hotwords_file = Some(hw_path.to_string_lossy().into_owned());
                    cfg.hotwords_score = 1.5;
                    configured_beam = true;
                }
            }
        }
        if !configured_beam {
            cfg.decoding_method = Some("greedy_search".to_owned());
        }

        let recognizer = OfflineRecognizer::create(&cfg)
            .or_else(|| {
                let mut fallback = cfg;
                fallback.decoding_method = Some("greedy_search".to_owned());
                fallback.hotwords_file = None;
                fallback.model_config.bpe_vocab = None;
                fallback.model_config.modeling_unit = None;
                OfflineRecognizer::create(&fallback)
            })
            .ok_or("离线语音识别模型初始化失败。")?;

        Ok(Self {
            recognizer,
            vad,
            model_name: "x-asr-zh-en-int8".to_owned(),
            _temp_dir: temp_dir,
        })
    }

    fn run_vad(&mut self, samples: &[f32]) -> Vec<f32> {
        self.vad.reset();
        let win = 512usize;
        let mut i = 0;
        while i < samples.len() {
            let end = (i + win).min(samples.len());
            if end - i == win {
                self.vad.accept_waveform(&samples[i..end]);
            } else {
                let mut padded = vec![0.0f32; win];
                padded[..end - i].copy_from_slice(&samples[i..end]);
                self.vad.accept_waveform(&padded);
            }
            i += win;
        }
        self.vad.flush();
        let mut speech = Vec::new();
        while let Some(seg) = self.vad.front() {
            speech.extend_from_slice(seg.samples());
            self.vad.pop();
        }
        self.vad.clear();
        speech
    }
}

#[cfg(all(test, feature = "sherpa"))]
#[test]
#[ignore = "requires CST_TEST_STT_MODEL_DIR and a speech WAV in CST_TEST_STT_WAV"]
fn reused_detector_starts_each_recording_in_silence() {
    let model = std::env::var_os("CST_TEST_STT_MODEL_DIR").unwrap();
    let wav = std::fs::read(std::env::var_os("CST_TEST_STT_WAV").unwrap()).unwrap();
    let (samples, rate) = crate::audio::parse_wav_mono(&wav).unwrap();
    let samples = crate::audio::resample_linear(&samples, rate, crate::audio::TARGET_SAMPLE_RATE);
    let mut engine = SherpaEngine::load(Path::new(&model), 1).unwrap();
    for chunk in samples.as_chunks::<512>().0 {
        engine.vad.accept_waveform(chunk);
        if engine.vad.detected() {
            break;
        }
    }
    assert!(engine.vad.detected(), "fixture must contain speech");
    engine.vad.flush();
    assert!(engine.run_vad(&[0.0; 4096]).is_empty());
    assert!(!engine.vad.detected());
}

#[cfg(feature = "sherpa")]
impl SttEngine for SherpaEngine {
    fn engine_name(&self) -> &'static str {
        "sherpa-onnx"
    }

    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn transcribe(&mut self, audio: &DecodedAudio) -> Result<TranscribeResult, String> {
        let started = Instant::now();
        if audio.samples_16k.is_empty() {
            return Ok(TranscribeResult {
                text: String::new(),
                raw_text: String::new(),
                speech_detected: false,
                duration_ms: 0,
                decode_ms: 0,
            });
        }

        let speech_buf = self.run_vad(&audio.samples_16k);
        if speech_buf.is_empty() {
            return Ok(TranscribeResult {
                text: String::new(),
                raw_text: String::new(),
                speech_detected: false,
                duration_ms: audio.duration_ms,
                decode_ms: started.elapsed().as_millis() as u64,
            });
        }

        let stream = self.recognizer.create_stream();
        stream.accept_waveform(crate::audio::TARGET_SAMPLE_RATE as i32, &speech_buf);
        self.recognizer.decode(&stream);
        let raw_text = stream
            .get_result()
            .map(|r| r.text.trim().to_owned())
            .unwrap_or_default();
        let text = crate::postprocess::clean_transcript(&raw_text);
        Ok(TranscribeResult {
            speech_detected: !text.is_empty(),
            text,
            raw_text,
            duration_ms: audio.duration_ms,
            decode_ms: started.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(feature = "sherpa")]
fn find_first_matching(dir: &Path, prefix: &str, suffix: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut matches: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
        })
        .collect();
    matches.sort();
    // Prefer int8 quantized model when both fp32 and int8 exist.
    matches
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains("int8"))
        })
        .cloned()
        .or_else(|| matches.into_iter().next())
}

pub fn create_engine(
    model_dir: &Path,
    threads: i32,
    mock: bool,
) -> Result<Box<dyn SttEngine>, String> {
    if mock {
        return Ok(Box::new(MockEngine::new("mock-x-asr-zh-en-int8")));
    }
    #[cfg(feature = "sherpa")]
    {
        Ok(Box::new(SherpaEngine::load(model_dir, threads)?))
    }
    #[cfg(not(feature = "sherpa"))]
    {
        let _ = (model_dir, threads);
        Err("当前 cst-stt 未启用 sherpa 推理特性，请使用 --features sherpa 构建离线语音包。".into())
    }
}
