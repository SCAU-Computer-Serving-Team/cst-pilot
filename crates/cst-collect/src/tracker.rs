use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

const MAX_IN_FLIGHT_TOOLS: usize = 1024;
const MAX_IN_FLIGHT_MODELS: usize = 256;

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
    models: BTreeMap<(u64, u64), PendingModelEntry>,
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
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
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
                started_at: Instant::now(),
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
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let key = (session_generation, turn_id);
        if !guard.models.contains_key(&key)
            && guard.models.len() >= MAX_IN_FLIGHT_MODELS
            && let Some(oldest_key) = guard.models.keys().next().copied()
        {
            guard.models.remove(&oldest_key);
        }
        guard.models.insert(
            key,
            PendingModelEntry {
                provider: provider.into(),
                model_id: model_id.into(),
                thinking_level: thinking_level.into(),
                gateway_request_id: None,
                first_delta_ms: None,
                started_at: Instant::now(),
            },
        );
    }

    pub fn record_gateway_request_id(
        &self,
        session_generation: u64,
        turn_id: u64,
        gateway_request_id: Option<&str>,
    ) {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        if let Some(entry) = guard.models.get_mut(&(session_generation, turn_id))
            && let Some(id) = gateway_request_id.map(str::trim).filter(|s| !s.is_empty())
        {
            entry.gateway_request_id = Some(id.to_owned());
        }
    }

    /// Records the first non-empty assistant content delta for `(session_generation, turn_id)`,
    /// returning `Some(first_delta_ms)` only on the first observation within this turn.
    pub fn record_first_delta(&self, session_generation: u64, turn_id: u64) -> Option<u64> {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let entry = guard.models.get_mut(&(session_generation, turn_id))?;
        if entry.first_delta_ms.is_some() {
            return None;
        }
        let elapsed = entry.started_at.elapsed().as_millis() as u64;
        entry.first_delta_ms = Some(elapsed);
        Some(elapsed)
    }

    pub fn finish_model_request(
        &self,
        session_generation: u64,
        turn_id: u64,
    ) -> Option<CompletedModelTiming> {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        let entry = guard.models.remove(&(session_generation, turn_id))?;
        Some(CompletedModelTiming {
            provider: entry.provider,
            model_id: entry.model_id,
            thinking_level: entry.thinking_level,
            gateway_request_id: entry.gateway_request_id,
            first_delta_ms: entry.first_delta_ms,
            duration_ms: entry.started_at.elapsed().as_millis() as u64,
        })
    }

    pub fn clear_session_generation(&self, session_generation: u64) {
        let mut guard = self.inner.lock().expect("in-flight tracker lock");
        guard
            .tools
            .retain(|k, _| k.session_generation != session_generation);
        guard
            .models
            .retain(|(gen_id, _), _| *gen_id != session_generation);
    }
}
