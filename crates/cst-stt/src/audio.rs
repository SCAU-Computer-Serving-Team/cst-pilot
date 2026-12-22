use base64::{Engine, engine::general_purpose::STANDARD};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// Hard ceiling for single-shot non-streaming audio requests: 3 minutes.
pub const MAX_AUDIO_DURATION_MS: u64 = 180_000;
/// Hard ceiling for continuous streaming sessions: 10 minutes.
pub const MAX_STREAM_DURATION_MS: u64 = 600_000;
pub const MAX_DECODED_INPUT_BYTES: usize = 12 * 1024 * 1024;

pub struct DecodedAudio {
    pub samples_16k: Vec<f32>,
    pub duration_ms: u64,
}

/// Decodes either base64-encoded RIFF/WAV or raw little-endian 16-bit mono PCM into
/// 16 kHz mono normalized `f32` samples (`-1.0..=1.0`).
pub fn decode_audio_to_16k_mono(
    pcm16_b64: Option<&str>,
    wav_b64: Option<&str>,
    sample_rate: Option<u32>,
) -> Result<DecodedAudio, String> {
    if pcm16_b64.is_some() && wav_b64.is_some() {
        return Err("pcm16Base64 与 wavBase64 只能提供其中一项。".into());
    }
    let (mono, src_rate) = if let Some(wav) = wav_b64 {
        let bytes = decode_bounded_b64(wav)?;
        parse_wav_mono(&bytes)?
    } else if let Some(pcm) = pcm16_b64 {
        let rate = sample_rate.unwrap_or(TARGET_SAMPLE_RATE);
        if !(8_000..=192_000).contains(&rate) {
            return Err("不支持的音频采样率。".into());
        }
        let bytes = decode_bounded_b64(pcm)?;
        let (chunks, rem) = bytes.as_chunks::<2>();
        if !rem.is_empty() {
            return Err("PCM16 音频字节长度无效。".into());
        }
        let samples: Vec<f32> = chunks
            .iter()
            .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
            .collect();
        (samples, rate)
    } else {
        return Err("缺少音频数据（需要 pcm16Base64 或 wavBase64）。".into());
    };

    if mono.is_empty() {
        return Ok(DecodedAudio {
            samples_16k: Vec::new(),
            duration_ms: 0,
        });
    }

    let sample_millis = mono.len() as u64 * 1000;
    if sample_millis > MAX_AUDIO_DURATION_MS * u64::from(src_rate) {
        return Err("单次录音时长超过 3 分钟上限。".into());
    }

    let duration_ms = sample_millis / u64::from(src_rate);
    let samples_16k = if src_rate == TARGET_SAMPLE_RATE {
        mono
    } else {
        resample_linear(&mono, src_rate, TARGET_SAMPLE_RATE)
    };

    Ok(DecodedAudio {
        samples_16k,
        duration_ms,
    })
}

/// Fractional source position in units of 1 / TARGET_SAMPLE_RATE sample.
/// Keep only the input needed for the next interpolation across RPC boundaries.
#[derive(Default)]
pub struct StreamResampler {
    rate: Option<u32>,
    phase: u64,
    pending: Vec<f32>,
}

impl StreamResampler {
    pub fn decode(
        &mut self,
        pcm: Option<&str>,
        sample_rate: Option<u32>,
        finish: bool,
    ) -> Result<Vec<f32>, String> {
        if let Some(raw) = pcm.map(str::trim).filter(|s| !s.is_empty()) {
            let rate = sample_rate.unwrap_or(TARGET_SAMPLE_RATE);
            if !(8_000..=192_000).contains(&rate) || self.rate.is_some_and(|prev| prev != rate) {
                return Err("流式音频采样率无效或发生变化。".into());
            }
            let bytes = decode_bounded_b64(raw)?;
            let (chunks, rem) = bytes.as_chunks::<2>();
            if !rem.is_empty() {
                return Err("PCM16 音频字节长度无效。".into());
            }
            self.rate = Some(rate);
            let samples = chunks
                .iter()
                .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0);
            if rate == TARGET_SAMPLE_RATE {
                return Ok(samples.collect());
            }
            self.pending.extend(samples);
        }
        let step = u64::from(self.rate.unwrap_or(TARGET_SAMPLE_RATE));
        let unit = u64::from(TARGET_SAMPLE_RATE);
        let end = self.pending.len() as u64 * unit;
        let mut out = Vec::with_capacity(((end - self.phase) / step) as usize);
        while self.phase + step <= end {
            let index = (self.phase / unit) as usize;
            let fraction = (self.phase % unit) as f32 / unit as f32;
            if !finish && fraction > 0.0 && index + 1 == self.pending.len() {
                break;
            }
            let first = self.pending[index];
            let next = self.pending.get(index + 1).copied().unwrap_or(first);
            out.push(first + (next - first) * fraction);
            self.phase += step;
        }
        self.pending.drain(..(self.phase / unit) as usize);
        self.phase %= unit;
        Ok(out)
    }
}

fn decode_bounded_b64(raw: &str) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("音频数据为空。".into());
    }
    if trimmed.len() > (MAX_DECODED_INPUT_BYTES * 4) / 3 + 16 {
        return Err("音频载荷体积超出上限。".into());
    }
    let bytes = STANDARD
        .decode(trimmed)
        .map_err(|_| "音频 Base64 编码无效。".to_owned())?;
    if bytes.is_empty() {
        return Err("音频数据为空。".into());
    }
    if bytes.len() > MAX_DECODED_INPUT_BYTES {
        return Err("音频载荷体积超出上限。".into());
    }
    Ok(bytes)
}

/// Strict RIFF/WAV parser supporting PCM 16-bit (format 1) and IEEE float 32-bit (format 3).
/// Rejects truncated RIFF containers, truncated chunks, mismatched block alignment, and partial frames.
pub fn parse_wav_mono(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("无效的 WAV 音频头。".into());
    }
    let riff_declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let riff_end = 8usize
        .checked_add(riff_declared)
        .ok_or("WAV RIFF 长度溢出。")?;
    if riff_declared < 36 || riff_end > bytes.len() {
        return Err("WAV 文件已截断或 RIFF 长度声明无效。".into());
    }
    let container = &bytes[..riff_end];

    let mut pos = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut block_align: u16 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= container.len() {
        let id = &container[pos..pos + 4];
        let size = u32::from_le_bytes([
            container[pos + 4],
            container[pos + 5],
            container[pos + 6],
            container[pos + 7],
        ]) as usize;
        pos += 8;
        let end = pos.checked_add(size).ok_or("WAV 数据块长度溢出。")?;
        if end > container.len() {
            return Err("WAV 数据块已截断。".into());
        }
        let chunk = &container[pos..end];
        if id == b"fmt " {
            if chunk.len() < 16 {
                return Err("WAV fmt 格式块不完整。".into());
            }
            audio_format = Some(u16::from_le_bytes([chunk[0], chunk[1]]));
            channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            block_align = u16::from_le_bytes([chunk[12], chunk[13]]);
            bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
        } else if id == b"data" {
            data_slice = Some(chunk);
            break;
        }
        // RIFF chunks are word-aligned (padded to even byte boundary).
        pos = end.saturating_add(size & 1);
    }

    let fmt = audio_format.ok_or("WAV 缺少 fmt 格式块。")?;
    let data = data_slice.ok_or("WAV 缺少 data 音频数据块。")?;
    if channels == 0 || channels > 8 || !(8_000..=192_000).contains(&sample_rate) {
        return Err("WAV 声道数或采样率不受支持。".into());
    }
    let ch = usize::from(channels);
    let mono = match (fmt, bits_per_sample) {
        (1, 16) => {
            let frame_bytes = ch * 2;
            if usize::from(block_align) != frame_bytes || !data.len().is_multiple_of(frame_bytes) {
                return Err("WAV PCM16 帧对齐或数据长度无效。".into());
            }
            let mut out = Vec::with_capacity(data.len() / frame_bytes);
            for frame in data.chunks_exact(frame_bytes) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]) as f32 / 32768.0;
                    sum += s;
                }
                out.push(sum / ch as f32);
            }
            out
        }
        (3, 32) => {
            let frame_bytes = ch * 4;
            if usize::from(block_align) != frame_bytes || !data.len().is_multiple_of(frame_bytes) {
                return Err("WAV IEEE Float32 帧对齐或数据长度无效。".into());
            }
            let mut out = Vec::with_capacity(data.len() / frame_bytes);
            for frame in data.chunks_exact(frame_bytes) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = f32::from_le_bytes([
                        frame[c * 4],
                        frame[c * 4 + 1],
                        frame[c * 4 + 2],
                        frame[c * 4 + 3],
                    ]);
                    sum += if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                }
                out.push(sum / ch as f32);
            }
            out
        }
        _ => return Err("WAV 仅支持 16 位 PCM 或 32 位浮点格式。".into()),
    };
    Ok((mono, sample_rate))
}

/// Linear resampler suitable for voice speech downsampling (48/44.1 kHz -> 16 kHz).
pub fn resample_linear(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return input.to_vec();
    }
    let out_len = ((input.len() as u64) * u64::from(dst_rate) / u64::from(src_rate)) as usize;
    if out_len == 0 {
        return Vec::new();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let s0 = input[idx.min(input.len() - 1)];
        let s1 = input[(idx + 1).min(input.len() - 1)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav(channels: u16, sample_rate: u32, data: &[u8]) -> Vec<u8> {
        let mut wav = Vec::new();
        let data_bytes = data.len() as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        let block_align = channels * 2;
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.extend_from_slice(data);
        wav
    }

    #[test]
    fn streaming_resample_is_independent_of_packet_boundaries() {
        let samples: Vec<i16> = (0..1001).map(|i| (i * 43) as i16).collect();
        let source: Vec<_> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        for rate in [8_000, 16_000, 44_100, 48_000, 192_000] {
            let expected = resample_linear(&source, rate, TARGET_SAMPLE_RATE);
            for size in [1, 17, 200] {
                let mut decoder = StreamResampler::default();
                let mut actual = Vec::new();
                for chunk in samples.chunks(size) {
                    let pcm = STANDARD.encode(
                        chunk
                            .iter()
                            .flat_map(|s| s.to_le_bytes())
                            .collect::<Vec<_>>(),
                    );
                    actual.extend(decoder.decode(Some(&pcm), Some(rate), false).unwrap());
                    assert!(decoder.pending.len() <= 12);
                }
                actual.extend(decoder.decode(None, None, true).unwrap());
                assert_eq!(actual.len(), expected.len());
                assert!(
                    actual
                        .iter()
                        .zip(&expected)
                        .all(|(a, b)| (a - b).abs() < 0.00001)
                );
            }
        }
    }

    #[test]
    fn decodes_pcm16_and_resamples_48k_to_16k() {
        let samples_48k: Vec<i16> = (0..4800).map(|i| ((i % 100) as i16) * 100).collect();
        let mut raw = Vec::with_capacity(samples_48k.len() * 2);
        for s in samples_48k {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let b64 = STANDARD.encode(raw);
        let decoded = decode_audio_to_16k_mono(Some(&b64), None, Some(48_000)).unwrap();
        assert_eq!(decoded.duration_ms, 100);
        assert_eq!(decoded.samples_16k.len(), 1600);
    }

    #[test]
    fn duration_limit_is_checked_before_rounding_to_millis() {
        let mut pcm = vec![0u8; 180 * 16_000 * 2];
        let decode =
            |data: &[u8]| decode_audio_to_16k_mono(Some(&STANDARD.encode(data)), None, None);
        assert_eq!(decode(&pcm).unwrap().duration_ms, MAX_AUDIO_DURATION_MS);
        pcm.extend_from_slice(&[0, 0]);
        assert!(decode(&pcm).is_err());
    }

    #[test]
    fn parses_stereo_16bit_wav() {
        let mut data = Vec::new();
        data.extend_from_slice(&16384i16.to_le_bytes());
        data.extend_from_slice(&0i16.to_le_bytes());
        data.extend_from_slice(&(-16384i16).to_le_bytes());
        data.extend_from_slice(&(-16384i16).to_le_bytes());
        let wav = build_wav(2, 16_000, &data);

        let (mono, sr) = parse_wav_mono(&wav).unwrap();
        assert_eq!(sr, 16_000);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 0.25).abs() < 1e-3);
        assert!((mono[1] + 0.5).abs() < 1e-3);
    }

    #[test]
    fn rejects_truncated_wav_and_misaligned_frames() {
        let mut wav = build_wav(1, 16_000, &[0, 0, 1, 0]);
        // Truncate 1 byte off declared 4-byte data chunk.
        wav.pop();
        assert!(parse_wav_mono(&wav).is_err());

        // Odd 3-byte declared data chunk for 16-bit mono must also fail.
        let bad_align = build_wav(1, 16_000, &[0, 0, 1]);
        assert!(parse_wav_mono(&bad_align).is_err());

        // Dual payload rejection.
        let b64 = STANDARD.encode([0u8; 4]);
        assert!(decode_audio_to_16k_mono(Some(&b64), Some(&b64), Some(16_000)).is_err());
    }
}
