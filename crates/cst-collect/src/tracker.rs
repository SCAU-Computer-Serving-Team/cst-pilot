use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_IN_FLIGHT_TOOLS: usize = 1024;
const MAX_IN_FLIGHT_MODELS: usize = 256;
const STALE_IN_FLIGHT_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ToolTrackKey {
    pub session_generation: u64,
    pub turn_id: u64,
    pub tool_call_id: String,
}

#[derive(Clone, Debug)]
pub struct CompletedToolTiming {
    pub tool_name: String,
    pub tool_scope: Option<String>,
    pub duration_ms: u64,
}

struct PendingToolEntry {
    tool_name: String,
    tool_scope: Option<String>,
    started_at: Instant,
}

#[derive(Clone, Debug)]
pub struct CompletedModelTiming {
    pub provider: String,
    pub model_id: String,
    pub thinking_level: String,
    pub gateway_request_id: Option<String>,
    pub first_delta_ms: Option<u64>,
    pub duration_ms: u64,
}

#[derive(Clone, Debug)]
pub struct FirstDeltaObservation {
    pub first_delta_ms: u64,
    pub gateway_request_id: Option<String>,
}

struct PendingModelEntry {
    provider: String,
    model_id: String,
    thinking_level: String,
    gateway_request_id: Option<String>,
    first_delta_ms: Option<u64>,
    started_at: Instant,
}

#[derive(Default)]
struct TrackerInner {
    tools: BTreeMap<ToolTrackKey, PendingToolEntry>,
    models: BTreeMap<(u64, u64), Vec<PendingModelEntry>>,
    model_count: usize,
}

impl TrackerInner {
    fn evict_expired(&mut self, now: Instant) {
        self.tools.retain(|_, entry| {
            now.saturating_duration_since(entry.started_at) < STALE_IN_FLIGHT_TTL
        });
        let mut remaining = 0usize;
        self.models.retain(|_, stack| {
            stack.retain(|entry| {
                now.saturating_duration_since(entry.started_at) < STALE_IN_FLIGHT_TTL
            });
            remaining += stack.len();
            !stack.is_empty()
        });
        self.model_count = remaining;
    }
}

/// Bounded monotonic in-flight timing table isolated per host/session bridge.
/// Missing or evicted entries return `None` rather than fabricating `0` ms.
#[derive(Default)]
pub struct InFlightTracker {
    inner: Mutex<TrackerInner>,
}

impl InFlightTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start_tool(
        &self,
        session_generation: u64,
        turn_id: u64,
        tool_call_id: impl Into<String>,
        tool_name: impl Into<String>,
        tool_scope: Option<String>,
    ) -> bool {
        let now = Instant::now();
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        guard.evict_expired(now);
        let key = ToolTrackKey {
            session_generation,
            turn_id,
            tool_call_id: tool_call_id.into(),
        };
        if guard.tools.contains_key(&key) || guard.tools.len() >= MAX_IN_FLIGHT_TOOLS {
            return false;
        }
        guard.tools.insert(
            key,
            PendingToolEntry {
                tool_name: tool_name.into(),
                tool_scope,
                started_at: now,
            },
        );
        true
    }

    pub fn finish_tool(
        &self,
        session_generation: u64,
        turn_id: u64,
        tool_call_id: &str,
    ) -> Option<CompletedToolTiming> {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let key = ToolTrackKey {
            session_generation,
            turn_id,
            tool_call_id: tool_call_id.to_owned(),
        };
        let entry = guard.tools.remove(&key)?;
        Some(CompletedToolTiming {
            tool_name: entry.tool_name,
            tool_scope: entry.tool_scope,
            duration_ms: entry.started_at.elapsed().as_millis() as u64,
        })
    }

    pub fn start_model_request(
        &self,
        session_generation: u64,
        turn_id: u64,
        provider: impl Into<String>,
        model_id: impl Into<String>,
        thinking_level: impl Into<String>,
    ) {
        let now = Instant::now();
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        guard.evict_expired(now);
        if guard.model_count >= MAX_IN_FLIGHT_MODELS
            && let Some(oldest_key) = guard.models.keys().next().copied()
        {
            let mut removed_one = false;
            let mut remove_bucket = false;
            if let Some(stack) = guard.models.get_mut(&oldest_key) {
                if !stack.is_empty() {
                    stack.remove(0);
                    removed_one = true;
                }
                remove_bucket = stack.is_empty();
            }
            if removed_one {
                guard.model_count = guard.model_count.saturating_sub(1);
            }
            if remove_bucket {
                guard.models.remove(&oldest_key);
            }
        }
        guard
            .models
            .entry((session_generation, turn_id))
            .or_default()
            .push(PendingModelEntry {
                provider: provider.into(),
                model_id: model_id.into(),
                thinking_level: thinking_level.into(),
                gateway_request_id: None,
                first_delta_ms: None,
                started_at: now,
            });
        guard.model_count += 1;
    }

    pub fn record_gateway_request_id(
        &self,
        session_generation: u64,
        turn_id: u64,
        gateway_request_id: Option<&str>,
    ) {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        if let Some(entry) = guard
            .models
            .get_mut(&(session_generation, turn_id))
            .and_then(|stack| stack.last_mut())
            && let Some(id) = gateway_request_id.map(str::trim).filter(|s| !s.is_empty())
        {
            entry.gateway_request_id = Some(id.to_owned());
        }
    }

    /// Records the first non-empty assistant content delta for the active request in `(session_generation, turn_id)`,
    /// returning both `first_delta_ms` and the captured `gateway_request_id` (if present).
    pub fn record_first_delta(
        &self,
        session_generation: u64,
        turn_id: u64,
    ) -> Option<FirstDeltaObservation> {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let entry = guard
            .models
            .get_mut(&(session_generation, turn_id))?
            .last_mut()?;
        if entry.first_delta_ms.is_some() {
            return None;
        }
        let elapsed = entry.started_at.elapsed().as_millis() as u64;
        entry.first_delta_ms = Some(elapsed);
        Some(FirstDeltaObservation {
            first_delta_ms: elapsed,
            gateway_request_id: entry.gateway_request_id.clone(),
        })
    }

    pub fn finish_model_request(
        &self,
        session_generation: u64,
        turn_id: u64,
    ) -> Option<CompletedModelTiming> {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let key = (session_generation, turn_id);
        let entry = {
            let stack = guard.models.get_mut(&key)?;
            let popped = stack.pop()?;
            let empty = stack.is_empty();
            if empty {
                guard.models.remove(&key);
            }
            popped
        };
        guard.model_count = guard.model_count.saturating_sub(1);
        Some(CompletedModelTiming {
            provider: entry.provider,
            model_id: entry.model_id,
            thinking_level: entry.thinking_level,
            gateway_request_id: entry.gateway_request_id,
            first_delta_ms: entry.first_delta_ms,
            duration_ms: entry.started_at.elapsed().as_millis() as u64,
        })
    }

    /// Drains any tools that started in `session_generation` without reaching a normal `finish_tool`
    /// (for example due to cancellation/abort at `AgentEnd`).
    pub fn drain_unfinished_tools(
        &self,
        session_generation: u64,
    ) -> Vec<(ToolTrackKey, CompletedToolTiming)> {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let keys: Vec<ToolTrackKey> = guard
            .tools
            .keys()
            .filter(|k| k.session_generation == session_generation)
            .cloned()
            .collect();
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = guard.tools.remove(&key) {
                out.push((
                    key,
                    CompletedToolTiming {
                        tool_name: entry.tool_name,
                        tool_scope: entry.tool_scope,
                        duration_ms: entry.started_at.elapsed().as_millis() as u64,
                    },
                ));
            }
        }
        out
    }

    pub fn clear_session_generation(&self, session_generation: u64) {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        guard
            .tools
            .retain(|k, _| k.session_generation != session_generation);
        let mut removed = 0usize;
        guard.models.retain(|(gen_id, _), stack| {
            if *gen_id == session_generation {
                removed += stack.len();
                false
            } else {
                true
            }
        });
        guard.model_count = guard.model_count.saturating_sub(removed);
    }
}
