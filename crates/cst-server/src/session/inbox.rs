use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cst_kit::SKILL_NAMES;
use pi_agent::BoxFuture;
use pi_ai::now_ms;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::locks::{StorageError, atomic_write_json};
use crate::session::attachments::{ImageRef, ImageStore, is_valid_session_id_key};

/// Best-effort count of unresolved items for an unloaded session's inbox file.
pub fn read_unresolved_inbox_count_sync(path: &Path) -> usize {
    let Ok(bytes) = fs::read(path) else {
        return 0;
    };
    let Ok(parsed) = serde_json::from_slice::<InboxSnapshot>(&bytes) else {
        return 0;
    };
    parsed.unresolved_count()
}

pub const MAX_MESSAGE_TEXT_CHARS: usize = 100_000;
const STEER_TURN_ENDED_ERROR: &str = "本轮对话已结束，消息未插入。";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    Queue,
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemDelivery {
    Queue,
    Steer,
    Direct,
}

impl From<Delivery> for ItemDelivery {
    fn from(value: Delivery) -> Self {
        match value {
            Delivery::Queue => Self::Queue,
            Delivery::Steer => Self::Steer,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemStatus {
    Pending,
    Delivering,
    Delivered,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    pub id: String,
    pub sequence: u64,
    pub text: String,
    pub delivery: ItemDelivery,
    pub accepted_text: String,
    pub accepted_delivery: Delivery,
    #[serde(default)]
    pub images: Vec<ImageRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    pub status: ItemStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncertain: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub accepted_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxSnapshot {
    pub version: u64,
    pub next_sequence: u64,
    pub paused: bool,
    pub items: Vec<InboxItem>,
}

impl InboxSnapshot {
    pub fn unresolved_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| {
                matches!(
                    item.status,
                    ItemStatus::Pending | ItemStatus::Delivering | ItemStatus::Failed
                )
            })
            .count()
    }
}

impl Default for InboxSnapshot {
    fn default() -> Self {
        Self {
            version: 0,
            next_sequence: 1,
            paused: false,
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct QueueEdit {
    pub text: Option<String>,
    pub delivery: Option<Delivery>,
    pub remove: bool,
    pub retry: bool,
}

#[derive(Debug, Clone)]
pub enum InboxError {
    InvalidInput(String),
    Conflict(String),
    Corrupted(String),
    Storage(StorageError),
}

impl std::fmt::Display for InboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) | Self::Conflict(msg) | Self::Corrupted(msg) => {
                f.write_str(msg)
            }
            Self::Storage(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for InboxError {}

pub trait InboxExecutor: Send + Sync {
    fn is_busy(&self) -> bool;
    fn is_streaming(&self) -> bool {
        self.is_busy()
    }
    fn prompt(
        &self,
        text: String,
        images: Vec<ImageRef>,
        skill: Option<String>,
        message_id: String,
    ) -> BoxFuture<'static, Result<(), String>>;
    fn steer(
        &self,
        text: String,
        images: Vec<ImageRef>,
        skill: Option<String>,
        message_id: String,
    ) -> BoxFuture<'static, Result<(), String>>;
    fn release_input(&self, _id: &str) {}
    fn was_accepted(&self, id: &str) -> bool {
        let _ = id;
        false
    }
}

struct DispatchCoord {
    dispatching: bool,
    wake_requested: bool,
    awaiting_steers: HashSet<String>,
}

type InboxChangeCallback = Arc<dyn Fn(InboxSnapshot) + Send + Sync>;

/// Per-session durable input inbox (`data/inbox/<sessionId>.json`).
/// Handles `direct / queue / steer` scheduling, `prompting` attachment preparation ordering,
/// versioned queue edits/reordering, and crash recovery (`delivering -> uncertain: true` without replay).
#[derive(Clone)]
pub struct SessionInbox {
    session_id: String,
    file: PathBuf,
    serial: Arc<AsyncMutex<Option<InboxSnapshot>>>,
    executor: Arc<dyn InboxExecutor>,
    on_change: Option<InboxChangeCallback>,
    image_store: Option<ImageStore>,
    collection_hub: Option<Arc<cst_collect::CollectionHub>>,
    closed: Arc<AtomicBool>,
    prompting: Arc<AtomicBool>,
    coord: Arc<Mutex<DispatchCoord>>,
    in_flight_count: Arc<AtomicUsize>,
    idle_notify: Arc<Notify>,
}

impl SessionInbox {
    pub fn new(
        root: impl AsRef<Path>,
        session_id: impl Into<String>,
        executor: Arc<dyn InboxExecutor>,
        on_change: Option<InboxChangeCallback>,
    ) -> Result<Self, InboxError> {
        let session_id = session_id.into();
        if !is_valid_session_id_key(&session_id) {
            return Err(InboxError::InvalidInput("会话 ID 无效".to_owned()));
        }
        let file = root.as_ref().join(format!("{session_id}.json"));
        Ok(Self {
            session_id,
            file,
            serial: Arc::new(AsyncMutex::new(None)),
            executor,
            on_change,
            image_store: None,
            collection_hub: None,
            closed: Arc::new(AtomicBool::new(false)),
            prompting: Arc::new(AtomicBool::new(false)),
            coord: Arc::new(Mutex::new(DispatchCoord {
                dispatching: false,
                wake_requested: false,
                awaiting_steers: HashSet::new(),
            })),
            in_flight_count: Arc::new(AtomicUsize::new(0)),
            idle_notify: Arc::new(Notify::new()),
        })
    }

    pub fn with_collection_hub(mut self, hub: Arc<cst_collect::CollectionHub>) -> Self {
        self.collection_hub = Some(hub);
        self
    }

    pub fn with_image_store(mut self, store: ImageStore) -> Self {
        self.image_store = Some(store);
        self
    }

    async fn prune_unreferenced_images_locked(
        &self,
        snapshot: &InboxSnapshot,
        released_candidates: Option<HashSet<String>>,
    ) {
        let Some(ref store) = self.image_store else {
            return;
        };
        if let Some(ref c) = released_candidates
            && c.is_empty()
        {
            return;
        }
        let active_ids: HashSet<String> = snapshot
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item.status,
                    ItemStatus::Pending | ItemStatus::Delivering | ItemStatus::Failed
                )
            })
            .flat_map(|item| item.images.iter().map(|img| img.id.clone()))
            .collect();
        store
            .prune_unreferenced_attachments(&self.session_id, active_ids, released_candidates)
            .await;
    }

    fn emit_inbox_transition(
        &self,
        item_id: &str,
        status_label: &str,
        level: cst_collect::SeverityLevel,
        err_msg: Option<&str>,
    ) {
        let Some(ref hub) = self.collection_hub else {
            return;
        };
        cst_collect::emit_collected!(
            hub,
            cst_collect::EventDomain::Server,
            level,
            "inbox.state_changed",
            format!("会话收件箱状态流转：{status_label}") => |d| {
                let mut draft = d
                    .with_session_id(Some(self.session_id.clone()))
                    .with_http_request_id(crate::routes::current_http_request_id())
                    .with_attributes(cst_collect::CollectedPayload::server(
                        cst_collect::ServerAttributes {
                            inbox_item_id: Some(item_id.to_owned()),
                            inbox_status: Some(status_label.to_owned()),
                            ..Default::default()
                        },
                    ));
                if let Some(m) = err_msg {
                    draft = draft.with_error(cst_collect::ErrorDetail::new("inbox_delivery_error", m));
                }
                draft
            }
        );
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn file_path(&self) -> &Path {
        &self.file
    }

    pub async fn unresolved_count(&self) -> usize {
        let mut guard = self.serial.lock().await;
        match self.ensure_loaded(&mut guard).await {
            Ok(snap) => snap.unresolved_count(),
            Err(_) => 0,
        }
    }

    async fn ensure_loaded<'a>(
        &self,
        guard: &'a mut Option<InboxSnapshot>,
    ) -> Result<&'a mut InboxSnapshot, InboxError> {
        if guard.is_none() {
            let path = self.file.clone();
            let mut loaded = tokio::task::spawn_blocking(move || match fs::read(&path) {
                Ok(bytes) => {
                    let parsed: InboxSnapshot = serde_json::from_slice(&bytes)
                        .map_err(|_| InboxError::Corrupted("输入收件箱损坏".to_owned()))?;
                    if !is_valid_snapshot(&parsed) {
                        return Err(InboxError::Corrupted("输入收件箱损坏".to_owned()));
                    }
                    Ok(parsed)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(InboxSnapshot::default()),
                Err(err) => Err(InboxError::Storage(StorageError::from_io(
                    &err,
                    "读取输入收件箱",
                ))),
            })
            .await
            .map_err(|_| InboxError::Corrupted("读取输入收件箱任务异常结束".to_owned()))??;
            let mut recovered = false;
            let mut recovered_delivered = false;
            for item in &mut loaded.items {
                if item.status == ItemStatus::Delivering {
                    recovered = true;
                    if self.executor.was_accepted(&item.id) {
                        item.status = ItemStatus::Delivered;
                        item.uncertain = None;
                        item.error = None;
                        for img in &mut item.images {
                            img.env_context = None;
                        }
                        recovered_delivered = true;
                    } else {
                        item.status = ItemStatus::Failed;
                        item.uncertain = Some(true);
                        item.error = Some("上次投递中断，请核对会话后取回或移除消息。".to_owned());
                    }
                }
            }
            if recovered {
                loaded.version += 1;
                self.save_locked(guard, loaded.clone()).await?;
                if recovered_delivered {
                    self.prune_unreferenced_images_locked(&loaded, None).await;
                }
            } else {
                *guard = Some(loaded);
            }
        }
        Ok(guard.as_mut().expect("initialized"))
    }

    async fn save_locked(
        &self,
        slot: &mut Option<InboxSnapshot>,
        next: InboxSnapshot,
    ) -> Result<(), InboxError> {
        atomic_write_json(&self.file, &next, "保存输入收件箱")
            .await
            .map_err(InboxError::Storage)?;
        *slot = Some(next.clone());
        if let Some(cb) = &self.on_change {
            cb(next);
        }
        Ok(())
    }

    pub async fn snapshot(&self) -> Result<InboxSnapshot, InboxError> {
        let mut guard = self.serial.lock().await;
        let current = self.ensure_loaded(&mut guard).await?;
        Ok(current.clone())
    }

    /// Returns true if the inbox has any `Pending` or `Delivering` items or active delivery tasks.
    pub async fn has_active_or_pending(&self) -> bool {
        if self.in_flight_count.load(Ordering::SeqCst) > 0 || self.prompting.load(Ordering::SeqCst)
        {
            return true;
        }
        let mut guard = self.serial.lock().await;
        let Ok(current) = self.ensure_loaded(&mut guard).await else {
            return false;
        };
        current.items.iter().any(|item| {
            matches!(item.status, ItemStatus::Pending | ItemStatus::Delivering)
                && item.uncertain != Some(true)
        })
    }

    pub async fn has_delivering(&self) -> Result<bool, InboxError> {
        let snap = self.snapshot().await?;
        Ok(snap
            .items
            .iter()
            .any(|item| item.status == ItemStatus::Delivering))
    }

    /// Atomically accepts raw JSON images and registers the inbox item under the SAME `serial`
    /// mutex that guards background delivery/cancellation attachment pruning (`P0-08`).
    pub async fn accept_with_raw_images(
        &self,
        id: &str,
        text: &str,
        delivery: Delivery,
        raw_images: &serde_json::Value,
        skill: Option<String>,
    ) -> Result<InboxItem, InboxError> {
        if let Some(ref s) = skill
            && !SKILL_NAMES.contains(&s.as_str())
        {
            return Err(InboxError::InvalidInput("技能名称无效".to_owned()));
        }
        if !is_valid_session_id_key(id) || text.chars().count() > MAX_MESSAGE_TEXT_CHARS {
            return Err(InboxError::InvalidInput("消息格式无效".to_owned()));
        }
        let mut guard = self.serial.lock().await;
        // Load & run any cold-start recovery pruning BEFORE staging new attachment bytes on disk,
        // otherwise cold-start `prune_unreferenced_images_locked` would delete the new image.
        let _ = self.ensure_loaded(&mut guard).await?;
        let images = if let Some(ref store) = self.image_store {
            store
                .accept(&self.session_id, raw_images)
                .await
                .map_err(|err| match err {
                    crate::session::attachments::AttachmentError::InvalidInput(m) => {
                        InboxError::InvalidInput(m)
                    }
                    crate::session::attachments::AttachmentError::Storage(s) => {
                        InboxError::Storage(s)
                    }
                    crate::session::attachments::AttachmentError::NotFound => {
                        InboxError::InvalidInput("图片附件不存在".to_owned())
                    }
                })?
        } else {
            Vec::new()
        };
        let staged_ids: HashSet<String> = images.iter().map(|img| img.id.clone()).collect();
        let res = self
            .accept_locked(&mut guard, id, text, delivery, images, skill)
            .await;
        match res {
            Ok(item) => {
                // If an idempotent duplicate hit an already-delivered item that no longer
                // references the newly written bytes, prune any unreferenced staged IDs now.
                if !staged_ids.is_empty()
                    && let Some(snap) = guard.as_ref()
                {
                    let snap_clone = snap.clone();
                    self.prune_unreferenced_images_locked(&snap_clone, Some(staged_ids))
                        .await;
                }
                drop(guard);
                self.schedule();
                Ok(item)
            }
            Err(err) => {
                if !staged_ids.is_empty()
                    && let Some(snap) = guard.as_ref()
                {
                    let snap_clone = snap.clone();
                    self.prune_unreferenced_images_locked(&snap_clone, Some(staged_ids))
                        .await;
                }
                Err(err)
            }
        }
    }

    pub async fn accept(
        &self,
        id: &str,
        text: &str,
        delivery: Delivery,
        images: Vec<ImageRef>,
        skill: Option<String>,
    ) -> Result<InboxItem, InboxError> {
        let item = {
            let mut guard = self.serial.lock().await;
            self.accept_locked(&mut guard, id, text, delivery, images, skill)
                .await?
        };
        self.schedule();
        Ok(item)
    }

    async fn accept_locked(
        &self,
        guard: &mut Option<InboxSnapshot>,
        id: &str,
        text: &str,
        delivery: Delivery,
        images: Vec<ImageRef>,
        skill: Option<String>,
    ) -> Result<InboxItem, InboxError> {
        if let Some(ref s) = skill
            && !SKILL_NAMES.contains(&s.as_str())
        {
            return Err(InboxError::InvalidInput("技能名称无效".to_owned()));
        }
        let char_count = text.chars().count();
        if !is_valid_session_id_key(id)
            || (text.trim().is_empty() && images.is_empty() && skill.is_none())
            || char_count > MAX_MESSAGE_TEXT_CHARS
        {
            return Err(InboxError::InvalidInput("消息格式无效".to_owned()));
        }

        let current = self.ensure_loaded(guard).await?.clone();
        if let Some(existing) = current.items.iter().find(|entry| entry.id == id) {
            let images_match = existing.images.len() == images.len()
                && existing.images.iter().zip(images.iter()).all(|(a, b)| {
                    a.id == b.id
                        && a.mime_type == b.mime_type
                        && a.bytes == b.bytes
                        && (matches!(
                            existing.status,
                            ItemStatus::Delivered | ItemStatus::Cancelled
                        ) || a.env_context == b.env_context)
                });
            if existing.accepted_text != text
                || existing.accepted_delivery != delivery
                || !images_match
                || existing.skill != skill
            {
                return Err(InboxError::Conflict("消息 ID 已用于其他内容".to_owned()));
            }
            return Ok(existing.clone());
        }

        let direct = delivery == Delivery::Queue
            && !current.paused
            && !self.prompting.load(Ordering::SeqCst)
            && !self.executor.is_busy()
            && !current
                .items
                .iter()
                .any(|entry| matches!(entry.status, ItemStatus::Pending | ItemStatus::Delivering));
        let added = InboxItem {
            id: id.to_owned(),
            sequence: current.next_sequence,
            text: text.to_owned(),
            delivery: if direct {
                ItemDelivery::Direct
            } else {
                ItemDelivery::from(delivery)
            },
            accepted_text: text.to_owned(),
            accepted_delivery: delivery,
            images,
            skill,
            status: ItemStatus::Pending,
            uncertain: None,
            error: None,
            accepted_at: now_ms(),
        };
        let mut items = current.items;
        items.push(added.clone());
        let next = InboxSnapshot {
            version: current.version + 1,
            next_sequence: current.next_sequence + 1,
            paused: false,
            items,
        };
        self.save_locked(guard, next).await?;
        Ok(added)
    }

    pub async fn pause(&self) -> Result<(), InboxError> {
        let mut guard = self.serial.lock().await;
        let current = self.ensure_loaded(&mut guard).await?.clone();
        // Demote any not-yet-dispatched `Pending + Steer` back to `Queue` so pausing/stopping
        // never leaves an uneditable spinning "打断中" row in a paused inbox.
        let items = current
            .items
            .into_iter()
            .map(|mut item| {
                if item.status == ItemStatus::Pending && item.delivery == ItemDelivery::Steer {
                    item.delivery = ItemDelivery::Queue;
                }
                item
            })
            .collect();
        let next = InboxSnapshot {
            version: current.version + 1,
            next_sequence: current.next_sequence,
            paused: true,
            items,
        };
        self.save_locked(&mut guard, next).await
    }

    pub async fn change(
        &self,
        id: &str,
        version: u64,
        edit: QueueEdit,
    ) -> Result<InboxSnapshot, InboxError> {
        let result = {
            let mut guard = self.serial.lock().await;
            let current = self.ensure_loaded(&mut guard).await?.clone();
            if current.version != version {
                return Err(InboxError::Conflict("队列已更新，请重新读取".to_owned()));
            }
            let Some(target) = current.items.iter().find(|item| item.id == id) else {
                return Err(InboxError::Conflict("条目已投递或不存在".to_owned()));
            };
            if !matches!(target.status, ItemStatus::Pending | ItemStatus::Failed) {
                return Err(InboxError::Conflict("条目已投递或不存在".to_owned()));
            }
            if edit.retry && (target.status != ItemStatus::Failed || target.uncertain == Some(true))
            {
                return Err(InboxError::Conflict(
                    "仅确认未送达的失败条目可以重试".to_owned(),
                ));
            }
            if edit.delivery.is_some() && target.status != ItemStatus::Pending {
                return Err(InboxError::Conflict("失败条目请先重试".to_owned()));
            }
            if edit.retry && edit.remove {
                return Err(InboxError::InvalidInput("操作无效".to_owned()));
            }
            if let Some(ref new_text) = edit.text
                && ((new_text.trim().is_empty()
                    && target.images.is_empty()
                    && target.skill.is_none())
                    || new_text.chars().count() > MAX_MESSAGE_TEXT_CHARS)
            {
                return Err(InboxError::InvalidInput("消息格式无效".to_owned()));
            }

            let mut released: HashSet<String> = HashSet::new();
            let items = current
                .items
                .into_iter()
                .map(|mut item| {
                    if item.id == id {
                        if let Some(ref t) = edit.text {
                            item.text = t.clone();
                        }
                        if edit.retry && item.delivery == ItemDelivery::Direct {
                            item.delivery = ItemDelivery::Queue;
                        } else if let Some(d) = edit.delivery {
                            item.delivery = ItemDelivery::from(d);
                        }
                        if edit.remove || edit.retry {
                            item.status = if edit.remove {
                                for img in &mut item.images {
                                    released.insert(img.id.clone());
                                    img.env_context = None;
                                }
                                ItemStatus::Cancelled
                            } else {
                                ItemStatus::Pending
                            };
                            item.uncertain = None;
                            item.error = None;
                        }
                    }
                    item
                })
                .collect();

            let next = InboxSnapshot {
                version: version + 1,
                next_sequence: current.next_sequence,
                paused: if edit.retry { false } else { current.paused },
                items,
            };
            self.save_locked(&mut guard, next.clone()).await?;
            if edit.remove {
                self.executor.release_input(id);
                self.prune_unreferenced_images_locked(&next, Some(released))
                    .await;
                self.emit_inbox_transition(id, "cancelled", cst_collect::SeverityLevel::Info, None);
            } else if edit.retry {
                self.emit_inbox_transition(id, "pending", cst_collect::SeverityLevel::Info, None);
            }
            next
        };
        self.schedule();
        Ok(result)
    }

    pub async fn reorder(&self, ids: &[String], version: u64) -> Result<InboxSnapshot, InboxError> {
        let mut guard = self.serial.lock().await;
        let current = self.ensure_loaded(&mut guard).await?.clone();
        if current.version != version {
            return Err(InboxError::Conflict("队列已更新，请重新读取".to_owned()));
        }
        let pending: Vec<InboxItem> = current
            .items
            .iter()
            .filter(|item| {
                item.status == ItemStatus::Pending && item.delivery == ItemDelivery::Queue
            })
            .cloned()
            .collect();
        let unique_ids: HashSet<&String> = ids.iter().collect();
        if ids.len() != pending.len()
            || unique_ids.len() != ids.len()
            || pending.iter().any(|item| !unique_ids.contains(&item.id))
        {
            return Err(InboxError::Conflict("排序条目与当前队列不一致".to_owned()));
        }

        let ordered: Vec<InboxItem> = ids
            .iter()
            .filter_map(|id| pending.iter().find(|item| &item.id == id).cloned())
            .collect();
        let slot_ids: HashSet<String> = pending.into_iter().map(|i| i.id).collect();
        let mut ordered_iter = ordered.into_iter();
        let items = current
            .items
            .into_iter()
            .map(|item| {
                if slot_ids.contains(&item.id) {
                    ordered_iter.next().unwrap_or(item)
                } else {
                    item
                }
            })
            .collect();

        let next = InboxSnapshot {
            version: version + 1,
            next_sequence: current.next_sequence,
            paused: current.paused,
            items,
        };
        self.save_locked(&mut guard, next.clone()).await?;
        Ok(next)
    }

    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let dispatching = self.coord.lock().expect("dispatch coord").dispatching;
            if !dispatching && self.in_flight_count.load(Ordering::SeqCst) == 0 {
                break;
            }
            notified.await;
        }
        let _guard = self.serial.lock().await;
        for id in self.coord.lock().unwrap().awaiting_steers.drain() {
            self.executor.release_input(&id);
        }
    }

    pub fn wake(&self) {
        self.schedule();
    }

    fn schedule(&self) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut coord = self.coord.lock().expect("dispatch coord");
            if coord.dispatching {
                coord.wake_requested = true;
                return;
            }
            coord.dispatching = true;
        }

        let inbox = self.clone();
        tokio::spawn(async move {
            loop {
                inbox.drain().await;
                let mut coord = inbox.coord.lock().expect("dispatch coord");
                if coord.wake_requested && !inbox.closed.load(Ordering::SeqCst) {
                    coord.wake_requested = false;
                    continue;
                }
                coord.dispatching = false;
                break;
            }
            inbox.idle_notify.notify_waiters();
        });
    }

    async fn drain(&self) {
        while !self.closed.load(Ordering::SeqCst) {
            let next_step = {
                let mut guard = self.serial.lock().await;
                let Ok(current_ref) = self.ensure_loaded(&mut guard).await else {
                    return;
                };
                // A steer returns as soon as it enters the model queue. Reconcile on user
                // commit and on settlement, even while dispatch is paused after Stop.
                let mut current = current_ref.clone();
                let mut finished = Vec::new();
                let mut released = HashSet::new();
                let mut rolled_back_to_pending = Vec::new();
                {
                    let coord = self.coord.lock().expect("dispatch coord");
                    if !coord.awaiting_steers.is_empty() {
                        let streaming = self.executor.is_streaming();
                        for entry in &mut current.items {
                            if !coord.awaiting_steers.contains(&entry.id) {
                                continue;
                            }
                            if self.executor.was_accepted(&entry.id) {
                                entry.status = ItemStatus::Delivered;
                                for img in &mut entry.images {
                                    released.insert(img.id.clone());
                                    img.env_context = None;
                                }
                            } else if !streaming {
                                if current.paused {
                                    entry.status = ItemStatus::Failed;
                                    entry.error = Some(STEER_TURN_ENDED_ERROR.to_owned());
                                    for img in &entry.images {
                                        released.insert(img.id.clone());
                                    }
                                } else {
                                    // Turn ended naturally before the queued steer was consumed:
                                    // roll back to Pending so it immediately runs as the next prompt.
                                    entry.status = ItemStatus::Pending;
                                    entry.uncertain = None;
                                    entry.error = None;
                                    rolled_back_to_pending.push(entry.id.clone());
                                }
                            } else {
                                continue;
                            }
                            finished.push(entry.id.clone());
                        }
                    }
                }
                if !finished.is_empty() {
                    current.version += 1;
                    if self.save_locked(&mut guard, current.clone()).await.is_err() {
                        return;
                    }
                    if !released.is_empty() {
                        self.prune_unreferenced_images_locked(&current, Some(released))
                            .await;
                    }
                    let mut coord = self.coord.lock().expect("dispatch coord");
                    for id in finished {
                        self.executor.release_input(&id);
                        coord.awaiting_steers.remove(&id);
                    }
                    drop(coord);
                    for id in rolled_back_to_pending {
                        self.emit_inbox_transition(
                            &id,
                            "pending",
                            cst_collect::SeverityLevel::Debug,
                            None,
                        );
                    }
                }
                if current.paused {
                    None
                } else {
                    let session_busy = self.executor.is_busy();
                    let streaming = self.executor.is_streaming();
                    let is_prompting = self.prompting.load(Ordering::SeqCst);
                    // Wait for the initial prompt's attachment preparation before allowing steer to overtake it.
                    if is_prompting && !session_busy {
                        None
                    } else {
                        let busy = is_prompting || session_busy;
                        if busy
                            && current.items.iter().any(|item| {
                                item.status == ItemStatus::Pending
                                    && item.delivery == ItemDelivery::Direct
                            })
                        {
                            let items = current
                                .items
                                .into_iter()
                                .map(|mut item| {
                                    if item.status == ItemStatus::Pending
                                        && item.delivery == ItemDelivery::Direct
                                    {
                                        item.delivery = ItemDelivery::Queue;
                                    }
                                    item
                                })
                                .collect();
                            let updated = InboxSnapshot {
                                version: current.version + 1,
                                next_sequence: current.next_sequence,
                                paused: current.paused,
                                items,
                            };
                            if self.save_locked(&mut guard, updated).await.is_err() {
                                return;
                            }
                            self.coord.lock().expect("dispatch coord").wake_requested = true;
                            None
                        } else if busy && !streaming {
                            // Session is settling/compacting/running bash without an active agent stream:
                            // wait until idle instead of dispatching a steer that cannot enter a closed turn.
                            None
                        } else {
                            let candidate = if busy {
                                current.items.iter().find(|item| {
                                    item.status == ItemStatus::Pending
                                        && item.uncertain != Some(true)
                                        && item.delivery == ItemDelivery::Steer
                                })
                            } else {
                                // Never let a queued steer overtake an initial idle `Direct` prompt,
                                // while still running promoted `Steer` items ahead of older `Queue` items.
                                current
                                    .items
                                    .iter()
                                    .find(|item| {
                                        item.status == ItemStatus::Pending
                                            && item.uncertain != Some(true)
                                            && item.delivery == ItemDelivery::Direct
                                    })
                                    .or_else(|| {
                                        current.items.iter().find(|item| {
                                            item.status == ItemStatus::Pending
                                                && item.uncertain != Some(true)
                                                && item.delivery == ItemDelivery::Steer
                                        })
                                    })
                                    .or_else(|| {
                                        current.items.iter().find(|item| {
                                            item.status == ItemStatus::Pending
                                                && item.uncertain != Some(true)
                                        })
                                    })
                            }
                            .cloned();
                            match candidate {
                                Some(mut item) => {
                                    item.status = ItemStatus::Delivering;
                                    let items = current
                                        .items
                                        .into_iter()
                                        .map(|entry| {
                                            if entry.id == item.id {
                                                item.clone()
                                            } else {
                                                entry
                                            }
                                        })
                                        .collect();
                                    let updated = InboxSnapshot {
                                        version: current.version + 1,
                                        next_sequence: current.next_sequence,
                                        paused: current.paused,
                                        items,
                                    };
                                    if self.save_locked(&mut guard, updated).await.is_err() {
                                        return;
                                    }
                                    self.emit_inbox_transition(
                                        &item.id,
                                        "delivering",
                                        cst_collect::SeverityLevel::Debug,
                                        None,
                                    );
                                    Some((item, busy))
                                }
                                None => None,
                            }
                        }
                    }
                }
            };

            let Some((item, busy)) = next_step else {
                return;
            };

            let steering = busy && item.delivery == ItemDelivery::Steer;
            if !steering {
                self.prompting.store(true, Ordering::SeqCst);
            }
            self.in_flight_count.fetch_add(1, Ordering::SeqCst);

            let inbox = self.clone();
            let task = tokio::spawn(async move {
                let delivered = inbox.deliver(item, steering).await;
                if !steering {
                    inbox.prompting.store(false, Ordering::SeqCst);
                }
                inbox.in_flight_count.fetch_sub(1, Ordering::SeqCst);
                inbox.idle_notify.notify_waiters();
                if delivered {
                    inbox.schedule();
                }
                delivered
            });

            if steering {
                if !task.await.unwrap_or(false) {
                    return;
                }
            } else {
                // Allow the drain loop to re-check for incoming `steer` items while `prompt` runs in background.
                tokio::task::yield_now().await;
            }
        }
    }

    async fn deliver(&self, item: InboxItem, steering: bool) -> bool {
        let exec_res = if steering {
            self.executor
                .steer(
                    item.text.clone(),
                    item.images.clone(),
                    item.skill.clone(),
                    item.id.clone(),
                )
                .await
        } else {
            self.executor
                .prompt(
                    item.text.clone(),
                    item.images.clone(),
                    item.skill.clone(),
                    item.id.clone(),
                )
                .await
        };

        if steering && exec_res.is_ok() && !self.executor.was_accepted(&item.id) {
            self.coord
                .lock()
                .expect("dispatch coord")
                .awaiting_steers
                .insert(item.id);
            return true;
        }
        let accepted = exec_res.is_ok() || self.executor.was_accepted(&item.id);
        self.executor.release_input(&item.id);
        let error = exec_res
            .err()
            .map(|msg| msg.chars().take(500).collect::<String>());
        let mut guard = self.serial.lock().await;
        let Ok(current) = self.ensure_loaded(&mut guard).await else {
            return false;
        };
        let mut updated = current.clone();
        updated.version += 1;
        let rolled_back_for_turn_end = steering
            && !accepted
            && !updated.paused
            && !self.executor.is_streaming()
            && error.as_deref() == Some(STEER_TURN_ENDED_ERROR);
        let mut released: HashSet<String> = HashSet::new();
        if let Some(entry) = updated.items.iter_mut().find(|entry| entry.id == item.id) {
            entry.status = if accepted {
                for img in &mut entry.images {
                    released.insert(img.id.clone());
                    img.env_context = None;
                }
                ItemStatus::Delivered
            } else if rolled_back_for_turn_end {
                ItemStatus::Pending
            } else {
                ItemStatus::Failed
            };
            entry.uncertain = None;
            entry.error = if accepted || rolled_back_for_turn_end {
                None
            } else {
                error.clone()
            };
        }
        if self.save_locked(&mut guard, updated.clone()).await.is_err() {
            return false;
        }
        if accepted {
            self.prune_unreferenced_images_locked(&updated, Some(released))
                .await;
        }
        let status_label = if accepted {
            "delivered"
        } else if rolled_back_for_turn_end {
            "pending"
        } else {
            "failed"
        };
        self.emit_inbox_transition(
            &item.id,
            status_label,
            if error.is_some() && !rolled_back_for_turn_end {
                cst_collect::SeverityLevel::Warn
            } else {
                cst_collect::SeverityLevel::Info
            },
            if rolled_back_for_turn_end {
                None
            } else {
                error.as_deref()
            },
        );
        true
    }
}

fn is_valid_snapshot(snapshot: &InboxSnapshot) -> bool {
    snapshot
        .items
        .iter()
        .all(|item| is_valid_session_id_key(&item.id))
}
