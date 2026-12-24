//! 0.6-second silence-pause background speculative polishing cache (`5.4`).
//!
//! Isolated sub-module decoupled from the main voice FSM so pause-threshold and patch policies can
//! be benchmarked and tuned independently.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use cst_collect::CollectionHub;
use pi_ai::Model;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::voice::polish::{
    POLISH_HARD_TIMEOUT, PolishChunkExecutor, contains_filler_or_correction_cue, run_text_polish,
    should_bypass_polish,
};

/// Consecutive trailing silence threshold (0.6s) before launching background speculative polish.
pub const SPECULATIVE_PAUSE_THRESHOLD_MS: u64 = 600;
/// Maximum trailing pure-Chinese delta eligible for safe in-place speculative patch.
const SPECULATIVE_MAX_PATCH_TAIL_CHARS: usize = 4;

const SPECULATIVE_CLAUSE_CUES: &[&str] =
    &["和", "还有", "以及", "并且", "另外", "然后", "但是", "不过"];
/// PCM16 RMS below this threshold (~ -38 dBFS) counts as a silence frame.
const SILENCE_RMS_THRESHOLD: f32 = 0.012;
/// Maximum number of concurrent stream entries kept in cache.
const MAX_SPECULATIVE_STREAMS: usize = 8;
/// TTL for completed entries after recording stops (allows `POST /api/voice/polish` reuse).
const ENTRY_TTL: Duration = Duration::from_secs(30);

type SpecResultTx = watch::Sender<Option<Option<String>>>;
type SpecResultRx = watch::Receiver<Option<Option<String>>>;

struct InFlightSpeculative {
    generation: u64,
    source_text: String,
    cancel: CancellationToken,
    rx: SpecResultRx,
}

struct StreamSpeculativeEntry {
    generation: u64,
    consecutive_silence_ms: u64,
    last_speculated_text: String,
    completed: Option<(String, String)>,
    in_flight: Option<InFlightSpeculative>,
    updated_at: Instant,
}

impl StreamSpeculativeEntry {
    fn new() -> Self {
        Self {
            generation: 0,
            consecutive_silence_ms: 0,
            last_speculated_text: String::new(),
            completed: None,
            in_flight: None,
            updated_at: Instant::now(),
        }
    }

    fn cancel_in_flight(&mut self) {
        if let Some(active) = self.in_flight.take() {
            active.cancel.cancel();
        }
    }
}

/// Computes `(chunk_duration_ms, is_silent)` from a base64-encoded PCM16 LE mono chunk.
pub fn analyze_pcm16_chunk_silence(pcm16_base64: &str, sample_rate: u32) -> (u64, bool) {
    let Ok(bytes) = STANDARD.decode(pcm16_base64) else {
        return (0, false);
    };
    let sample_count = bytes.len() / 2;
    if sample_count == 0 || sample_rate == 0 {
        return (0, true);
    }
    let duration_ms = ((sample_count as u64).saturating_mul(1000)) / u64::from(sample_rate);
    let mut sum_sq = 0.0f64;
    for &pair in bytes.as_chunks::<2>().0 {
        let sample = i16::from_le_bytes(pair) as f64 / 32768.0;
        sum_sq += sample * sample;
    }
    let rms = (sum_sq / sample_count as f64).sqrt() as f32;
    (duration_ms, rms < SILENCE_RMS_THRESHOLD)
}

fn is_trivial_tail_punct(c: char) -> bool {
    matches!(c, '。' | '，' | '、' | '！' | '？' | '.' | ',' | '!' | '?')
}

fn is_terminal_punct(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '.' | '!' | '?')
}

/// Returns `true` when `final_raw` matches `source_text` exactly, differs only by trailing
/// punctuation/whitespace, or adds a tiny clean tail (`<= 8` chars, no fillers/corrections).
fn is_speculative_tail_compatible(source_text: &str, final_raw: &str) -> bool {
    let src = source_text.trim();
    let fin = final_raw.trim();
    if src.is_empty() || fin.is_empty() {
        return false;
    }
    if fin == src {
        return true;
    }
    let Some(tail) = fin.strip_prefix(src) else {
        return false;
    };
    let tail_trimmed = tail.trim();
    if tail_trimmed.is_empty() || tail_trimmed.chars().all(is_trivial_tail_punct) {
        return true;
    }
    !tail_trimmed.contains('\n')
        && tail_trimmed.chars().count() <= SPECULATIVE_MAX_PATCH_TAIL_CHARS
        && !tail_trimmed
            .chars()
            .any(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | ':' | '-' | '_'))
        && !contains_filler_or_correction_cue(tail_trimmed)
        && !SPECULATIVE_CLAUSE_CUES
            .iter()
            .any(|cue| tail_trimmed.contains(cue))
}

/// Reuses a completed speculative polish if `final_raw` matches `source_text` exactly, differs
/// only by trailing punctuation/whitespace, or adds a minimal trailing word delta patched in place.
pub fn match_or_patch_speculative(
    source_text: &str,
    polished_text: &str,
    final_raw: &str,
) -> Option<String> {
    if !is_speculative_tail_compatible(source_text, final_raw) {
        return None;
    }
    let src = source_text.trim();
    let fin = final_raw.trim();
    if fin == src {
        return Some(polished_text.to_owned());
    }
    let tail = fin.strip_prefix(src)?;
    let tail_trimmed = tail.trim();
    if tail_trimmed.is_empty() || tail_trimmed.chars().all(is_trivial_tail_punct) {
        return Some(polished_text.to_owned());
    }
    // Minimal trailing word delta: patch in place while preserving sentence punctuation cleanly.
    let base = polished_text.trim_end();
    let prefix = base.trim_end_matches(is_terminal_punct);
    let punctuation = &base[prefix.len()..];
    let need_space = prefix
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && tail_trimmed
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    let mut patched = String::with_capacity(prefix.len() + tail_trimmed.len() + 4);
    patched.push_str(prefix);
    if need_space {
        patched.push(' ');
    }
    patched.push_str(tail_trimmed);
    if !tail_trimmed
        .chars()
        .next_back()
        .is_some_and(is_terminal_punct)
    {
        patched.push_str(punctuation);
    }
    Some(patched)
}

#[derive(Clone, Default)]
pub struct SpeculativePolishCache {
    inner: Arc<Mutex<HashMap<String, StreamSpeculativeEntry>>>,
    revision: Arc<AtomicU64>,
}

impl SpeculativePolishCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn prune_locked(map: &mut HashMap<String, StreamSpeculativeEntry>) {
        let now = Instant::now();
        map.retain(|_, entry| {
            let keep = now.duration_since(entry.updated_at) <= ENTRY_TTL;
            if !keep {
                entry.cancel_in_flight();
            }
            keep
        });
        while map.len() > MAX_SPECULATIVE_STREAMS {
            let oldest = map
                .iter()
                .min_by_key(|(_, e)| e.updated_at)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest
                && let Some(mut removed) = map.remove(&k)
            {
                removed.cancel_in_flight();
            } else {
                break;
            }
        }
    }

    /// Feeds a live streaming chunk into the 0.6s pause detector. If silence reaches `>= 600ms`
    /// and cumulative text has grown meaningfully, spawns a background speculative polish task.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_chunk(
        &self,
        revision: u64,
        stream_id: &str,
        pcm16_base64: &str,
        sample_rate: u32,
        current_text: &str,
        model: Option<Model>,
        executor: Arc<dyn PolishChunkExecutor>,
        hub: Option<Arc<CollectionHub>>,
    ) {
        let (chunk_ms, is_silent) = analyze_pcm16_chunk_silence(pcm16_base64, sample_rate);
        let trimmed = current_text.trim();

        let should_launch: Option<(u64, CancellationToken, SpecResultTx)> = {
            let mut map = self.inner.lock().expect("speculative polish lock");
            // A stop or settings change during decoding/model lookup invalidates this observation.
            if revision != self.revision() {
                return;
            }
            Self::prune_locked(&mut map);
            let entry = map
                .entry(stream_id.to_owned())
                .or_insert_with(StreamSpeculativeEntry::new);
            entry.updated_at = Instant::now();
            if is_silent {
                entry.consecutive_silence_ms =
                    entry.consecutive_silence_ms.saturating_add(chunk_ms);
            } else {
                entry.consecutive_silence_ms = 0;
                if let Some(ref active) = entry.in_flight
                    && !trimmed.is_empty()
                    && !is_speculative_tail_compatible(&active.source_text, trimmed)
                {
                    entry.cancel_in_flight();
                }
            }

            if entry.consecutive_silence_ms >= SPECULATIVE_PAUSE_THRESHOLD_MS
                && !trimmed.is_empty()
                && trimmed != entry.last_speculated_text
                && !should_bypass_polish(trimmed)
                && model.is_some()
            {
                entry.cancel_in_flight();
                entry.generation = entry.generation.wrapping_add(1);
                let generation = entry.generation;
                entry.last_speculated_text = trimmed.to_owned();
                entry.completed = None;
                let cancel = CancellationToken::new();
                let (tx, rx) = watch::channel(None);
                entry.in_flight = Some(InFlightSpeculative {
                    generation,
                    source_text: trimmed.to_owned(),
                    cancel: cancel.clone(),
                    rx,
                });
                Some((generation, cancel, tx))
            } else {
                None
            }
        };

        let Some((generation, cancel, tx)) = should_launch else {
            return;
        };
        let Some(model) = model else {
            return;
        };
        let stream_key = stream_id.to_owned();
        let source_text = trimmed.to_owned();
        let cache = self.clone();

        tokio::spawn(async move {
            let deadline = Instant::now() + POLISH_HARD_TIMEOUT;
            let res = run_text_polish(
                executor.as_ref(),
                hub.as_deref(),
                Some(&model),
                &source_text,
                &[],
                None,
                None,
                deadline,
                cancel.clone(),
            )
            .await;
            let polished_opt = res.polished.then_some(res.text);
            {
                let mut map = cache.inner.lock().expect("speculative polish lock");
                if !cancel.is_cancelled()
                    && let Some(entry) = map.get_mut(&stream_key)
                {
                    if entry
                        .in_flight
                        .as_ref()
                        .is_some_and(|a| a.generation == generation)
                    {
                        entry.in_flight = None;
                    }
                    if entry.generation == generation
                        && let Some(ref polished) = polished_opt
                    {
                        entry.completed = Some((source_text, polished.clone()));
                        entry.updated_at = Instant::now();
                    }
                }
            }
            let _ = tx.send(Some(if cancel.is_cancelled() {
                None
            } else {
                polished_opt
            }));
        });
    }

    /// Cancels an in-flight speculative task after `stream_finish` when its source is incompatible
    /// with the final local transcript, avoiding wasted background LLM work.
    pub fn cancel_stale_in_flight(&self, stream_id: &str, final_raw: &str) {
        let mut map = self.inner.lock().expect("speculative polish lock");
        if let Some(entry) = map.get_mut(stream_id)
            && entry
                .in_flight
                .as_ref()
                .is_some_and(|a| !is_speculative_tail_compatible(&a.source_text, final_raw))
        {
            entry.cancel_in_flight();
        }
    }

    /// Non-blocking check during `stream_finish`: returns immediately on exact or trivial-tail hit.
    pub fn try_take_instant_hit(&self, stream_id: &str, final_raw: &str) -> Option<String> {
        let mut map = self.inner.lock().expect("speculative polish lock");
        Self::prune_locked(&mut map);
        let entry = map.get_mut(stream_id)?;
        if let Some((ref src, ref pol)) = entry.completed
            && let Some(matched) = match_or_patch_speculative(src, pol, final_raw)
        {
            entry.cancel_in_flight();
            map.remove(stream_id);
            return Some(matched);
        }
        None
    }

    /// Awaits a matching in-flight speculative task (or consumes a completed cache hit) during
    /// `POST /api/voice/polish`, bounded strictly by the caller's remaining 4s `deadline`.
    pub async fn try_reuse_for_polish(
        &self,
        stream_id: &str,
        raw_text: &str,
        deadline: Instant,
        cancel: CancellationToken,
    ) -> Option<String> {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            return None;
        }
        let wait_target = {
            let mut map = self.inner.lock().expect("speculative polish lock");
            Self::prune_locked(&mut map);
            let entry = map.get_mut(stream_id)?;
            if let Some((ref src, ref pol)) = entry.completed
                && let Some(matched) = match_or_patch_speculative(src, pol, raw_text)
            {
                entry.cancel_in_flight();
                map.remove(stream_id);
                return Some(matched);
            }
            entry.in_flight.as_ref().and_then(|active| {
                is_speculative_tail_compatible(&active.source_text, raw_text).then(|| {
                    (
                        active.source_text.clone(),
                        active.cancel.clone(),
                        active.rx.clone(),
                    )
                })
            })
        };

        let (in_flight_src, in_flight_cancel, mut rx) = wait_target?;
        // The route future itself can be dropped before select! sees cancellation.
        let _guard = in_flight_cancel.clone().drop_guard();
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => return None,
            _ = in_flight_cancel.cancelled() => return None,
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => return None,
            res = rx.wait_for(|v| v.is_some()) => res.ok().and_then(|g| g.clone().flatten()),
        };
        let patched =
            outcome.and_then(|pol| match_or_patch_speculative(&in_flight_src, &pol, raw_text));
        if patched.is_some() {
            let mut map = self.inner.lock().expect("speculative polish lock");
            map.remove(stream_id);
        }
        patched
    }

    /// Cancels any active speculative request on hard teardown (preserves completed cache briefly
    /// on `stream_cancel` when `keep_completed` is true so `■` cutoff can still hit cache).
    pub fn cancel_stream(&self, stream_id: Option<&str>, keep_completed: bool) {
        let mut map = self.inner.lock().expect("speculative polish lock");
        self.revision.fetch_add(1, Ordering::AcqRel);
        Self::prune_locked(&mut map);
        match stream_id {
            Some(id) => {
                if keep_completed {
                    if let Some(entry) = map.get_mut(id) {
                        entry.cancel_in_flight();
                        entry.updated_at = Instant::now();
                    }
                } else if let Some(mut entry) = map.remove(id) {
                    entry.cancel_in_flight();
                }
            }
            None => {
                for (_, mut entry) in map.drain() {
                    entry.cancel_in_flight();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;

    struct InstantFakePolisher(&'static str);

    impl PolishChunkExecutor for InstantFakePolisher {
        fn polish_chunk<'a>(
            &'a self,
            _model: &'a Model,
            _system_prompt: &'a str,
            _user_prompt: &'a str,
            _deadline: Instant,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<String, &'static str>> + Send + 'a>> {
            let out = self.0.to_owned();
            Box::pin(async move { Ok(out) })
        }
    }

    fn test_model() -> Model {
        Model {
            id: "deepseek-flash".into(),
            name: "DeepSeek V4.1 Flash".into(),
            api: "openai-completions".to_owned(),
            provider: "cstoa".into(),
            base_url: "https://example.test/v1".into(),
            input: vec![pi_ai::ModelInputModality::Text],
            input_limits: None,
            cost: pi_ai::ModelCost::default(),
            headers: None,
            model_type: None,
            reasoning: true,
            thinking_level_map: None,
            prompt_cache: None,
            context_window: 64_000,
            max_tokens: 4096,
            sampling_params: None,
            sampling_params_by_thinking_level: None,
            compat: None,
            rank: None,
            label: None,
        }
    }

    #[tokio::test]
    async fn silence_600ms_triggers_speculative_polish_and_instant_hit_on_finish() {
        let cache = SpeculativePolishCache::new();
        // 320ms of silent 16kHz PCM16 = 5120 samples = 10240 zero bytes.
        let silent_320ms = STANDARD.encode(vec![0u8; 10_240]);
        let exec: Arc<dyn PolishChunkExecutor> =
            Arc::new(InstantFakePolisher("帮我查一下 C 盘空间占用。"));

        // First 320ms silence (< 600ms) does not launch.
        cache.observe_chunk(
            cache.revision(),
            "s-1",
            &silent_320ms,
            16_000,
            "呃帮我查一下西盘空间占用",
            Some(test_model()),
            exec.clone(),
            None,
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            cache
                .try_take_instant_hit("s-1", "呃帮我查一下西盘空间占用")
                .is_none()
        );

        // Second 320ms silence (total 640ms >= 600ms) launches and caches!
        cache.observe_chunk(
            cache.revision(),
            "s-1",
            &silent_320ms,
            16_000,
            "呃帮我查一下西盘空间占用",
            Some(test_model()),
            exec,
            None,
        );
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Exact match OR trailing punctuation diff hits instantly!
        let hit = cache.try_take_instant_hit("s-1", "呃帮我查一下西盘空间占用。");
        assert_eq!(hit.as_deref(), Some("帮我查一下 C 盘空间占用。"));
    }

    #[tokio::test]
    async fn stale_chunks_expired_hits_and_dropped_waiters_cannot_continue_polish() {
        let cache = SpeculativePolishCache::new();
        let revision = cache.revision();
        cache.cancel_stream(None, false);
        let raw = "帮我查一下磁盘空间";
        cache.observe_chunk(
            revision,
            "s",
            &STANDARD.encode(vec![0; 20_000]),
            16_000,
            raw,
            Some(test_model()),
            Arc::new(InstantFakePolisher("迟到结果")),
            None,
        );
        assert!(cache.inner.lock().unwrap().is_empty());

        let mut entry = StreamSpeculativeEntry::new();
        entry.completed = Some((raw.into(), "过期结果".into()));
        entry.updated_at -= ENTRY_TTL + Duration::from_secs(1);
        cache.inner.lock().unwrap().insert("s".into(), entry);
        assert_eq!(cache.try_take_instant_hit("s", raw), None);

        let mut entry = StreamSpeculativeEntry::new();
        let cancel = CancellationToken::new();
        let (_tx, rx) = watch::channel(None);
        entry.in_flight = Some(InFlightSpeculative {
            generation: 1,
            source_text: raw.into(),
            cancel: cancel.clone(),
            rx,
        });
        cache.inner.lock().unwrap().insert("s".into(), entry);
        let mut wait = Box::pin(cache.try_reuse_for_polish(
            "s",
            raw,
            Instant::now() + POLISH_HARD_TIMEOUT,
            CancellationToken::new(),
        ));
        assert!(futures_util::poll!(&mut wait).is_pending());
        drop(wait);
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn match_or_patch_handles_minimal_tail_and_rejects_substantive_new_tail() {
        for punctuation in ["？", "！", "?", ".", "?!"] {
            assert_eq!(
                match_or_patch_speculative(
                    "为什么蓝屏",
                    &format!("为什么蓝屏{punctuation}"),
                    "为什么蓝屏呢"
                ),
                Some(format!("为什么蓝屏呢{punctuation}"))
            );
        }
        assert_eq!(
            match_or_patch_speculative("为什么蓝屏", "为什么蓝屏？", "为什么蓝屏呢。"),
            Some("为什么蓝屏呢。".into())
        );
        assert_eq!(
            match_or_patch_speculative("查一下 C 盘", "查一下 C 盘。", "查一下 C 盘。"),
            Some("查一下 C 盘。".into())
        );
        assert_eq!(
            match_or_patch_speculative("查一下 C 盘", "查一下 C 盘。", "查一下 C 盘!"),
            Some("查一下 C 盘。".into())
        );
        assert_eq!(
            match_or_patch_speculative("查一下蓝屏原因", "查一下蓝屏原因。", "查一下蓝屏原因谢谢"),
            Some("查一下蓝屏原因谢谢。".into())
        );
        assert_eq!(
            match_or_patch_speculative("查一下 C 盘", "查一下 C 盘。", "查一下 C 盘和 D 盘"),
            None
        );
        assert_eq!(
            match_or_patch_speculative(
                "查一下蓝屏原因",
                "查一下蓝屏原因。",
                "查一下蓝屏原因顺便排查无线网卡断流"
            ),
            None
        );
    }
}
