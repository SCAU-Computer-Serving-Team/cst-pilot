use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::domain::{DomainMask, EventDomain, ProcessRole, SeverityLevel, SubscriptionFilter};
use crate::event::{CollectedEvent, EventDraft};

/// Subscriber contract implemented by downstream consumers such as `cst-log` or test probes.
pub trait EventSubscriber: Send + Sync + 'static {
    fn filter(&self) -> SubscriptionFilter;
    fn on_collected_event(&self, event: &CollectedEvent);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

struct SubscriberSlot {
    id: SubscriptionId,
    subscriber: Arc<dyn EventSubscriber>,
}

/// RAII subscription handle that automatically unsubscribes when dropped, avoiding reference cycles.
pub struct SubscriptionGuard {
    hub: Weak<CollectionHub>,
    id: SubscriptionId,
}

impl SubscriptionGuard {
    pub fn id(&self) -> SubscriptionId {
        self.id
    }
}

impl Drop for SubscriptionGuard {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.unsubscribe(self.id);
        }
    }
}

const DISABLED_MIN_LEVEL: u8 = u8::MAX;

/// Pure-memory, per-host-instance event collection hub with atomic zero-allocation fast-path filtering
/// and lock-free snapshot dispatch.
pub struct CollectionHub {
    process_role: ProcessRole,
    process_id: u32,
    process_instance_id: Arc<str>,
    clock_rfc3339: Arc<dyn Fn() -> String + Send + Sync>,
    combined_mask: AtomicU16,
    min_level: AtomicU8,
    next_subscriber_id: AtomicU64,
    callback_error_count: AtomicU64,
    slots: RwLock<Arc<[SubscriberSlot]>>,
}

impl CollectionHub {
    pub fn new(
        process_role: ProcessRole,
        process_id: u32,
        process_instance_id: impl Into<Arc<str>>,
        clock_rfc3339: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            process_role,
            process_id,
            process_instance_id: process_instance_id.into(),
            clock_rfc3339,
            combined_mask: AtomicU16::new(0),
            min_level: AtomicU8::new(DISABLED_MIN_LEVEL),
            next_subscriber_id: AtomicU64::new(1),
            callback_error_count: AtomicU64::new(0),
            slots: RwLock::new(Arc::from([])),
        })
    }

    /// Creates a hub with a fallback UTC RFC3339 clock when no host local-timezone formatter is injected yet.
    pub fn with_default_identity(process_role: ProcessRole) -> Arc<Self> {
        let pid = std::process::id();
        let instance_id = generate_process_instance_id(process_role, pid);
        Self::new(
            process_role,
            pid,
            instance_id,
            Arc::new(fallback_utc_rfc3339_millis),
        )
    }

    pub fn process_role(&self) -> ProcessRole {
        self.process_role
    }

    pub fn process_id(&self) -> u32 {
        self.process_id
    }

    pub fn process_instance_id(&self) -> &str {
        &self.process_instance_id
    }

    pub fn now_rfc3339(&self) -> String {
        (self.clock_rfc3339)()
    }

    pub fn callback_error_count(&self) -> u64 {
        self.callback_error_count.load(Ordering::Relaxed)
    }

    /// Single-nanosecond atomic pre-check before constructing dynamic strings or attribute payloads.
    #[inline]
    pub fn is_enabled(&self, domain: EventDomain, level: SeverityLevel) -> bool {
        let mask = self.combined_mask.load(Ordering::Acquire);
        let min_lvl = self.min_level.load(Ordering::Acquire);
        (mask & domain.bit()) != 0 && level.as_u8() >= min_lvl
    }

    pub fn subscribe(self: &Arc<Self>, subscriber: Arc<dyn EventSubscriber>) -> SubscriptionGuard {
        let id = SubscriptionId(self.next_subscriber_id.fetch_add(1, Ordering::Relaxed));
        {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            let mut next: Vec<SubscriberSlot> = guard.iter().cloned().collect();
            next.push(SubscriberSlot { id, subscriber });
            self.recompute_filter_atomics(&next);
            *guard = Arc::from(next);
        }
        SubscriptionGuard {
            hub: Arc::downgrade(self),
            id,
        }
    }

    pub fn subscribe_detached(&self, subscriber: Arc<dyn EventSubscriber>) -> SubscriptionId {
        let id = SubscriptionId(self.next_subscriber_id.fetch_add(1, Ordering::Relaxed));
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let mut next: Vec<SubscriberSlot> = guard.iter().cloned().collect();
        next.push(SubscriberSlot { id, subscriber });
        self.recompute_filter_atomics(&next);
        *guard = Arc::from(next);
        id
    }

    pub fn unsubscribe(&self, id: SubscriptionId) -> bool {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        let next: Vec<SubscriberSlot> = guard
            .iter()
            .filter(|slot| slot.id != id)
            .cloned()
            .collect();
        if next.len() == before {
            return false;
        }
        self.recompute_filter_atomics(&next);
        *guard = Arc::from(next);
        true
    }

    pub fn refresh_filters(&self) {
        let guard = self.slots.read().unwrap_or_else(|e| e.into_inner());
        self.recompute_filter_atomics(&guard);
    }

    fn recompute_filter_atomics(&self, slots: &[SubscriberSlot]) {
        if slots.is_empty() {
            self.combined_mask.store(0, Ordering::Release);
            self.min_level.store(DISABLED_MIN_LEVEL, Ordering::Release);
            return;
        }
        let mut union_mask = DomainMask::NONE;
        let mut min_lvl = u8::MAX;
        for slot in slots {
            let f = slot.subscriber.filter();
            if !f.domains.is_empty() {
                union_mask = union_mask.union(f.domains);
                min_lvl = min_lvl.min(f.min_level.as_u8());
            }
        }
        if union_mask.is_empty() {
            self.combined_mask.store(0, Ordering::Release);
            self.min_level.store(DISABLED_MIN_LEVEL, Ordering::Release);
        } else {
            self.combined_mask
                .store(union_mask.bits(), Ordering::Release);
            self.min_level.store(min_lvl, Ordering::Release);
        }
    }

    /// Publishes a pre-built [`CollectedEvent`] outside any lock in registration order.
    pub fn publish(&self, event: &CollectedEvent) {
        if !self.is_enabled(event.domain, event.level) {
            return;
        }
        let snapshot = {
            let guard = self.slots.read().unwrap_or_else(|e| e.into_inner());
            Arc::clone(&guard)
        };
        for slot in snapshot.iter() {
            if slot.subscriber.filter().matches(event.domain, event.level)
                && catch_unwind(AssertUnwindSafe(|| {
                    slot.subscriber.on_collected_event(event);
                }))
                .is_err()
            {
                self.callback_error_count.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Stamps an [`EventDraft`] with the hub's process role, PID, instance ID, and timestamp, then publishes it.
    pub fn emit_draft(&self, draft: EventDraft) {
        if !self.is_enabled(draft.domain, draft.level) {
            return;
        }
        let event = CollectedEvent {
            timestamp: (self.clock_rfc3339)(),
            domain: draft.domain,
            level: draft.level,
            process_name: self.process_role,
            process_id: self.process_id,
            process_instance_id: self.process_instance_id.to_string(),
            event_origin: draft.event_origin,
            crate_name: draft.crate_name,
            module_path: draft.module_path,
            event_name: draft.event_name,
            message: draft.message,
            session_id: draft.session_id,
            gateway_request_id: draft.gateway_request_id,
            http_request_id: draft.http_request_id,
            tool_call_id: draft.tool_call_id,
            duration_ms: draft.duration_ms,
            attributes: draft.attributes,
            error: draft.error,
        };
        self.publish(&event);
    }
}

impl Clone for SubscriberSlot {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            subscriber: Arc::clone(&self.subscriber),
        }
    }
}

/// Generates a short deterministic-format per-run instance identifier (`app_9f3a1c` / `srv_...` / `upd_...`)
/// using pure `std` entropy (process ID + monotonic/wall-clock nanos + stack address mix).
pub fn generate_process_instance_id(role: ProcessRole, pid: u32) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let stack_addr = (&nanos as *const u64 as usize) as u64;
    let mut mix = nanos
        ^ (u64::from(pid).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        ^ stack_addr.rotate_left(17)
        ^ seq.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mix = (mix ^ (mix >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mix = (mix ^ (mix >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mix ^= mix >> 31;
    format!("{}_{:06x}", role.instance_prefix(), mix & 0x00FF_FFFF)
}

/// Pure-std UTC millisecond RFC3339 formatter used only when no local-offset clock is injected.
pub fn fallback_utc_rfc3339_millis() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}
