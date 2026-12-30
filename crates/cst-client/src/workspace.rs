use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ClientError;

pub use cst_os::{MAX_IMAGE_DIMENSION_PX, MAX_SINGLE_DECODED_BYTES, MAX_SUBMISSION_IMAGE_BYTES};
/// Global retained compressed-byte budget across all live client image handles (`48 MiB`).
pub const DEFAULT_GLOBAL_IMAGE_BUDGET_BYTES: usize = 48 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceView {
    #[default]
    Gui,
    Tui,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DraftKey {
    NewSession,
    Session(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SendMode {
    #[default]
    Direct,
    Queue,
    Steer,
}

impl SendMode {
    pub fn as_api_delivery(self) -> &'static str {
        match self {
            Self::Direct | Self::Queue => "queue",
            Self::Steer => "steer",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InlineToken {
    Command { raw: String, name: String },
    FileRef { path: String, display_name: String },
}

static NEXT_IMAGE_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

struct ImageEntryInner {
    sha256: String,
    mime_type: String,
    file_name: Option<String>,
    compressed_bytes: Arc<[u8]>,
    width: u32,
    height: u32,
    charged_bytes: usize,
    pool: Weak<Mutex<PoolInner>>,
}

impl Drop for ImageEntryInner {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade()
            && let Ok(mut guard) = pool.lock()
        {
            if guard
                .entries
                .get(&self.sha256)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
            {
                guard.entries.remove(&self.sha256);
            }
            guard.used_bytes = guard.used_bytes.saturating_sub(self.charged_bytes);
        }
    }
}

/// Reference-counted image attachment handle shared across `ComposerDraft`, `SessionOutbox`,
/// floating capture dock, and image preview.
///
/// Immutable image bytes are deduplicated by `sha256` inside `ImageBudgetPool`, while per-instance
/// metadata (`env_context`, `capture_id`, `staged_path`) lives strictly on the handle instance so
/// identical image bytes never share or leak environment context across attachments (`P0-07`).
#[derive(Clone)]
pub struct SharedImageHandle {
    inner: Arc<ImageEntryInner>,
    instance_id: u64,
    env_context: Option<Arc<serde_json::Value>>,
    capture_id: Option<Arc<str>>,
    staged_path: Option<Arc<str>>,
    tui_path_bound: bool,
}

impl std::fmt::Debug for SharedImageHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedImageHandle")
            .field("instance_id", &self.instance_id)
            .field("sha256", &self.inner.sha256)
            .field("mime_type", &self.inner.mime_type)
            .field("width", &self.inner.width)
            .field("height", &self.inner.height)
            .field("compressed_len", &self.inner.compressed_bytes.len())
            .field("charged_bytes", &self.inner.charged_bytes)
            .field("has_env_context", &self.env_context.is_some())
            .field("capture_id", &self.capture_id)
            .finish()
    }
}

impl PartialEq for SharedImageHandle {
    fn eq(&self, other: &Self) -> bool {
        self.inner.sha256 == other.inner.sha256
            && self.env_context == other.env_context
            && self.capture_id == other.capture_id
            && self.staged_path == other.staged_path
            && self.tui_path_bound == other.tui_path_bound
    }
}
impl Eq for SharedImageHandle {}

impl SharedImageHandle {
    fn new_instance(
        inner: Arc<ImageEntryInner>,
        env_context: Option<serde_json::Value>,
        capture_id: Option<String>,
        staged_path: Option<String>,
    ) -> Self {
        Self {
            inner,
            instance_id: NEXT_IMAGE_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            env_context: env_context.map(Arc::new),
            capture_id: capture_id.map(Arc::from),
            staged_path: staged_path.map(Arc::from),
            tui_path_bound: false,
        }
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn sha256(&self) -> &str {
        &self.inner.sha256
    }

    pub fn mime_type(&self) -> &str {
        &self.inner.mime_type
    }

    pub fn file_name(&self) -> Option<&str> {
        self.inner.file_name.as_deref()
    }

    pub fn compressed_bytes(&self) -> &[u8] {
        &self.inner.compressed_bytes
    }

    pub fn compressed_len(&self) -> usize {
        self.inner.compressed_bytes.len()
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.inner.width, self.inner.height)
    }

    pub fn decoded_rgba_bytes(&self) -> usize {
        (self.inner.width as usize)
            .saturating_mul(self.inner.height as usize)
            .saturating_mul(4)
    }

    pub fn charged_bytes(&self) -> usize {
        self.inner.charged_bytes
    }

    pub fn env_context(&self) -> Option<serde_json::Value> {
        self.env_context.as_deref().cloned()
    }

    pub fn has_env_context(&self) -> bool {
        self.env_context.is_some()
    }

    /// Removes `env_context` on THIS handle instance only (never mutates other clones or pool entries).
    pub fn clear_env_context(&mut self) {
        self.env_context = None;
    }

    /// Returns a cloned handle sharing the same compressed bytes but without `env_context`.
    pub fn without_env_context(&self) -> Self {
        let mut cloned = self.clone();
        cloned.env_context = None;
        cloned
    }

    /// Marks this handle as path-bound inside the TUI editor (env text already pasted verbatim).
    pub fn into_tui_path_bound(mut self) -> Self {
        self.env_context = None;
        self.tui_path_bound = true;
        self
    }

    pub fn is_tui_path_bound(&self) -> bool {
        self.tui_path_bound
    }

    pub fn capture_id(&self) -> Option<&str> {
        self.capture_id.as_deref()
    }

    pub fn staged_path(&self) -> Option<&str> {
        self.staged_path.as_deref()
    }

    pub fn to_base64_payload(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "mimeType".to_owned(),
            serde_json::Value::String(self.inner.mime_type.clone()),
        );
        obj.insert(
            "data".to_owned(),
            serde_json::Value::String(STANDARD.encode(&self.inner.compressed_bytes)),
        );
        if let Some(ctx) = self.env_context.as_deref() {
            obj.insert("envContext".to_owned(), ctx.clone());
        }
        serde_json::Value::Object(obj)
    }
}

struct PoolInner {
    budget_bytes: usize,
    used_bytes: usize,
    entries: BTreeMap<String, Weak<ImageEntryInner>>,
}

/// Enforces format validation, single-image dimension caps, and the global `48 MiB` image memory budget.
pub struct ImageBudgetPool {
    inner: Arc<Mutex<PoolInner>>,
}

impl Default for ImageBudgetPool {
    fn default() -> Self {
        Self::with_budget(DEFAULT_GLOBAL_IMAGE_BUDGET_BYTES)
    }
}

impl ImageBudgetPool {
    pub fn with_budget(budget_bytes: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PoolInner {
                budget_bytes,
                used_bytes: 0,
                entries: BTreeMap::new(),
            })),
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.inner.lock().expect("image pool lock").used_bytes
    }

    pub fn budget_bytes(&self) -> usize {
        self.inner.lock().expect("image pool lock").budget_bytes
    }

    pub fn admit_image(
        &self,
        bytes: Vec<u8>,
        file_name: Option<String>,
    ) -> Result<SharedImageHandle, ClientError> {
        if bytes.is_empty() {
            return Err(ClientError::InvalidImage("图片内容为空。".into()));
        }
        if bytes.len() > MAX_SUBMISSION_IMAGE_BYTES {
            return Err(ClientError::ImageBudgetExceeded(
                "单张图片原始体积超过 12 MiB 上限。".into(),
            ));
        }

        let (format, mime_type) = detect_supported_image_format(&bytes)?;
        let reader = ImageReader::with_format(Cursor::new(&bytes), format);
        let (width, height) = reader
            .into_dimensions()
            .map_err(|_| ClientError::InvalidImage("图片头损坏或尺寸无法解析。".into()))?;
        if width == 0 || height == 0 {
            return Err(ClientError::InvalidImage("图片尺寸无效。".into()));
        }
        if width > MAX_IMAGE_DIMENSION_PX || height > MAX_IMAGE_DIMENSION_PX {
            return Err(ClientError::ImageBudgetExceeded(format!(
                "图片像素尺寸（{width}×{height}）超过 {MAX_IMAGE_DIMENSION_PX}×{MAX_IMAGE_DIMENSION_PX} 安全上限。"
            )));
        }

        let decoded_rgba_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| ClientError::ImageBudgetExceeded("图片解码内存溢出。".into()))?;
        if decoded_rgba_bytes > MAX_SINGLE_DECODED_BYTES {
            return Err(ClientError::ImageBudgetExceeded(
                "单张图片解码位图内存超出上限，请缩小分辨率后再添加。".into(),
            ));
        }

        // `ImageEntryInner` 仅常驻压缩后的原始图像字节，解码位图按需在绘制或灯箱阶段临时生成；
        // 全局 48 MiB 预算按实际常驻压缩体积记账，避免 2K 高清压缩图按 14 MiB 未压缩位图重复扣额。
        let charged_bytes = bytes.len();

        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let mut guard = self.inner.lock().expect("image pool lock");
        if let Some(existing) = guard.entries.get(&sha256).and_then(Weak::upgrade) {
            return Ok(SharedImageHandle::new_instance(existing, None, None, None));
        }

        if guard.used_bytes.saturating_add(charged_bytes) > guard.budget_bytes {
            return Err(ClientError::ImageBudgetExceeded(
                "待发与预览图片占用的总内存已达 48 MiB 上限，请先发送或移除部分图片。".into(),
            ));
        }

        let entry = Arc::new(ImageEntryInner {
            sha256: sha256.clone(),
            mime_type: mime_type.to_owned(),
            file_name,
            compressed_bytes: Arc::from(bytes.into_boxed_slice()),
            width,
            height,
            charged_bytes,
            pool: Arc::downgrade(&self.inner),
        });
        guard.used_bytes += charged_bytes;
        guard.entries.insert(sha256, Arc::downgrade(&entry));
        Ok(SharedImageHandle::new_instance(entry, None, None, None))
    }

    pub fn admit_image_with_context(
        &self,
        bytes: Vec<u8>,
        file_name: Option<String>,
        env_context: Option<serde_json::Value>,
    ) -> Result<SharedImageHandle, ClientError> {
        self.admit_captured_image(bytes, file_name, env_context, None, None)
    }

    pub fn admit_captured_image(
        &self,
        bytes: Vec<u8>,
        file_name: Option<String>,
        env_context: Option<serde_json::Value>,
        capture_id: Option<String>,
        staged_path: Option<String>,
    ) -> Result<SharedImageHandle, ClientError> {
        let base = self.admit_image(bytes, file_name)?;
        Ok(SharedImageHandle::new_instance(
            base.inner,
            env_context,
            capture_id,
            staged_path,
        ))
    }
}

fn detect_supported_image_format(bytes: &[u8]) -> Result<(ImageFormat, &'static str), ClientError> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Ok((ImageFormat::Png, "image/png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Ok((ImageFormat::Jpeg, "image/jpeg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Ok((ImageFormat::Gif, "image/gif"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Ok((ImageFormat::WebP, "image/webp"))
    } else {
        Err(ClientError::InvalidImage(
            "仅支持 PNG、JPEG、GIF 或 WebP 格式图片。".into(),
        ))
    }
}

/// UI-agnostic composer draft shared between GUI (`cst-desktop`) and Phase 10 `cst-tui`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerDraft {
    pub text: String,
    pub tokens: Vec<InlineToken>,
    pub images: Vec<SharedImageHandle>,
    pub send_mode: SendMode,
    pub cursor_char_offset: usize,
    pub selected_provider: Option<String>,
    pub selected_model_id: Option<String>,
    pub selected_thinking_level: Option<String>,
}

impl ComposerDraft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.tokens.is_empty() && self.images.is_empty()
    }

    pub fn has_unsent_content(&self) -> bool {
        !self.is_empty()
    }

    pub fn total_compressed_image_bytes(&self) -> usize {
        self.images
            .iter()
            .map(SharedImageHandle::compressed_len)
            .sum()
    }

    pub fn attach_image(&mut self, handle: SharedImageHandle) -> Result<(), ClientError> {
        let next_compressed = self
            .total_compressed_image_bytes()
            .saturating_add(handle.compressed_len());
        if next_compressed > MAX_SUBMISSION_IMAGE_BYTES {
            return Err(ClientError::ImageBudgetExceeded(
                "单次发送的图片原始字节合计不能超过 12 MiB。".into(),
            ));
        }
        self.images.push(handle);
        Ok(())
    }

    pub fn skill_name(&self) -> Option<&str> {
        self.tokens.iter().find_map(|tok| match tok {
            InlineToken::Command { name, .. } => name.strip_prefix("/skill:"),
            InlineToken::FileRef { .. } => None,
        })
    }
}

/// Shared workspace state owned across GUI and built-in TUI views within one process window.
pub struct WorkspaceState {
    active_view: WorkspaceView,
    active_session_id: Option<String>,
    activation_generation: u64,
    drafts: BTreeMap<DraftKey, ComposerDraft>,
    edit_revisions: BTreeMap<DraftKey, u64>,
    next_edit_rev: u64,
    home_model_revision: u64,
    image_pool: Arc<ImageBudgetPool>,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self::new(Arc::new(ImageBudgetPool::default()))
    }
}

impl WorkspaceState {
    pub fn new(image_pool: Arc<ImageBudgetPool>) -> Self {
        Self {
            active_view: WorkspaceView::Gui,
            active_session_id: None,
            activation_generation: 0,
            drafts: BTreeMap::new(),
            edit_revisions: BTreeMap::new(),
            next_edit_rev: 1,
            home_model_revision: 0,
            image_pool,
        }
    }

    fn bump_edit_rev(&mut self, key: &DraftKey) -> u64 {
        let rev = self.next_edit_rev;
        self.next_edit_rev = self.next_edit_rev.wrapping_add(1);
        self.edit_revisions.insert(key.clone(), rev);
        rev
    }

    pub fn draft_edit_revision(&self, key: &DraftKey) -> u64 {
        self.edit_revisions.get(key).copied().unwrap_or(0)
    }

    pub fn image_pool(&self) -> &Arc<ImageBudgetPool> {
        &self.image_pool
    }

    pub fn active_view(&self) -> WorkspaceView {
        self.active_view
    }

    pub fn active_session_id(&self) -> Option<&str> {
        self.active_session_id.as_deref()
    }

    pub fn activation_generation(&self) -> u64 {
        self.activation_generation
    }

    pub fn invalidate_activation_intent(&mut self) {
        self.activation_generation = self.activation_generation.wrapping_add(1);
    }

    pub fn set_active_session(&mut self, session_id: Option<String>) {
        self.invalidate_activation_intent();
        self.active_session_id = session_id;
    }

    pub fn active_draft_key(&self) -> DraftKey {
        match &self.active_session_id {
            Some(id) => DraftKey::Session(id.clone()),
            None => DraftKey::NewSession,
        }
    }

    pub fn draft(&self, key: &DraftKey) -> Option<&ComposerDraft> {
        self.drafts.get(key)
    }

    pub fn draft_mut(&mut self, key: DraftKey) -> &mut ComposerDraft {
        self.bump_edit_rev(&key);
        self.drafts.entry(key).or_default()
    }

    /// Records a deliberate model/thinking selection, including selecting the same value again.
    pub fn draft_model_mut(&mut self, key: DraftKey) -> &mut ComposerDraft {
        if key == DraftKey::NewSession {
            self.home_model_revision = self.home_model_revision.wrapping_add(1);
        }
        self.draft_mut(key)
    }

    pub(crate) fn home_model_selection(&self) -> (u64, [Option<String>; 3]) {
        let fields = self
            .draft(&DraftKey::NewSession)
            .map_or([None, None, None], |draft| {
                [
                    draft.selected_provider.clone(),
                    draft.selected_model_id.clone(),
                    draft.selected_thinking_level.clone(),
                ]
            });
        (self.home_model_revision, fields)
    }

    pub fn take_draft(&mut self, key: &DraftKey) -> ComposerDraft {
        self.bump_edit_rev(key);
        self.drafts.remove(key).unwrap_or_default()
    }

    /// Clears only the draft message content (`text`, `tokens`, `images`, `cursor_char_offset`)
    /// while preserving any home/session model and thinking-level selection.
    pub fn clear_draft_content(&mut self, key: &DraftKey) {
        self.bump_edit_rev(key);
        let Some(draft) = self.drafts.get_mut(key) else {
            return;
        };
        if draft.selected_provider.is_none()
            && draft.selected_model_id.is_none()
            && draft.selected_thinking_level.is_none()
        {
            self.drafts.remove(key);
        } else {
            draft.text.clear();
            draft.tokens.clear();
            draft.images.clear();
            draft.cursor_char_offset = 0;
        }
    }

    pub fn restore_draft(&mut self, key: DraftKey, draft: ComposerDraft) {
        self.bump_edit_rev(&key);
        if draft.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, draft);
        }
    }

    /// Restores `draft` into `key` ONLY if `key` currently holds no unsent user edits.
    /// Returns `true` if restored into the composer, or `false` if the user has already started
    /// typing a new draft while the previous request was in flight.
    pub fn restore_draft_if_empty(&mut self, key: DraftKey, draft: ComposerDraft) -> bool {
        if self
            .draft(&key)
            .is_some_and(ComposerDraft::has_unsent_content)
        {
            return false;
        }
        self.restore_draft(key, draft);
        true
    }

    pub fn has_non_empty_draft(&self, session_id: &str) -> bool {
        self.drafts
            .get(&DraftKey::Session(session_id.to_owned()))
            .is_some_and(ComposerDraft::has_unsent_content)
    }

    pub fn has_any_unsent_draft(&self) -> bool {
        self.drafts.values().any(ComposerDraft::has_unsent_content)
    }

    pub fn unsent_draft_count(&self) -> usize {
        self.drafts
            .values()
            .filter(|d| d.has_unsent_content())
            .count()
    }

    /// Commits settled IME text/cursor from the outgoing view before switching to `target`.
    pub fn switch_view(
        &mut self,
        target: WorkspaceView,
        settled_editor_state: Option<(DraftKey, String, usize)>,
    ) {
        if let Some((key, text, cursor_char_offset)) = settled_editor_state {
            let draft = self.draft_mut(key);
            draft.text = text;
            draft.cursor_char_offset = cursor_char_offset.min(draft.text.chars().count());
        }
        self.active_view = target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn minimal_1x1_png() -> Vec<u8> {
        // Valid 1x1 RGB PNG (IHDR + IDAT + IEND)
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        let mut cursor = std::io::Cursor::new(&mut buf);
        img.write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode 1x1 png");
        buf
    }

    #[test]
    fn identical_image_bytes_isolate_per_instance_env_context_and_outbox_snapshots() {
        let pool = ImageBudgetPool::default();
        let png = minimal_1x1_png();

        let captured = pool
            .admit_captured_image(
                png.clone(),
                Some("shot.png".into()),
                Some(json!({ "summaryText": "win-A" })),
                Some("cap-1".into()),
                Some(r"E:\tmp\cap-1.png".into()),
            )
            .expect("admit captured");
        let used_after_first = pool.used_bytes();

        let plain = pool
            .admit_image(png.clone(), Some("pasted.png".into()))
            .expect("admit plain identical bytes");
        // Underlying pixel buffer is deduplicated in pool budget.
        assert_eq!(pool.used_bytes(), used_after_first);
        assert_eq!(captured.sha256(), plain.sha256());
        assert_ne!(captured.instance_id(), plain.instance_id());
        // Plain copy MUST NOT inherit env_context from the captured copy (`P0-07`).
        assert!(captured.has_env_context());
        assert!(!plain.has_env_context());
        assert!(plain.to_base64_payload().get("envContext").is_none());
        assert!(captured.to_base64_payload().get("envContext").is_some());

        // Cloning into outbox freezes env_context even if draft handle clears its own env_context.
        let outbox_snapshot = captured.clone();
        let mut draft_handle = captured;
        draft_handle.clear_env_context();
        assert!(!draft_handle.has_env_context());
        assert!(outbox_snapshot.has_env_context());
    }

    #[test]
    fn clear_draft_content_preserves_home_model_and_thinking_selection() {
        let mut ws = WorkspaceState::default();
        let key = DraftKey::NewSession;
        {
            let draft = ws.draft_model_mut(key.clone());
            draft.selected_provider = Some("openai".into());
            draft.selected_model_id = Some("gpt-5".into());
            draft.selected_thinking_level = Some("high".into());
            draft.text = "/context".into();
        }
        ws.clear_draft_content(&key);
        let preserved = ws
            .draft(&key)
            .expect("model selection should keep draft entry");
        assert!(preserved.is_empty());
        assert_eq!(preserved.selected_provider.as_deref(), Some("openai"));
        assert_eq!(preserved.selected_model_id.as_deref(), Some("gpt-5"));
        assert_eq!(preserved.selected_thinking_level.as_deref(), Some("high"));

        // Draft without model selection is removed completely when cleared.
        let s_key = DraftKey::Session("s1".into());
        ws.draft_mut(s_key.clone()).text = "/shell".into();
        ws.clear_draft_content(&s_key);
        assert!(ws.draft(&s_key).is_none());
    }
}
