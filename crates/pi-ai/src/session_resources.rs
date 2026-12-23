use std::sync::{Arc, Mutex, OnceLock};

pub type SessionResourceCleanup = Arc<dyn Fn(Option<&str>) + Send + Sync>;

struct CleanupEntry {
    id: u64,
    callback: SessionResourceCleanup,
}

struct Registry {
    next_id: u64,
    entries: Vec<CleanupEntry>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        Mutex::new(Registry {
            next_id: 1,
            entries: Vec::new(),
        })
    })
}

/// 注册会话级进程内资源清理回调，返回取消注册句柄。
pub fn register_session_resource_cleanup(
    cleanup: SessionResourceCleanup,
) -> impl FnOnce() + Send + Sync {
    let id = {
        let mut guard = registry()
            .lock()
            .expect("session cleanup registry poisoned");
        let id = guard.next_id;
        guard.next_id = guard.next_id.wrapping_add(1);
        guard.entries.push(CleanupEntry {
            id,
            callback: cleanup,
        });
        id
    };
    move || {
        let mut guard = registry()
            .lock()
            .expect("session cleanup registry poisoned");
        guard.entries.retain(|entry| entry.id != id);
    }
}

/// 释放指定会话（或 `None` 表示全部会话）关联的进程内 provider 资源。
pub fn cleanup_session_resources(session_id: Option<&str>) {
    let callbacks: Vec<SessionResourceCleanup> = {
        let guard = registry()
            .lock()
            .expect("session cleanup registry poisoned");
        guard.entries.iter().map(|e| e.callback.clone()).collect()
    };
    for callback in callbacks {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            callback(session_id);
        }));
    }
}
