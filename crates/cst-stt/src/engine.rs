use std::path::Path;
use std::time::Instant;

#[cfg(feature = "sherpa")]
use crate::audio::MAX_AUDIO_DURATION_MS;
use crate::audio::{DecodedAudio, MAX_STREAM_DURATION_MS, TARGET_SAMPLE_RATE};

const MAX_STREAM_SAMPLES_16K: usize =
    (TARGET_SAMPLE_RATE as usize) * (MAX_STREAM_DURATION_MS as usize / 1000);
#[cfg(feature = "sherpa")]
const MAX_OFFLINE_STREAM_SAMPLES_16K: usize =
    (TARGET_SAMPLE_RATE as usize) * (MAX_AUDIO_DURATION_MS as usize / 1000);
/// Low-loss soft segmentation thresholds for long streaming sessions: once a segment exceeds 15 s
/// and encounters >= 360 ms of low-RMS trailing silence (a natural breath pause), commit the
/// segment and reset the online decoder cleanly instead of waiting for a mid-word forced cut.
#[cfg(any(feature = "sherpa", test))]
const SOFT_SEGMENT_MIN_SAMPLES_16K: usize = (TARGET_SAMPLE_RATE as usize) * 15;
#[cfg(any(feature = "sherpa", test))]
const SOFT_SEGMENT_SILENCE_SAMPLES_16K: usize = (TARGET_SAMPLE_RATE as usize) * 360 / 1000;
#[cfg(any(feature = "sherpa", test))]
const SOFT_SEGMENT_SILENCE_RMS: f32 = 0.012;

#[cfg(any(feature = "sherpa", test))]
fn chunk_is_low_energy_silence(samples_16k: &[f32]) -> bool {
    if samples_16k.is_empty() {
        return false;
    }
    let sum_sq: f64 = samples_16k
        .iter()
        .map(|&s| f64::from(s) * f64::from(s))
        .sum();
    let rms = (sum_sq / samples_16k.len() as f64).sqrt() as f32;
    rms < SOFT_SEGMENT_SILENCE_RMS
}

#[cfg(any(feature = "sherpa", test))]
fn advance_soft_segment_state(
    seg_samples: &mut usize,
    seg_silent_samples: &mut usize,
    samples_16k: &[f32],
) -> bool {
    if samples_16k.is_empty() {
        return false;
    }
    *seg_samples = seg_samples.saturating_add(samples_16k.len());
    if chunk_is_low_energy_silence(samples_16k) {
        *seg_silent_samples = seg_silent_samples.saturating_add(samples_16k.len());
    } else {
        *seg_silent_samples = 0;
    }
    *seg_samples >= SOFT_SEGMENT_MIN_SAMPLES_16K
        && *seg_silent_samples >= SOFT_SEGMENT_SILENCE_SAMPLES_16K
}
#[cfg(feature = "sherpa")]
// Leave two 480 ms decode windows for a partial frame and the encoder's right context.
// Padding belongs only to the decoder; duration and the capture limit use real samples.
const STREAM_TAIL_SILENCE_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * 960 / 1000;

#[derive(Debug, Clone)]
pub struct TranscribeResult {
    pub text: String,
    pub raw_text: String,
    pub speech_detected: bool,
    pub duration_ms: u64,
    pub decode_ms: u64,
    pub segments: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct StreamChunkResult {
    pub text: String,
    pub raw_text: String,
}

pub trait SttEngine: Send {
    fn engine_name(&self) -> &'static str;
    fn model_name(&self) -> &str;
    fn supports_streaming(&self) -> bool;
    fn transcribe(&mut self, audio: &DecodedAudio) -> Result<TranscribeResult, String>;
    fn stream_start(&mut self) -> Result<(), String>;
    fn stream_chunk(&mut self, samples_16k: &[f32]) -> Result<StreamChunkResult, String>;
    fn stream_finish(&mut self, tail_samples_16k: &[f32]) -> Result<TranscribeResult, String>;
    fn stream_cancel(&mut self);
}

#[cfg(any(feature = "sherpa", test))]
fn join_stream_segments(committed: &[String], current: &str) -> String {
    let mut parts: Vec<&str> = committed
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let cur = current.trim();
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts.join(" ")
}

struct MockStreamState {
    total_samples: usize,
    peak: f32,
    started: Instant,
}

/// Deterministic mock engine used in hermetic integration tests (`--mock`).
pub struct MockEngine {
    model_name: String,
    active_stream: Option<MockStreamState>,
}

impl MockEngine {
    pub fn new(model_name: impl Into<String>) -> Self {
        Self {
            model_name: model_name.into(),
            active_stream: None,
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

    fn supports_streaming(&self) -> bool {
        true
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
                segments: Vec::new(),
            });
        }
        let raw = format!("模拟语音转写（{}ms）", audio.duration_ms);
        let text = crate::postprocess::clean_transcript(&raw);
        let segments = if !text.is_empty() {
            vec![text.clone()]
        } else {
            Vec::new()
        };
        Ok(TranscribeResult {
            text,
            raw_text: raw,
            speech_detected: true,
            duration_ms: audio.duration_ms,
            decode_ms: started.elapsed().as_millis() as u64,
            segments,
        })
    }

    fn stream_start(&mut self) -> Result<(), String> {
        self.active_stream = Some(MockStreamState {
            total_samples: 0,
            peak: 0.0,
            started: Instant::now(),
        });
        Ok(())
    }

    fn stream_chunk(&mut self, samples_16k: &[f32]) -> Result<StreamChunkResult, String> {
        let Some(st) = self.active_stream.as_mut() else {
            return Err("当前没有进行中的流式识别会话。".into());
        };
        if st.total_samples.saturating_add(samples_16k.len()) > MAX_STREAM_SAMPLES_16K {
            return Err("单次录音时长超过 10 分钟上限。".into());
        }
        for &s in samples_16k {
            st.peak = st.peak.max(s.abs());
        }
        st.total_samples += samples_16k.len();
        if st.peak < 0.005 {
            return Ok(StreamChunkResult {
                text: String::new(),
                raw_text: String::new(),
            });
        }
        let dur_ms = (st.total_samples as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE);
        let raw = format!("模拟语音转写（{dur_ms}ms）");
        let text = crate::postprocess::clean_transcript(&raw);
        Ok(StreamChunkResult {
            text,
            raw_text: raw,
        })
    }

    fn stream_finish(&mut self, tail_samples_16k: &[f32]) -> Result<TranscribeResult, String> {
        let Some(mut st) = self.active_stream.take() else {
            return Err("当前没有进行中的流式识别会话。".into());
        };
        if st.total_samples.saturating_add(tail_samples_16k.len()) > MAX_STREAM_SAMPLES_16K {
            return Err("单次录音时长超过 10 分钟上限。".into());
        }
        for &s in tail_samples_16k {
            st.peak = st.peak.max(s.abs());
        }
        st.total_samples += tail_samples_16k.len();
        let duration_ms = (st.total_samples as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE);
        let decode_ms = st.started.elapsed().as_millis() as u64;
        if st.total_samples == 0 || st.peak < 0.005 {
            return Ok(TranscribeResult {
                text: String::new(),
                raw_text: String::new(),
                speech_detected: false,
                duration_ms,
                decode_ms,
                segments: Vec::new(),
            });
        }
        let raw = format!("模拟语音转写（{duration_ms}ms）");
        let text = crate::postprocess::clean_transcript(&raw);
        let segments = if !text.is_empty() {
            vec![text.clone()]
        } else {
            Vec::new()
        };
        Ok(TranscribeResult {
            text,
            raw_text: raw,
            speech_detected: true,
            duration_ms,
            decode_ms,
            segments,
        })
    }

    fn stream_cancel(&mut self) {
        self.active_stream = None;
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
                Err(_) => return Err("无法准备本地临时识别工作目录。".into()),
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
struct ActiveOnlineStream {
    stream: sherpa_onnx::OnlineStream,
    committed_segments: Vec<String>,
    total_samples: usize,
    seg_samples: usize,
    seg_silent_samples: usize,
    total_decode_ms: u64,
}

#[cfg(feature = "sherpa")]
enum SherpaBackend {
    Streaming {
        recognizer: sherpa_onnx::OnlineRecognizer,
        active: Option<ActiveOnlineStream>,
    },
    Offline {
        recognizer: sherpa_onnx::OfflineRecognizer,
        vad: sherpa_onnx::VoiceActivityDetector,
        buffered_samples: Option<Vec<f32>>,
    },
}

#[cfg(feature = "sherpa")]
pub struct SherpaEngine {
    backend: SherpaBackend,
    model_name: String,
    _temp_dir: Option<ExclusiveTempDir>,
}

#[cfg(any(feature = "sherpa", test))]
fn streaming_model_hint(manifest: &str) -> Option<bool> {
    let outer: serde_json::Value = serde_json::from_str(manifest).ok()?;
    let payload: serde_json::Value = serde_json::from_str(outer.get("payload")?.as_str()?).ok()?;
    let id = payload.get("modelId")?.as_str()?.to_ascii_lowercase();
    Some(id.contains("streaming"))
}

#[cfg(feature = "sherpa")]
fn model_looks_streaming(model_dir: &Path, encoder: &Path) -> bool {
    if let Ok(manifest) = std::fs::read_to_string(model_dir.join("manifest.signed.json"))
        && let Some(streaming) = streaming_model_hint(&manifest)
    {
        return streaming;
    }
    encoder
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains("streaming")
                || lower == "encoder.int8.onnx"
                || lower == "encoder.onnx"
                || lower.contains("chunk")
        })
}

#[cfg(feature = "sherpa")]
struct PreparedHotwords {
    modeling_unit: String,
    bpe_vocab: String,
    hotwords_file: String,
}

#[cfg(feature = "sherpa")]
impl SherpaEngine {
    fn create_online_recognizer(
        encoder: &Path,
        decoder: &Path,
        joiner: &Path,
        tokens: &Path,
        threads: i32,
        hotwords: Option<&PreparedHotwords>,
    ) -> Option<sherpa_onnx::OnlineRecognizer> {
        use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineTransducerModelConfig};

        let mut cfg = OnlineRecognizerConfig::default();
        cfg.model_config.transducer = OnlineTransducerModelConfig {
            encoder: Some(encoder.to_string_lossy().into_owned()),
            decoder: Some(decoder.to_string_lossy().into_owned()),
            joiner: Some(joiner.to_string_lossy().into_owned()),
        };
        cfg.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
        cfg.model_config.num_threads = threads.clamp(1, 8);
        cfg.model_config.provider = Some("cpu".to_owned());
        cfg.enable_endpoint = true;
        cfg.rule1_min_trailing_silence = 2.4;
        cfg.rule2_min_trailing_silence = 1.2;
        cfg.rule3_min_utterance_length = 35.0;

        if let Some(hw) = hotwords {
            cfg.decoding_method = Some("modified_beam_search".to_owned());
            cfg.max_active_paths = 4;
            cfg.model_config.modeling_unit = Some(hw.modeling_unit.clone());
            cfg.model_config.bpe_vocab = Some(hw.bpe_vocab.clone());
            cfg.hotwords_file = Some(hw.hotwords_file.clone());
            cfg.hotwords_score = 1.5;
        } else {
            cfg.decoding_method = Some("greedy_search".to_owned());
        }

        OnlineRecognizer::create(&cfg).or_else(|| {
            let mut fallback = cfg;
            fallback.decoding_method = Some("greedy_search".to_owned());
            fallback.hotwords_file = None;
            fallback.model_config.bpe_vocab = None;
            fallback.model_config.modeling_unit = None;
            OnlineRecognizer::create(&fallback)
        })
    }

    fn create_offline_recognizer(
        encoder: &Path,
        decoder: &Path,
        joiner: &Path,
        tokens: &Path,
        threads: i32,
        hotwords: Option<&PreparedHotwords>,
    ) -> Option<sherpa_onnx::OfflineRecognizer> {
        use sherpa_onnx::{
            OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
        };

        let mut cfg = OfflineRecognizerConfig::default();
        cfg.model_config.transducer = OfflineTransducerModelConfig {
            encoder: Some(encoder.to_string_lossy().into_owned()),
            decoder: Some(decoder.to_string_lossy().into_owned()),
            joiner: Some(joiner.to_string_lossy().into_owned()),
        };
        cfg.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
        cfg.model_config.num_threads = threads.clamp(1, 8);
        cfg.model_config.provider = Some("cpu".to_owned());

        if let Some(hw) = hotwords {
            cfg.decoding_method = Some("modified_beam_search".to_owned());
            cfg.max_active_paths = 4;
            cfg.model_config.modeling_unit = Some(hw.modeling_unit.clone());
            cfg.model_config.bpe_vocab = Some(hw.bpe_vocab.clone());
            cfg.hotwords_file = Some(hw.hotwords_file.clone());
            cfg.hotwords_score = 1.5;
        } else {
            cfg.decoding_method = Some("greedy_search".to_owned());
        }

        OfflineRecognizer::create(&cfg).or_else(|| {
            let mut fallback = cfg;
            fallback.decoding_method = Some("greedy_search".to_owned());
            fallback.hotwords_file = None;
            fallback.model_config.bpe_vocab = None;
            fallback.model_config.modeling_unit = None;
            OfflineRecognizer::create(&fallback)
        })
    }

    fn create_vad(vad_model_path: &Path) -> Result<sherpa_onnx::VoiceActivityDetector, String> {
        use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

        let vad_cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(vad_model_path.to_string_lossy().into_owned()),
                threshold: 0.45,
                min_silence_duration: 0.35,
                min_speech_duration: 0.15,
                window_size: 512,
                max_speech_duration: 30.0,
            },
            sample_rate: TARGET_SAMPLE_RATE as i32,
            num_threads: 1,
            provider: Some("cpu".to_owned()),
            ..VadModelConfig::default()
        };
        VoiceActivityDetector::create(&vad_cfg, 180.0)
            .ok_or_else(|| "静音检测模型 silero_vad.onnx 初始化失败。".into())
    }

    pub fn load(model_dir: &Path, threads: i32) -> Result<Self, String> {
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

        // Require Silero VAD up front so `--self-check` catches missing/corrupt voice packs.
        let vad_candidates = [
            model_dir.join("vad").join("silero_vad.onnx"),
            model_dir.join("silero_vad.onnx"),
        ];
        let vad_model_path = vad_candidates
            .into_iter()
            .find(|p| p.is_file())
            .ok_or("语音包缺少静音检测模型 silero_vad.onnx。")?;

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
                .map_err(|_| "写入本地临时词表失败。".to_owned())?;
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

        let mut prepared_hw: Option<PreparedHotwords> = None;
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
                    // X-ASR-zh-en stores CJK tokens with SentencePiece `▁` prefix (`▁的`), requiring pure `bpe` mode.
                    let modeling_unit = if tokens_text.contains("▁的") {
                        "bpe"
                    } else {
                        "cjkchar+bpe"
                    };
                    prepared_hw = Some(PreparedHotwords {
                        modeling_unit: modeling_unit.to_owned(),
                        bpe_vocab: vp.to_string_lossy().into_owned(),
                        hotwords_file: hw_path.to_string_lossy().into_owned(),
                    });
                }
            }
        }

        let prefer_streaming = model_looks_streaming(model_dir, &encoder);
        if prefer_streaming
            && let Some(recognizer) = Self::create_online_recognizer(
                &encoder,
                &decoder,
                &joiner,
                &tokens,
                threads,
                prepared_hw.as_ref(),
            )
        {
            return Ok(Self {
                backend: SherpaBackend::Streaming {
                    recognizer,
                    active: None,
                },
                model_name: "x-asr-480ms-streaming-zh-en-int8".to_owned(),
                _temp_dir: temp_dir,
            });
        }

        if let Some(recognizer) = Self::create_offline_recognizer(
            &encoder,
            &decoder,
            &joiner,
            &tokens,
            threads,
            prepared_hw.as_ref(),
        ) {
            let vad = Self::create_vad(&vad_model_path)?;
            return Ok(Self {
                backend: SherpaBackend::Offline {
                    recognizer,
                    vad,
                    buffered_samples: None,
                },
                model_name: "x-asr-zh-en-int8".to_owned(),
                _temp_dir: temp_dir,
            });
        }

        if !prefer_streaming
            && let Some(recognizer) = Self::create_online_recognizer(
                &encoder,
                &decoder,
                &joiner,
                &tokens,
                threads,
                prepared_hw.as_ref(),
            )
        {
            return Ok(Self {
                backend: SherpaBackend::Streaming {
                    recognizer,
                    active: None,
                },
                model_name: "x-asr-480ms-streaming-zh-en-int8".to_owned(),
                _temp_dir: temp_dir,
            });
        }

        Err("离线语音识别模型初始化失败。".into())
    }

    fn run_vad_on(vad: &mut sherpa_onnx::VoiceActivityDetector, samples: &[f32]) -> Vec<f32> {
        vad.reset();
        let win = 512usize;
        let mut i = 0;
        while i < samples.len() {
            let end = (i + win).min(samples.len());
            if end - i == win {
                vad.accept_waveform(&samples[i..end]);
            } else {
                let mut padded = vec![0.0f32; win];
                padded[..end - i].copy_from_slice(&samples[i..end]);
                vad.accept_waveform(&padded);
            }
            i += win;
        }
        vad.flush();
        let mut speech = Vec::new();
        while let Some(seg) = vad.front() {
            speech.extend_from_slice(seg.samples());
            vad.pop();
        }
        vad.clear();
        speech
    }

    fn decode_offline(
        recognizer: &sherpa_onnx::OfflineRecognizer,
        vad: &mut sherpa_onnx::VoiceActivityDetector,
        samples_16k: &[f32],
        duration_ms: u64,
    ) -> TranscribeResult {
        let started = Instant::now();
        if samples_16k.is_empty() {
            return TranscribeResult {
                text: String::new(),
                raw_text: String::new(),
                speech_detected: false,
                duration_ms: 0,
                decode_ms: 0,
                segments: Vec::new(),
            };
        }
        let speech_buf = Self::run_vad_on(vad, samples_16k);
        if speech_buf.is_empty() {
            return TranscribeResult {
                text: String::new(),
                raw_text: String::new(),
                speech_detected: false,
                duration_ms,
                decode_ms: started.elapsed().as_millis() as u64,
                segments: Vec::new(),
            };
        }
        let stream = recognizer.create_stream();
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, &speech_buf);
        recognizer.decode(&stream);
        let raw_text = stream
            .get_result()
            .map(|r| r.text.trim().to_owned())
            .unwrap_or_default();
        let text = crate::postprocess::clean_transcript(&raw_text);
        let segments = if !text.is_empty() {
            vec![text.clone()]
        } else {
            Vec::new()
        };
        TranscribeResult {
            speech_detected: !text.is_empty(),
            text,
            raw_text,
            duration_ms,
            decode_ms: started.elapsed().as_millis() as u64,
            segments,
        }
    }
}

#[cfg(all(test, feature = "sherpa"))]
#[test]
#[ignore = "requires the X-ASR 480ms pack and its test_wavs/0.wav"]
fn streaming_flushes_last_syllable_and_preserves_duration() {
    let model = std::env::var_os("CST_TEST_STT_MODEL_DIR").unwrap();
    let wav = std::fs::read(std::env::var_os("CST_TEST_STT_WAV").unwrap()).unwrap();
    let (samples, rate) = crate::audio::parse_wav_mono(&wav).unwrap();
    let samples = crate::audio::resample_linear(&samples, rate, TARGET_SAMPLE_RATE);
    let mut engine = SherpaEngine::load(Path::new(&model), 2).unwrap();
    assert!(engine.supports_streaming());
    engine.stream_start().unwrap();
    let (chunks, tail) = samples.as_chunks::<2880>();
    for chunk in chunks {
        engine.stream_chunk(chunk).unwrap();
    }
    let result = engine.stream_finish(tail).unwrap();
    assert!(result.text.contains("星期三"), "{}", result.text);
    assert_eq!(
        result.duration_ms,
        samples.len() as u64 * 1000 / u64::from(TARGET_SAMPLE_RATE)
    );
    engine.stream_start().unwrap();
    assert!(
        !engine
            .stream_finish(&[0.0; 16_000])
            .unwrap()
            .speech_detected
    );
}

#[cfg(all(test, feature = "sherpa"))]
#[test]
#[ignore = "requires CST_TEST_STT_MODEL_DIR and a speech WAV in CST_TEST_STT_WAV"]
fn reused_detector_starts_each_recording_in_silence() {
    let model = std::env::var_os("CST_TEST_STT_MODEL_DIR").unwrap();
    let wav = std::fs::read(std::env::var_os("CST_TEST_STT_WAV").unwrap()).unwrap();
    let (samples, rate) = crate::audio::parse_wav_mono(&wav).unwrap();
    let samples = crate::audio::resample_linear(&samples, rate, TARGET_SAMPLE_RATE);
    let mut engine = SherpaEngine::load(Path::new(&model), 1).unwrap();
    if let SherpaBackend::Offline { ref mut vad, .. } = engine.backend {
        for chunk in samples.as_chunks::<512>().0 {
            vad.accept_waveform(chunk);
            if vad.detected() {
                break;
            }
        }
        assert!(vad.detected(), "fixture must contain speech");
        vad.flush();
        assert!(SherpaEngine::run_vad_on(vad, &[0.0; 4096]).is_empty());
        assert!(!vad.detected());
    }
}

#[cfg(feature = "sherpa")]
impl SttEngine for SherpaEngine {
    fn engine_name(&self) -> &'static str {
        "sherpa-onnx"
    }

    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn supports_streaming(&self) -> bool {
        matches!(self.backend, SherpaBackend::Streaming { .. })
    }

    fn transcribe(&mut self, audio: &DecodedAudio) -> Result<TranscribeResult, String> {
        match &mut self.backend {
            SherpaBackend::Offline {
                recognizer, vad, ..
            } => Ok(Self::decode_offline(
                recognizer,
                vad,
                &audio.samples_16k,
                audio.duration_ms,
            )),
            SherpaBackend::Streaming { recognizer, .. } => {
                let started = Instant::now();
                if audio.samples_16k.is_empty() {
                    return Ok(TranscribeResult {
                        text: String::new(),
                        raw_text: String::new(),
                        speech_detected: false,
                        duration_ms: 0,
                        decode_ms: 0,
                        segments: Vec::new(),
                    });
                }
                let stream = recognizer.create_stream();
                let mut committed = Vec::new();
                // Feed in 480ms-friendly slices so endpoint detection can reset long utterances.
                for chunk in audio.samples_16k.chunks(7680) {
                    stream.accept_waveform(TARGET_SAMPLE_RATE as i32, chunk);
                    while recognizer.is_ready(&stream) {
                        recognizer.decode(&stream);
                    }
                    if recognizer.is_endpoint(&stream) {
                        if let Some(res) = recognizer.get_result(&stream) {
                            let seg = res.text.trim();
                            if !seg.is_empty() {
                                committed.push(seg.to_owned());
                            }
                        }
                        recognizer.reset(&stream);
                    }
                }
                let tail_pad = vec![0.0f32; STREAM_TAIL_SILENCE_SAMPLES];
                stream.accept_waveform(TARGET_SAMPLE_RATE as i32, &tail_pad);
                stream.input_finished();
                while recognizer.is_ready(&stream) {
                    recognizer.decode(&stream);
                }
                let tail_text = recognizer
                    .get_result(&stream)
                    .map(|r| r.text.trim().to_owned())
                    .unwrap_or_default();
                let raw_text = join_stream_segments(&committed, &tail_text);
                let text = crate::postprocess::clean_transcript(&raw_text);
                let mut segments: Vec<String> = committed
                    .into_iter()
                    .map(|s| crate::postprocess::clean_transcript(&s))
                    .filter(|s| !s.is_empty())
                    .collect();
                let tail_clean = crate::postprocess::clean_transcript(&tail_text);
                if !tail_clean.is_empty() {
                    segments.push(tail_clean);
                }
                Ok(TranscribeResult {
                    speech_detected: !text.is_empty(),
                    text,
                    raw_text,
                    duration_ms: audio.duration_ms,
                    decode_ms: started.elapsed().as_millis() as u64,
                    segments,
                })
            }
        }
    }

    fn stream_start(&mut self) -> Result<(), String> {
        match &mut self.backend {
            SherpaBackend::Streaming { recognizer, active } => {
                *active = Some(ActiveOnlineStream {
                    stream: recognizer.create_stream(),
                    committed_segments: Vec::new(),
                    total_samples: 0,
                    seg_samples: 0,
                    seg_silent_samples: 0,
                    total_decode_ms: 0,
                });
                Ok(())
            }
            SherpaBackend::Offline {
                buffered_samples, ..
            } => {
                *buffered_samples = Some(Vec::with_capacity(TARGET_SAMPLE_RATE as usize * 15));
                Ok(())
            }
        }
    }

    fn stream_chunk(&mut self, samples_16k: &[f32]) -> Result<StreamChunkResult, String> {
        match &mut self.backend {
            SherpaBackend::Streaming { recognizer, active } => {
                let Some(st) = active.as_mut() else {
                    return Err("当前没有进行中的流式识别会话。".into());
                };
                if st.total_samples.saturating_add(samples_16k.len()) > MAX_STREAM_SAMPLES_16K {
                    return Err("单次录音时长超过 10 分钟上限。".into());
                }
                let t0 = Instant::now();
                let soft_pause_ready = advance_soft_segment_state(
                    &mut st.seg_samples,
                    &mut st.seg_silent_samples,
                    samples_16k,
                );
                if !samples_16k.is_empty() {
                    st.stream
                        .accept_waveform(TARGET_SAMPLE_RATE as i32, samples_16k);
                    st.total_samples += samples_16k.len();
                    while recognizer.is_ready(&st.stream) {
                        recognizer.decode(&st.stream);
                    }
                }
                let mut cur = recognizer
                    .get_result(&st.stream)
                    .map(|r| r.text.trim().to_owned())
                    .unwrap_or_default();
                let hard_endpoint = recognizer.is_endpoint(&st.stream);
                if hard_endpoint || (soft_pause_ready && !cur.is_empty()) {
                    if !cur.is_empty() {
                        st.committed_segments.push(cur);
                        cur = String::new();
                    }
                    recognizer.reset(&st.stream);
                    st.seg_samples = 0;
                    st.seg_silent_samples = 0;
                }
                st.total_decode_ms = st
                    .total_decode_ms
                    .saturating_add(t0.elapsed().as_millis() as u64);
                let raw_text = join_stream_segments(&st.committed_segments, &cur);
                let text = crate::postprocess::clean_transcript(&raw_text);
                Ok(StreamChunkResult { text, raw_text })
            }
            SherpaBackend::Offline {
                buffered_samples, ..
            } => {
                let Some(buf) = buffered_samples.as_mut() else {
                    return Err("当前没有进行中的流式识别会话。".into());
                };
                if buf.len().saturating_add(samples_16k.len()) > MAX_OFFLINE_STREAM_SAMPLES_16K {
                    return Err("单次录音时长超过 3 分钟上限。".into());
                }
                buf.extend_from_slice(samples_16k);
                Ok(StreamChunkResult {
                    text: String::new(),
                    raw_text: String::new(),
                })
            }
        }
    }

    fn stream_finish(&mut self, tail_samples_16k: &[f32]) -> Result<TranscribeResult, String> {
        match &mut self.backend {
            SherpaBackend::Streaming { recognizer, active } => {
                let Some(mut st) = active.take() else {
                    return Err("当前没有进行中的流式识别会话。".into());
                };
                if st.total_samples.saturating_add(tail_samples_16k.len()) > MAX_STREAM_SAMPLES_16K
                {
                    return Err("单次录音时长超过 10 分钟上限。".into());
                }
                let t0 = Instant::now();
                if !tail_samples_16k.is_empty() {
                    st.stream
                        .accept_waveform(TARGET_SAMPLE_RATE as i32, tail_samples_16k);
                    st.total_samples += tail_samples_16k.len();
                }
                let tail_pad = vec![0.0f32; STREAM_TAIL_SILENCE_SAMPLES];
                st.stream
                    .accept_waveform(TARGET_SAMPLE_RATE as i32, &tail_pad);
                st.stream.input_finished();
                while recognizer.is_ready(&st.stream) {
                    recognizer.decode(&st.stream);
                }
                let cur = recognizer
                    .get_result(&st.stream)
                    .map(|r| r.text.trim().to_owned())
                    .unwrap_or_default();
                st.total_decode_ms = st
                    .total_decode_ms
                    .saturating_add(t0.elapsed().as_millis() as u64);
                let raw_text = join_stream_segments(&st.committed_segments, &cur);
                let text = crate::postprocess::clean_transcript(&raw_text);
                let mut segments: Vec<String> = st
                    .committed_segments
                    .into_iter()
                    .map(|s| crate::postprocess::clean_transcript(&s))
                    .filter(|s| !s.is_empty())
                    .collect();
                let cur_clean = crate::postprocess::clean_transcript(&cur);
                if !cur_clean.is_empty() {
                    segments.push(cur_clean);
                }
                let duration_ms = (st.total_samples as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE);
                Ok(TranscribeResult {
                    speech_detected: !text.is_empty(),
                    text,
                    raw_text,
                    duration_ms,
                    decode_ms: st.total_decode_ms,
                    segments,
                })
            }
            SherpaBackend::Offline {
                recognizer,
                vad,
                buffered_samples,
            } => {
                let Some(mut buf) = buffered_samples.take() else {
                    return Err("当前没有进行中的流式识别会话。".into());
                };
                if buf.len().saturating_add(tail_samples_16k.len()) > MAX_OFFLINE_STREAM_SAMPLES_16K
                {
                    return Err("单次录音时长超过 3 分钟上限。".into());
                }
                buf.extend_from_slice(tail_samples_16k);
                let duration_ms = (buf.len() as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE);
                Ok(Self::decode_offline(recognizer, vad, &buf, duration_ms))
            }
        }
    }

    fn stream_cancel(&mut self) {
        match &mut self.backend {
            SherpaBackend::Streaming { active, .. } => {
                *active = None;
            }
            SherpaBackend::Offline {
                buffered_samples, ..
            } => {
                *buffered_samples = None;
            }
        }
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
        return Ok(Box::new(MockEngine::new("mock-x-asr-480ms-streaming")));
    }
    #[cfg(feature = "sherpa")]
    {
        Ok(Box::new(SherpaEngine::load(model_dir, threads)?))
    }
    #[cfg(not(feature = "sherpa"))]
    {
        let _ = (model_dir, threads);
        Err("当前离线语音识别组件不可用，请重新安装语音包。".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_id_overrides_generic_encoder_name_and_release_notes() {
        let envelope = |id: &str| {
            serde_json::json!({
                "payload": serde_json::json!({"modelId":id,"releaseNotes":"streaming"}).to_string()
            })
            .to_string()
        };
        assert_eq!(
            streaming_model_hint(&envelope("x-asr-zh-en-int8")),
            Some(false)
        );
        assert_eq!(
            streaming_model_hint(&envelope("x-asr-480ms-streaming-zh-en-int8")),
            Some(true)
        );
    }

    #[test]
    fn joins_stream_segments_cleanly() {
        assert_eq!(
            join_stream_segments(&["你好，".into()], "世界。"),
            "你好， 世界。"
        );
        assert_eq!(join_stream_segments(&[], "hello"), "hello");
        assert_eq!(
            join_stream_segments(&["hello".into()], "world"),
            "hello world"
        );
    }

    #[test]
    fn soft_segment_triggers_only_after_15s_and_natural_breath_pause() {
        let speech = vec![0.15f32; 2880]; // 180 ms speech
        let silence = vec![0.002f32; 2880]; // 180 ms quiet breath pause
        let mut seg_samples = 0usize;
        let mut seg_silent = 0usize;

        // First 10 seconds of speech + pause (< 15s) must not soft-cut.
        for _ in 0..55 {
            assert!(!advance_soft_segment_state(
                &mut seg_samples,
                &mut seg_silent,
                &speech
            ));
        }
        assert!(!advance_soft_segment_state(
            &mut seg_samples,
            &mut seg_silent,
            &silence
        ));
        assert!(!advance_soft_segment_state(
            &mut seg_samples,
            &mut seg_silent,
            &silence
        ));

        // Past 15s of continuous speech, a single 180ms dip is not enough; 360ms triggers cleanly.
        for _ in 0..35 {
            assert!(!advance_soft_segment_state(
                &mut seg_samples,
                &mut seg_silent,
                &speech
            ));
        }
        assert!(!advance_soft_segment_state(
            &mut seg_samples,
            &mut seg_silent,
            &silence
        ));
        assert!(advance_soft_segment_state(
            &mut seg_samples,
            &mut seg_silent,
            &silence
        ));
    }

    #[test]
    fn mock_streaming_allows_up_to_10_minutes_and_rejects_overflow() {
        let mut eng = MockEngine::new("mock-streaming");
        eng.stream_start().unwrap();
        let one_min = vec![0.1f32; TARGET_SAMPLE_RATE as usize * 60];
        for _ in 0..10 {
            eng.stream_chunk(&one_min).unwrap();
        }
        let err = eng.stream_chunk(&[0.1f32; 16]).unwrap_err();
        assert!(err.contains("10 分钟"));
        let fin = eng.stream_finish(&[]).unwrap();
        assert_eq!(fin.duration_ms, 600_000);
    }
}
