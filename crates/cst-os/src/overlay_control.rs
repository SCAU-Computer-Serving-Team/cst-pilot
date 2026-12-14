//! Process-local handoff between the SSE receiver and the native overlay thread.
//! The server admits one overlay per desktop and waits for its terminal reply.
use std::sync::Mutex;

struct Request {
    id: String,
    cancelled: bool,
    wake: Option<Box<dyn Fn() + Send>>,
}

static CURRENT: Mutex<Option<Request>> = Mutex::new(None);

pub fn begin(id: &str) -> bool {
    let mut active = CURRENT.lock().unwrap();
    if active.as_ref().is_some_and(|r| r.id == id) {
        return false;
    }
    *active = Some(Request {
        id: id.to_owned(),
        cancelled: false,
        wake: None,
    });
    true
}

pub fn cancel(id: &str) {
    if let Some(request) = CURRENT.lock().unwrap().as_mut().filter(|r| r.id == id) {
        request.cancelled = true;
        if let Some(wake) = &request.wake {
            wake();
        }
    }
}

pub fn cancelled() -> bool {
    CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|r| r.cancelled)
}

pub fn set_wake(wake: Option<Box<dyn Fn() + Send>>) {
    if let Some(request) = CURRENT.lock().unwrap().as_mut() {
        request.wake = wake;
    }
}

pub fn mark_cancelled() {
    if let Some(request) = CURRENT.lock().unwrap().as_mut() {
        request.cancelled = true;
    }
}

pub fn cancelled_for(id: &str) -> bool {
    CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|r| r.id == id && r.cancelled)
}

#[test]
fn cancellation_is_scoped_to_the_delegated_request() {
    assert!(begin("first"));
    assert!(!begin("first"));
    cancel("stale");
    assert!(!cancelled());
    cancel("first");
    assert!(cancelled_for("first"));
    assert!(begin("second"));
    assert!(!cancelled());
}
