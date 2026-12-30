use std::cell::Cell;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use cst_client::{DraftKey, ImageBudgetPool, SharedImageHandle};
use gpui::{
    AnyElement, Bounds, CursorStyle, Image, ImageSource, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, StyledImage as _,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::Icon;
use gpui_kit::{
    App, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, img, px,
};

use super::{AppShell, SessionSubView, ShellChrome, ShellRoute};
use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::DesktopTooltipExt as _;
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, icon, motion, radius, scale, space,
};
use crate::workbench::image_viewer::{
    LightboxActionCb, LightboxImageTarget, LightboxPlaceholderTarget, LightboxQueueNav,
    LightboxStagePlaceholder, build_bounded_dock_thumbnail_bytes, evict_gpui_image_cache_handle,
    gpui_image_from_bytes, gpui_image_from_handle, render_image_lightbox_modal_inert,
    render_image_lightbox_modal_with_nav, render_image_lightbox_placeholder_modal_with_nav,
};

/// 软上限：超出 12 张时优先把最旧的内存句柄降级为磁盘暂存引用，不静默丢弃已领取截图（B07）。
const SOFT_FLOATING_MEMORY_CAP: usize = 12;

fn render_dock_env_corner_badge(palette: &DesktopPalette, badge_scale: f32) -> impl IntoElement {
    let s = badge_scale.clamp(0.75, 1.45);
    let offset = (4.0 * s).round();
    apply_scale(div(), scale::CAPTION_MEDIUM)
        .absolute()
        .left(px(offset))
        .bottom(px(offset))
        .px(space::DETAIL)
        .py(px(2.0))
        .rounded(radius::CONTROL)
        .bg(palette.bg_glass)
        .flex()
        .items_center()
        .gap(space::MICRO)
        .child(
            Icon::new(IconName::Layers)
                .size(icon::XS)
                .text_color(palette.accent_ink),
        )
        .child(
            div()
                .text_color(palette.accent_ink)
                .child(cjk_inline_label("环境")),
        )
}

pub(super) struct DesktopStagingFile(PathBuf);

impl DesktopStagingFile {
    fn write(directory: &Path, bytes: &[u8]) -> std::io::Result<Arc<Self>> {
        std::fs::create_dir_all(directory)?;
        let path = directory.join(uuid::Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let owned = Arc::new(Self(path));
        let result = file.write_all(bytes);
        drop(file);
        result?;
        Ok(owned)
    }
}

impl Drop for DesktopStagingFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 暂存悬浮窗队列项：优先持有内存图像句柄，当全局解码池满或超出软上限时自动降级为可重试的磁盘引用（B07）。
#[derive(Clone)]
pub(super) enum FloatingCaptureEntry {
    Loaded(SharedImageHandle),
    StagedDisk {
        capture_id: String,
        mime_type: String,
        staged_path: Option<String>,
        local_copy: Option<Arc<DesktopStagingFile>>,
        env_context: Option<serde_json::Value>,
        file_name: Option<String>,
    },
}

impl FloatingCaptureEntry {
    fn capture_id(&self) -> Option<&str> {
        match self {
            Self::Loaded(h) => h.capture_id(),
            Self::StagedDisk { capture_id, .. } => Some(capture_id.as_str()),
        }
    }

    fn has_env_context(&self) -> bool {
        match self {
            Self::Loaded(h) => h.has_env_context(),
            Self::StagedDisk { env_context, .. } => env_context.is_some(),
        }
    }

    fn env_context(&self) -> Option<serde_json::Value> {
        match self {
            Self::Loaded(h) => h.env_context(),
            Self::StagedDisk { env_context, .. } => env_context.clone(),
        }
    }

    fn clear_env_context(&mut self) {
        match self {
            Self::Loaded(h) => h.clear_env_context(),
            Self::StagedDisk { env_context, .. } => *env_context = None,
        }
    }

    fn disk_path(&self) -> Option<&Path> {
        match self {
            Self::Loaded(_) => None,
            Self::StagedDisk {
                local_copy: Some(copy),
                ..
            } => Some(&copy.0),
            Self::StagedDisk { staged_path, .. } => staged_path.as_deref().map(Path::new),
        }
    }

    fn load_for_insert(&self, pool: &ImageBudgetPool) -> Result<SharedImageHandle, String> {
        match self {
            Self::Loaded(handle) => Ok(handle.clone()),
            Self::StagedDisk {
                capture_id,
                staged_path,
                local_copy,
                env_context,
                file_name,
                ..
            } => {
                let path = self
                    .disk_path()
                    .ok_or("暂存截图文件路径缺失，无法重新加载")?;
                let bytes =
                    std::fs::read(path).map_err(|err| format!("读取暂存截图失败：{err}"))?;
                // Only a live server path may become a TUI draft link. The desktop copy
                // belongs to the floating queue and is removed after insertion.
                let staged_path = staged_path
                    .clone()
                    .filter(|path| local_copy.is_none() || Path::new(path).is_file());
                pool.admit_captured_image(
                    bytes,
                    file_name.clone(),
                    env_context.clone(),
                    Some(capture_id.clone()),
                    staged_path,
                )
                .map_err(|err| err.to_string())
            }
        }
    }
}

const MAX_DISK_PREVIEW_ENTRIES: usize = 16;
const MAX_DISK_PREVIEW_BYTES: usize = 16 * 1024 * 1024;
const MAX_DOCK_THUMB_ENTRIES: usize = 16;
const MAX_DOCK_THUMB_BYTES: usize = 2 * 1024 * 1024;
const MAX_DISK_PREVIEW_READ_BYTES: u64 = 24 * 1024 * 1024;

#[derive(Clone)]
enum AsyncImageSlot {
    Loading(u64),
    Loaded { image: Arc<Image>, bytes: usize },
    Failed,
}

struct BoundedAsyncImageCache {
    max_entries: usize,
    max_bytes: usize,
    entries: Vec<(String, AsyncImageSlot)>,
    total_bytes: usize,
    next_load: u64,
}

impl BoundedAsyncImageCache {
    const fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries,
            max_bytes,
            entries: Vec::new(),
            total_bytes: 0,
            next_load: 0,
        }
    }

    fn slot_bytes(slot: &AsyncImageSlot) -> usize {
        match slot {
            AsyncImageSlot::Loaded { bytes, .. } => *bytes,
            AsyncImageSlot::Loading(_) | AsyncImageSlot::Failed => 0,
        }
    }

    fn lookup(&mut self, key: &str) -> Option<AsyncImageSlot> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(pos);
        let cloned = entry.1.clone();
        self.entries.push(entry);
        Some(cloned)
    }

    fn mark_loading(&mut self, key: String) -> u64 {
        self.remove(&key);
        if self.entries.len() >= self.max_entries && !self.entries.is_empty() {
            let evicted = self.entries.remove(0);
            self.total_bytes = self
                .total_bytes
                .saturating_sub(Self::slot_bytes(&evicted.1));
        }
        self.next_load = self.next_load.wrapping_add(1);
        self.entries
            .push((key, AsyncImageSlot::Loading(self.next_load)));
        self.next_load
    }

    fn finish(&mut self, key: String, load: u64, result: Option<(Arc<Image>, usize)>) {
        if !self.entries.iter().any(|(k, slot)| {
            k == &key && matches!(slot, AsyncImageSlot::Loading(id) if *id == load)
        }) {
            return;
        }
        self.remove(&key);
        let slot = match result {
            Some((image, bytes)) if bytes <= self.max_bytes => {
                while self.entries.len() >= self.max_entries
                    || self.total_bytes.saturating_add(bytes) > self.max_bytes
                {
                    if self.entries.is_empty() {
                        break;
                    }
                    let evicted = self.entries.remove(0);
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(Self::slot_bytes(&evicted.1));
                }
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                AsyncImageSlot::Loaded { image, bytes }
            }
            _ => {
                if self.entries.len() >= self.max_entries && !self.entries.is_empty() {
                    let evicted = self.entries.remove(0);
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(Self::slot_bytes(&evicted.1));
                }
                AsyncImageSlot::Failed
            }
        };
        self.entries.push((key, slot));
    }

    fn remove(&mut self, key: &str) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == key) {
            let removed = self.entries.remove(pos);
            self.total_bytes = self
                .total_bytes
                .saturating_sub(Self::slot_bytes(&removed.1));
        }
    }
}

thread_local! {
    static DISK_LIGHTBOX_CACHE: std::cell::RefCell<BoundedAsyncImageCache> = const {
        std::cell::RefCell::new(BoundedAsyncImageCache::new(
            MAX_DISK_PREVIEW_ENTRIES,
            MAX_DISK_PREVIEW_BYTES,
        ))
    };
    static DOCK_THUMB_CACHE: std::cell::RefCell<BoundedAsyncImageCache> = const {
        std::cell::RefCell::new(BoundedAsyncImageCache::new(
            MAX_DOCK_THUMB_ENTRIES,
            MAX_DOCK_THUMB_BYTES,
        ))
    };
}

fn read_staged_file_capped(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_DISK_PREVIEW_READ_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_DISK_PREVIEW_READ_BYTES) as usize);
    file.take(MAX_DISK_PREVIEW_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_DISK_PREVIEW_READ_BYTES).then_some(bytes)
}

fn evict_floating_entry_caches(entry: &FloatingCaptureEntry, cx: &mut App) {
    match entry {
        FloatingCaptureEntry::Loaded(h) => {
            evict_gpui_image_cache_handle(h.instance_id(), cx);
            let dock_key = format!("loaded:{}", h.instance_id());
            DOCK_THUMB_CACHE.with(|c| c.borrow_mut().remove(&dock_key));
            if let Some(cid) = h.capture_id() {
                let disk_dock_key = format!("disk:{cid}");
                DOCK_THUMB_CACHE.with(|c| c.borrow_mut().remove(&disk_dock_key));
                DISK_LIGHTBOX_CACHE.with(|c| c.borrow_mut().remove(cid));
            }
        }
        FloatingCaptureEntry::StagedDisk { capture_id, .. } => {
            let disk_dock_key = format!("disk:{capture_id}");
            DOCK_THUMB_CACHE.with(|c| c.borrow_mut().remove(&disk_dock_key));
            DISK_LIGHTBOX_CACHE.with(|c| c.borrow_mut().remove(capture_id));
        }
    }
}

impl FloatingCaptureEntry {
    fn dock_cache_key(&self) -> String {
        match self {
            Self::Loaded(h) => format!("loaded:{}", h.instance_id()),
            Self::StagedDisk { capture_id, .. } => format!("disk:{capture_id}"),
        }
    }

    fn cached_dock_thumb(&self) -> Option<Arc<Image>> {
        let key = self.dock_cache_key();
        DOCK_THUMB_CACHE.with(|c| match c.borrow_mut().lookup(&key) {
            Some(AsyncImageSlot::Loaded { image, .. }) => Some(image),
            _ => None,
        })
    }
}

/// 根据主窗口当前视口尺寸按比例缩放右下角悬浮截图弹窗（1280×800 视口为 1.0 基准）。
fn floating_dock_scale(viewport: gpui::Size<gpui::Pixels>) -> f32 {
    let w = f32::from(viewport.width).max(320.0);
    let h = f32::from(viewport.height).max(240.0);
    (w / 1280.0).min(h / 800.0).clamp(0.72, 1.55)
}

/// 退场 150ms 期间保留的只读视觉快照（禁用一切命中与交互，对齐 C05）。
#[derive(Clone)]
pub(super) struct FloatingDockExitSnapshot {
    pub(super) count: usize,
    pub(super) thumb: Option<Arc<Image>>,
    pub(super) has_env: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FloatingDropTarget {
    SidebarSession(String),
    Composer,
}

/// 窗口内实时投放区域注册表（仅在悬浮窗显示或拖拽时由侧栏会话行与输入框写入，平时零开销）。
#[derive(Default)]
pub(crate) struct FloatingCaptureDropTargets {
    pub(crate) dock_visible: bool,
    pub(crate) dragging: bool,
    pub(crate) hovered: Option<FloatingDropTarget>,
    pub(crate) sidebar_rows: Vec<(String, Bounds<Pixels>)>,
    pub(crate) composer_bounds: Option<Bounds<Pixels>>,
}

impl gpui::Global for FloatingCaptureDropTargets {}

impl FloatingCaptureDropTargets {
    pub(crate) fn register_sidebar_row(
        &mut self,
        id: String,
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
    ) {
        if bounds.intersects(&clip) {
            self.sidebar_rows.push((id, bounds.intersect(&clip)));
        }
    }

    pub(crate) fn hit_test(&self, point: Point<Pixels>) -> Option<FloatingDropTarget> {
        for (sid, bounds) in &self.sidebar_rows {
            if bounds.contains(&point) {
                return Some(FloatingDropTarget::SidebarSession(sid.clone()));
            }
        }
        if self.composer_bounds.is_some_and(|b| b.contains(&point)) {
            return Some(FloatingDropTarget::Composer);
        }
        None
    }
}

#[derive(Clone, Copy)]
struct DockPendingPress {
    start_pointer: Point<Pixels>,
    grab_offset: (f32, f32),
}

/// 带曲线弧度与松手速度继承的弹簧回弹状态（随时可再次抓取打断）。
#[derive(Clone, Copy)]
struct CurvedSpringSnapBack {
    start_pos: (f32, f32),
    progress: f32,
    progress_vel: f32,
    lateral: f32,
    lateral_vel: f32,
    arc_normal: (f32, f32),
    arc_amplitude: f32,
    last_tick: Instant,
}

impl CurvedSpringSnapBack {
    fn launch(start_pos: (f32, f32), rest_pos: (f32, f32), release_vel: (f32, f32)) -> Self {
        let dx = rest_pos.0 - start_pos.0;
        let dy = rest_pos.1 - start_pos.1;
        let dist = dx.hypot(dy);
        let (arc_normal, arc_amplitude, progress_vel, lateral_vel) = if dist > 10.0 {
            let ux = dx / dist;
            let uy = dy / dist;
            // 选择朝向屏幕上方的法向量，使回弹轨迹自然向上拱起再落回右下角
            let (nx, ny) = if -ux <= ux { (-uy, ux) } else { (uy, -ux) };
            let (nx, ny) = if ny > 0.05 || (ny.abs() <= 0.05 && nx > 0.0) {
                (-nx, -ny)
            } else {
                (nx, ny)
            };
            let amp = (dist * 0.16).clamp(18.0, 68.0);
            let v_along = ((release_vel.0 * ux + release_vel.1 * uy) / dist).clamp(-2.5, 4.0);
            let v_lat = (release_vel.0 * nx + release_vel.1 * ny).clamp(-900.0, 900.0);
            ((nx, ny), amp, v_along, v_lat)
        } else {
            ((0.0, -1.0), 0.0, 0.0, 0.0)
        };
        Self {
            start_pos,
            progress: 0.0,
            progress_vel,
            lateral: 0.0,
            lateral_vel,
            arc_normal,
            arc_amplitude,
            last_tick: Instant::now(),
        }
    }

    fn step(&mut self, rest_pos: (f32, f32), now: Instant) -> Option<(f32, f32)> {
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.032);
        self.last_tick = now;
        let sub_dt = dt * 0.5;
        const K_ALONG: f32 = 300.0;
        const C_ALONG: f32 = 26.0;
        const K_LAT: f32 = 260.0;
        const C_LAT: f32 = 24.0;
        for _ in 0..2 {
            let acc_p = K_ALONG * (1.0 - self.progress) - C_ALONG * self.progress_vel;
            self.progress_vel += acc_p * sub_dt;
            self.progress += self.progress_vel * sub_dt;

            let acc_l = -K_LAT * self.lateral - C_LAT * self.lateral_vel;
            self.lateral_vel += acc_l * sub_dt;
            self.lateral += self.lateral_vel * sub_dt;
        }
        if (1.0 - self.progress).abs() < 0.002
            && self.progress_vel.abs() < 0.02
            && self.lateral.abs() < 0.4
            && self.lateral_vel.abs() < 6.0
        {
            return None;
        }
        let p_clamped = self.progress.clamp(0.0, 1.0);
        let arc = self.arc_amplitude * 4.0 * p_clamped * (1.0 - p_clamped);
        let offset = arc + self.lateral;
        let x = self.start_pos.0
            + (rest_pos.0 - self.start_pos.0) * self.progress
            + self.arc_normal.0 * offset;
        let y = self.start_pos.1
            + (rest_pos.1 - self.start_pos.1) * self.progress
            + self.arc_normal.1 * offset;
        Some((x, y))
    }
}

/// 悬浮截图弹窗本体直接拖拽与回弹状态（移除旧版独立随行卡 `CQ4Bu`）。
pub(super) struct FloatingDockDragState {
    pending: Option<DockPendingPress>,
    dragging: bool,
    hovered: bool,
    suppress_next_click: bool,
    grab_offset: (f32, f32),
    current_pos: (f32, f32),
    last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    last_pointer: Option<(Point<Pixels>, Instant)>,
    velocity: (f32, f32),
    snap_back: Option<CurvedSpringSnapBack>,
    bob_origin: Option<Instant>,
    bob_last_tick: Option<Instant>,
    bob_weight: f32,
}

impl Default for FloatingDockDragState {
    fn default() -> Self {
        Self {
            pending: None,
            dragging: false,
            hovered: false,
            suppress_next_click: false,
            grab_offset: (0.0, 0.0),
            current_pos: (0.0, 0.0),
            last_bounds: Rc::new(Cell::new(None)),
            last_pointer: None,
            velocity: (0.0, 0.0),
            snap_back: None,
            bob_origin: None,
            bob_last_tick: None,
            bob_weight: 0.0,
        }
    }
}

impl FloatingDockDragState {
    pub(super) fn is_pointer_active(&self) -> bool {
        self.pending.is_some() || self.dragging
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.dragging
    }

    pub(super) fn take_suppressed_click(&mut self) -> bool {
        let was = self.suppress_next_click;
        self.suppress_next_click = false;
        was
    }

    pub(super) fn reset(&mut self, cx: &mut App) {
        self.pending = None;
        self.dragging = false;
        self.hovered = false;
        self.suppress_next_click = false;
        self.last_pointer = None;
        self.velocity = (0.0, 0.0);
        self.snap_back = None;
        self.bob_origin = None;
        self.bob_last_tick = None;
        self.bob_weight = 0.0;
        if cx.has_global::<FloatingCaptureDropTargets>() {
            let g = cx.global_mut::<FloatingCaptureDropTargets>();
            g.dock_visible = false;
            g.dragging = false;
            g.hovered = None;
            g.sidebar_rows.clear();
            g.composer_bounds = None;
        }
    }

    fn rest_pos(&self, viewport: gpui::Size<Pixels>, corner_inset: f32) -> (f32, f32) {
        let (w, h) = match self.last_bounds.get() {
            Some(b) if f32::from(b.size.width) > 10.0 && f32::from(b.size.height) > 10.0 => {
                (f32::from(b.size.width), f32::from(b.size.height))
            }
            _ => (124.0, 112.0),
        };
        (
            (f32::from(viewport.width) - corner_inset - w).max(8.0),
            (f32::from(viewport.height) - corner_inset - h).max(8.0),
        )
    }
}

const DOCK_DRAG_THRESHOLD_PX: f32 = 5.0;

enum FloatingLightboxLoad {
    Loaded(Arc<Image>),
    Loading,
    Failed,
}

impl AppShell {
    pub(super) fn is_on_composer_route(&self) -> bool {
        matches!(self.route, ShellRoute::Home)
            || (self.route == ShellRoute::Session && self.session_subview == SessionSubView::Chat)
    }

    pub(super) fn current_composer_draft_key(&self) -> Option<DraftKey> {
        if !self.is_on_composer_route() {
            return None;
        }
        match self.route {
            ShellRoute::Home => Some(DraftKey::NewSession),
            ShellRoute::Session => Some(
                self.client
                    .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
                    .map(DraftKey::Session)
                    .unwrap_or(DraftKey::NewSession),
            ),
            _ => None,
        }
    }

    fn capture_dock_exit_snapshot(&mut self) {
        if let Some(latest) = self.floating_captures.last() {
            self.last_floating_dock_snapshot = Some(FloatingDockExitSnapshot {
                count: self.floating_captures.len(),
                // 仅保留 <= 320px 有界缩略图作为退场只读快照，不持有整张 4K 副本（P2-08）
                thumb: latest.cached_dock_thumb(),
                has_env: latest.has_env_context(),
            });
        }
    }

    /// 异步加载并缓存悬浮窗 `<= 320px` 有界缩略图，避免在渲染线程解码整图或同步读盘（P2-08）。
    fn ensure_dock_thumb_loaded(
        &self,
        entry: &FloatingCaptureEntry,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Image>> {
        let key = entry.dock_cache_key();
        let existing = DOCK_THUMB_CACHE.with(|c| c.borrow_mut().lookup(&key));
        match existing {
            Some(AsyncImageSlot::Loaded { image, .. }) => return Some(image),
            Some(AsyncImageSlot::Loading(_) | AsyncImageSlot::Failed) => return None,
            None => {}
        }

        if matches!(entry, FloatingCaptureEntry::StagedDisk { .. }) && entry.disk_path().is_none() {
            return None;
        }
        let source = entry.clone();

        let load = DOCK_THUMB_CACHE.with(|c| c.borrow_mut().mark_loading(key.clone()));
        let bg = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let built = bg
                .spawn(async move {
                    match &source {
                        FloatingCaptureEntry::Loaded(handle) => build_bounded_dock_thumbnail_bytes(
                            handle.mime_type(),
                            handle.compressed_bytes(),
                        ),
                        FloatingCaptureEntry::StagedDisk { mime_type, .. } => {
                            let raw = read_staged_file_capped(source.disk_path()?)?;
                            build_bounded_dock_thumbnail_bytes(mime_type, &raw)
                        }
                    }
                })
                .await;
            let _ = weak.update(cx, |_, cx| {
                let finished = built.map(|(mime, bytes)| {
                    let len = bytes.len();
                    (gpui_image_from_bytes(&mime, bytes), len)
                });
                DOCK_THUMB_CACHE.with(|c| c.borrow_mut().finish(key, load, finished));
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// 灯箱预览按需加载：内存句柄走 24 MiB 字节预算 LRU，磁盘降级项在后台线程异步读盘并入 16 MiB 预算（P2-08）。
    /// 返回三态以便加载中/失败时保留完整灯箱交互框架（上一张、下一张、删除、重试与关闭）。
    fn ensure_lightbox_image_loaded(
        &self,
        entry: &FloatingCaptureEntry,
        cx: &mut Context<Self>,
    ) -> FloatingLightboxLoad {
        match entry {
            FloatingCaptureEntry::Loaded(h) => {
                FloatingLightboxLoad::Loaded(gpui_image_from_handle(h))
            }
            FloatingCaptureEntry::StagedDisk {
                capture_id,
                mime_type,
                ..
            } => {
                if entry.disk_path().is_none() {
                    return FloatingLightboxLoad::Failed;
                }
                let existing = DISK_LIGHTBOX_CACHE.with(|c| c.borrow_mut().lookup(capture_id));
                match existing {
                    Some(AsyncImageSlot::Loaded { image, .. }) => {
                        return FloatingLightboxLoad::Loaded(image);
                    }
                    Some(AsyncImageSlot::Loading(_)) => return FloatingLightboxLoad::Loading,
                    Some(AsyncImageSlot::Failed) => return FloatingLightboxLoad::Failed,
                    None => {}
                }
                let cid = capture_id.clone();
                let source = entry.clone();
                let mime = mime_type.clone();
                let load = DISK_LIGHTBOX_CACHE.with(|c| c.borrow_mut().mark_loading(cid.clone()));
                let bg = cx.background_executor().clone();
                cx.spawn(async move |weak, cx| {
                    let loaded = bg
                        .spawn(async move { read_staged_file_capped(source.disk_path()?) })
                        .await;
                    let _ = weak.update(cx, |_, cx| {
                        let finished = loaded.map(|bytes| {
                            let len = bytes.len();
                            (gpui_image_from_bytes(&mime, bytes), len)
                        });
                        DISK_LIGHTBOX_CACHE.with(|c| c.borrow_mut().finish(cid, load, finished));
                        cx.notify();
                    });
                })
                .detach();
                FloatingLightboxLoad::Loading
            }
        }
    }

    pub(super) fn close_floating_lightbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.floating_lightbox_index = None;
        let prior = self.floating_lightbox_prior_focus.take();
        self.restore_surface_focus(prior, window, cx);
        cx.notify();
    }

    fn push_floating_entry(&mut self, entry: FloatingCaptureEntry, cx: &mut Context<Self>) {
        self.floating_captures.push(entry);
        self.capture_dock_exit_snapshot();
        self.demote_floating_entries(cx);
    }

    fn demote_floating_entries(&mut self, cx: &mut Context<Self>) {
        if self.floating_demotion_in_flight {
            return;
        }
        let loaded_count = self
            .floating_captures
            .iter()
            .filter(|entry| matches!(entry, FloatingCaptureEntry::Loaded(_)))
            .count();
        if loaded_count <= SOFT_FLOATING_MEMORY_CAP {
            return;
        }
        let Some(oldest) = self.floating_captures.iter().find_map(|entry| match entry {
            FloatingCaptureEntry::Loaded(handle) if handle.capture_id().is_some() => {
                Some(handle.clone())
            }
            _ => None,
        }) else {
            return;
        };

        self.floating_demotion_in_flight = true;
        let instance_id = oldest.instance_id();
        let background = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let result = background
                .spawn(async move {
                    let dir = std::env::temp_dir()
                        .join("cst-pilot")
                        .join("floating-captures");
                    DesktopStagingFile::write(&dir, oldest.compressed_bytes())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.floating_demotion_in_flight = false;
                match result {
                    Ok(copy) => {
                        for entry in &mut this.floating_captures {
                            if let FloatingCaptureEntry::Loaded(handle) = entry
                                && handle.instance_id() == instance_id
                                && let Some(capture_id) = handle.capture_id()
                            {
                                *entry = FloatingCaptureEntry::StagedDisk {
                                    capture_id: capture_id.to_owned(),
                                    mime_type: handle.mime_type().to_owned(),
                                    staged_path: handle.staged_path().map(str::to_owned),
                                    local_copy: Some(copy),
                                    env_context: handle.env_context(),
                                    file_name: handle.file_name().map(str::to_owned),
                                };
                                evict_gpui_image_cache_handle(instance_id, cx);
                                cx.notify();
                                break;
                            }
                        }
                        this.demote_floating_entries(cx);
                    }
                    Err(err) => {
                        // Keep the original handle. A later capture can retry the demotion.
                        eprintln!("写入桌面截图暂存文件失败：{err}");
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn ingest_captured_payload(
        &mut self,
        payload: &cst_capture::CapturedPayload,
        locked_draft_key: Option<DraftKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use base64::Engine as _;

        let env_val = payload
            .env_context
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok());
        let ext = match payload.mime_type.as_str() {
            "image/webp" => "webp",
            "image/jpeg" => "jpg",
            _ => "png",
        };
        let file_name = Some(format!("screenshot-{}.{ext}", payload.id));

        let is_quick = payload.trigger == cst_capture::CaptureTrigger::Quick;
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&payload.data_base64)
        else {
            // 解码失败但磁盘暂存文件存在时，保留磁盘暂存引用至浮窗供重试或显式丢弃（B07 / P1-08）
            if payload.staged_path.is_some() {
                self.push_floating_entry(
                    FloatingCaptureEntry::StagedDisk {
                        capture_id: payload.id.clone(),
                        mime_type: payload.mime_type.clone(),
                        staged_path: payload.staged_path.clone(),
                        local_copy: None,
                        env_context: env_val,
                        file_name,
                    },
                    cx,
                );
                if is_quick && payload.notify {
                    self.emit_quick_capture_os_notice(payload, None, false);
                }
                self.show_workspace_error(
                    "截图数据解码失败，已保留暂存引用至右下角悬浮窗，可点击重试或关闭丢弃"
                        .to_owned(),
                    cx,
                );
                cx.notify();
                return true;
            } else {
                self.show_workspace_error("截图数据解码失败".to_owned(), cx);
                return false;
            }
        };

        let notice_thumb =
            (is_quick && payload.notify).then(|| (payload.mime_type.clone(), bytes.clone()));

        let admit_res = self.client.with_workspace(|ws| {
            ws.image_pool().admit_captured_image(
                bytes,
                file_name.clone(),
                env_val.clone(),
                Some(payload.id.clone()),
                payload.staged_path.clone(),
            )
        });
        let handle = match admit_res {
            Ok(h) => h,
            Err(err) => {
                // 内存池预算拒绝时不丢失已领取截图：保留可重试磁盘引用在右下角浮窗（B07 / P1-08）
                self.push_floating_entry(
                    FloatingCaptureEntry::StagedDisk {
                        capture_id: payload.id.clone(),
                        mime_type: payload.mime_type.clone(),
                        staged_path: payload.staged_path.clone(),
                        local_copy: None,
                        env_context: env_val,
                        file_name,
                    },
                    cx,
                );
                if is_quick && payload.notify {
                    self.emit_quick_capture_os_notice(payload, notice_thumb, false);
                }
                self.show_workspace_error(
                    format!("{err}；已将截图保留至右下角暂存浮窗，清理旧图后可点击插入或关闭丢弃"),
                    cx,
                );
                cx.notify();
                return true;
            }
        };

        let current_key = self.current_composer_draft_key();
        // 目标草稿一致性核验（P1-03）：
        // 无论是双 Ctrl 快截还是剪刀框选，仅当触发时已明确绑定原草稿键且当前仍停留在同一目标草稿时直插；
        // 切离原会话、处于非对话页或无法确认来源时，一律落入右下角浮窗。
        let can_direct_insert = locked_draft_key.is_some() && locked_draft_key == current_key;

        if can_direct_insert {
            let focus_editor = payload.focus_app || !is_quick;
            if let Err(rollback) =
                self.insert_capture_handles(vec![handle], None, is_quick, focus_editor, window, cx)
            {
                // 直插失败（如单次发送 12 MiB 上限）严禁丢弃已领取结果，回退进右下角暂存浮窗（B07）
                for h in rollback {
                    self.push_floating_entry(FloatingCaptureEntry::Loaded(h), cx);
                }
                if is_quick && payload.notify {
                    self.emit_quick_capture_os_notice(payload, notice_thumb, false);
                }
                cx.notify();
            } else if is_quick && payload.notify {
                self.emit_quick_capture_os_notice(payload, notice_thumb, true);
            }
            return true;
        }

        // 非对话页或等待响应期间已切换会话：压入右下角精简悬浮窗队列
        self.push_floating_entry(FloatingCaptureEntry::Loaded(handle), cx);
        if is_quick && payload.notify {
            self.emit_quick_capture_os_notice(payload, notice_thumb, false);
        }
        cx.notify();
        true
    }

    fn emit_quick_capture_os_notice(
        &self,
        payload: &cst_capture::CapturedPayload,
        thumbnail_bytes: Option<(String, Vec<u8>)>,
        inserted_directly: bool,
    ) {
        let size_label = cst_capture::format_notice_bytes(payload.bytes);
        let dest = if inserted_directly {
            "已粘贴到当前对话".to_owned()
        } else {
            let count = self.floating_captures.len().max(1);
            format!("已暂存至悬浮窗（共 {count} 张）")
        };
        cst_capture::show_quick_capture_notification(cst_capture::QuickCaptureNotice {
            title: "快速截图已捕获".to_owned(),
            body: format!(
                "{}×{} · {size_label} · {dest}",
                payload.width, payload.height
            ),
            thumbnail_bytes,
            cache_root: None,
            activation: cst_capture::NoticeActivation::FocusPid(std::process::id()),
        });
    }

    pub(super) fn insert_floating_captures_into_session(
        &mut self,
        target_session_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.floating_captures.is_empty() {
            return;
        }
        self.capture_dock_exit_snapshot();
        self.floating_dock_drag.reset(cx);
        let entries = std::mem::take(&mut self.floating_captures);
        self.floating_lightbox_index = None;
        self.floating_lightbox_prior_focus = None;

        // 按需把磁盘暂存引用装入内存图像池；任意一项加载失败则完整回滚整组，不丢任何截图（B07）
        let pool = self.client.with_workspace(|ws| ws.image_pool().clone());
        let handles = entries
            .iter()
            .map(|entry| entry.load_for_insert(&pool))
            .collect::<Result<Vec<_>, _>>();
        let handles = match handles {
            Ok(handles) => handles,
            Err(msg) => {
                self.floating_captures = entries;
                self.show_workspace_error(msg, cx);
                cx.notify();
                return;
            }
        };

        // 主动点击悬浮窗加号或拖拽到左侧会话行：显式交接输入焦点到目标编辑器（C07）
        if self
            .insert_capture_handles(handles, target_session_id, true, true, window, cx)
            .is_err()
        {
            self.floating_captures = entries;
            cx.notify();
        } else {
            for entry in &entries {
                evict_floating_entry_caches(entry, cx);
            }
        }
    }

    pub(super) fn clear_floating_captures(&mut self, cx: &mut Context<Self>) {
        if self.floating_captures.is_empty() {
            return;
        }
        self.capture_dock_exit_snapshot();
        self.floating_dock_drag.reset(cx);
        let drained = std::mem::take(&mut self.floating_captures);
        self.floating_lightbox_index = None;
        self.floating_lightbox_prior_focus = None;
        for entry in &drained {
            evict_floating_entry_caches(entry, cx);
        }
        let cids: Vec<String> = drained
            .into_iter()
            .filter_map(|e| e.capture_id().map(str::to_owned))
            .collect();
        if !cids.is_empty() {
            let client = self.client.clone();
            cx.spawn(async move |_, _| {
                for cid in cids {
                    let _ = client.delete_staged_capture(cid).await;
                }
            })
            .detach();
        }
        cx.notify();
    }

    fn insert_capture_handles(
        &mut self,
        handles: Vec<SharedImageHandle>,
        target_session_id: Option<String>,
        is_quick: bool,
        focus_app: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), Vec<SharedImageHandle>> {
        if handles.is_empty() {
            return Ok(());
        }
        let draft_key = if let Some(sid) = &target_session_id {
            DraftKey::Session(sid.clone())
        } else if self.is_on_composer_route() {
            match self.route {
                ShellRoute::Session => self
                    .client
                    .with_workspace(|ws| ws.active_session_id().map(str::to_owned))
                    .map(DraftKey::Session)
                    .unwrap_or(DraftKey::NewSession),
                _ => DraftKey::NewSession,
            }
        } else {
            // No selected session composer active: jump to a fresh NewSession welcome composer.
            self.set_route(ShellRoute::Home, cx);
            let client = self.client.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client.activate_session(None).await;
                })
                .detach();
            DraftKey::NewSession
        };

        let in_tui = self.shows_tui();
        let count = handles.len();
        let any_env = handles.iter().any(SharedImageHandle::has_env_context);
        let rollback_handles = handles.clone();

        // Stage into a cloned draft so multi-image group attachment is atomic (all-or-nothing).
        let attach_res = self.client.with_workspace_mut(|ws| {
            let mut next_draft = ws.draft(&draft_key).cloned().unwrap_or_default();
            if in_tui {
                // Active TUI: insert staged file path + verbatim env text into TUI editor AND attach
                // image bytes marked `tui_path_bound` (without hidden `on_context` env text).
                for h in handles {
                    let mut block_lines: Vec<String> = Vec::new();
                    if let Some(sp) = h.staged_path() {
                        block_lines.push(sp.to_owned());
                    }
                    if let Some(ctx) = h.env_context()
                        && let Some(summary) = ctx
                            .get("summaryText")
                            .and_then(serde_json::Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    {
                        block_lines.push(summary.trim().to_owned());
                    }
                    if !block_lines.is_empty() {
                        if !next_draft.text.is_empty() && !next_draft.text.ends_with('\n') {
                            next_draft.text.push('\n');
                        }
                        next_draft.text.push_str(&block_lines.join("\n"));
                        next_draft.text.push('\n');
                        next_draft.cursor_char_offset = next_draft.text.chars().count();
                    }
                    next_draft.attach_image(h.into_tui_path_bound())?;
                }
            } else {
                for h in handles {
                    next_draft.attach_image(h)?;
                }
            }
            *ws.draft_mut(draft_key.clone()) = next_draft;
            Ok::<(), cst_client::ClientError>(())
        });

        match attach_res {
            Ok(()) => {
                if let Some(sid) = target_session_id {
                    self.activate_session_by_id(sid, cx);
                }
                if in_tui {
                    self.tui_view.update(cx, |tv, cx| {
                        tv.sync_draft_from_workspace();
                        cx.notify();
                    });
                } else {
                    self.workbench.update(cx, |wb, cx| {
                        wb.home_composer().update(cx, |_, cx| cx.notify());
                        wb.session_composer().update(cx, |_, cx| cx.notify());
                        cx.notify();
                    });
                }
                let notice = if count > 1 {
                    format!("已添加 {count} 张暂存截图至输入框")
                } else if any_env {
                    if is_quick {
                        super::overlays::QUICK_CAPTURE_ENV_NOTICE.to_owned()
                    } else {
                        "已添加截图与环境信息至输入框".to_owned()
                    }
                } else {
                    "已添加截图至输入框".to_owned()
                };
                self.show_top_notice(notice, cx);
                if focus_app {
                    if !self.is_on_composer_route() {
                        self.set_route(ShellRoute::Home, cx);
                    }
                    window.activate_window();
                    let _ = cst_capture::bring_pid_window_to_front(std::process::id());
                    // 主动插入后立即把键盘焦点交接至目标 GUI 输入框或 TUI 终端（C07）
                    if in_tui {
                        self.tui_view
                            .update(cx, |tv, cx| tv.on_enter_view(window, cx));
                    } else {
                        let target_sid = match &draft_key {
                            DraftKey::Session(sid) => Some(sid.clone()),
                            DraftKey::NewSession => None,
                        };
                        let sky_time = self.last_sky_time;
                        self.workbench.update(cx, |wb, cx| {
                            wb.sync_route_and_sky(target_sid, sky_time, window, cx);
                            wb.focus_primary_input(window, cx);
                        });
                    }
                }
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.show_workspace_error(err.to_string(), cx);
                cx.notify();
                Err(rollback_handles)
            }
        }
    }

    pub(super) fn prepare_floating_drop_targets(
        &mut self,
        clear_composer_bounds: bool,
        cx: &mut Context<Self>,
    ) {
        let dock_visible = !self.floating_captures.is_empty();
        if dock_visible || self.floating_dock_drag.dragging {
            let g = cx.default_global::<FloatingCaptureDropTargets>();
            g.dock_visible = dock_visible;
            g.dragging = self.floating_dock_drag.dragging;
            g.sidebar_rows.clear();
            if clear_composer_bounds || !self.is_on_composer_route() {
                g.composer_bounds = None;
            }
            if !self.floating_dock_drag.dragging {
                g.hovered = None;
            }
        } else if cx.has_global::<FloatingCaptureDropTargets>() {
            let g = cx.global_mut::<FloatingCaptureDropTargets>();
            if g.dock_visible
                || g.dragging
                || g.hovered.is_some()
                || !g.sidebar_rows.is_empty()
                || g.composer_bounds.is_some()
            {
                g.dock_visible = false;
                g.dragging = false;
                g.hovered = None;
                g.sidebar_rows.clear();
                g.composer_bounds = None;
            }
        }
    }

    pub(super) fn handle_floating_dock_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.floating_dock_drag.is_pointer_active() {
            return;
        }
        if !ev.dragging() {
            self.finish_floating_dock_drag(ev.position, true, window, cx);
            return;
        }
        let now = Instant::now();
        let mut just_started_drag = false;
        if !self.floating_dock_drag.dragging {
            let Some(pending) = self.floating_dock_drag.pending else {
                return;
            };
            let dx = f32::from(ev.position.x - pending.start_pointer.x);
            let dy = f32::from(ev.position.y - pending.start_pointer.y);
            if dx.hypot(dy) < DOCK_DRAG_THRESHOLD_PX {
                return;
            }
            self.floating_dock_drag.dragging = true;
            just_started_drag = true;
            self.floating_dock_drag.suppress_next_click = true;
            self.floating_dock_drag.grab_offset = pending.grab_offset;
            self.floating_dock_drag.pending = None;
            self.floating_dock_drag.snap_back = None;
            self.floating_dock_drag.last_pointer = Some((ev.position, now));
            self.floating_dock_drag.velocity = (0.0, 0.0);
            let g = cx.default_global::<FloatingCaptureDropTargets>();
            g.dragging = true;
        }

        if let Some((prev_pt, prev_t)) = self.floating_dock_drag.last_pointer {
            let dt = now.saturating_duration_since(prev_t).as_secs_f32();
            if dt > 0.001 {
                let vx = f32::from(ev.position.x - prev_pt.x) / dt;
                let vy = f32::from(ev.position.y - prev_pt.y) / dt;
                self.floating_dock_drag.velocity = (
                    self.floating_dock_drag.velocity.0 * 0.45 + vx * 0.55,
                    self.floating_dock_drag.velocity.1 * 0.45 + vy * 0.55,
                );
            }
        }
        self.floating_dock_drag.last_pointer = Some((ev.position, now));

        let viewport = window.viewport_size();
        let (dw, dh) = match self.floating_dock_drag.last_bounds.get() {
            Some(b) => (
                f32::from(b.size.width).max(60.0),
                f32::from(b.size.height).max(60.0),
            ),
            None => (124.0, 112.0),
        };
        let max_x = (f32::from(viewport.width) - dw * 0.35).max(8.0);
        let max_y = (f32::from(viewport.height) - dh * 0.35).max(8.0);
        let prev_pos = self.floating_dock_drag.current_pos;
        let next_x = (f32::from(ev.position.x) - self.floating_dock_drag.grab_offset.0)
            .clamp(-dw * 0.35, max_x);
        let next_y =
            (f32::from(ev.position.y) - self.floating_dock_drag.grab_offset.1).clamp(0.0, max_y);
        self.floating_dock_drag.current_pos = (next_x, next_y);

        let hit = cx
            .try_global::<FloatingCaptureDropTargets>()
            .and_then(|g| g.hit_test(ev.position));
        let g = cx.default_global::<FloatingCaptureDropTargets>();
        let hovered_changed = g.hovered != hit;
        g.hovered = hit;
        if just_started_drag
            || (next_x - prev_pos.0).abs() > f32::EPSILON
            || (next_y - prev_pos.1).abs() > f32::EPSILON
            || hovered_changed
        {
            cx.notify();
        }
    }

    pub(super) fn handle_floating_dock_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.floating_dock_drag.is_pointer_active() {
            return;
        }
        let was_dragging = self.floating_dock_drag.dragging;
        self.finish_floating_dock_drag(ev.position, false, window, cx);
        if was_dragging {
            // 在捕获阶段拦截已完成的拖拽松手，阻止底层缩略图、侧栏会话行或输入框按钮触发误点击。
            cx.stop_propagation();
        }
    }

    pub(super) fn handle_floating_dock_mouse_up_out(
        &mut self,
        ev: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.floating_dock_drag.is_pointer_active() {
            return;
        }
        self.finish_floating_dock_drag(ev.position, true, window, cx);
    }

    fn finish_floating_dock_drag(
        &mut self,
        release_point: Point<Pixels>,
        cancelled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_dragging = self.floating_dock_drag.dragging;
        self.floating_dock_drag.pending = None;
        self.floating_dock_drag.dragging = false;
        self.floating_dock_drag.last_pointer = None;

        // 严格只按松手瞬间坐标与当前活跃窗口命中区判定投放；禁止回退到上一次 move 残留的 `hovered`（P1-04）。
        let window_active = window.is_window_active()
            && !self.blocks_workspace_shortcuts(cx)
            && self.sidebar_context_menu.is_none()
            && self.floating_lightbox_index.is_none();
        let target = cx.try_global::<FloatingCaptureDropTargets>().and_then(|g| {
            resolve_drop_target_on_release(g, release_point, was_dragging, cancelled, window_active)
        });
        if cx.has_global::<FloatingCaptureDropTargets>() {
            let g = cx.global_mut::<FloatingCaptureDropTargets>();
            g.dragging = false;
            g.hovered = None;
            if self.floating_captures.is_empty() {
                g.dock_visible = false;
                g.sidebar_rows.clear();
                g.composer_bounds = None;
            }
        }

        if !was_dragging {
            return;
        }

        if let Some(drop_target) = target {
            self.floating_dock_drag.snap_back = None;
            match drop_target {
                FloatingDropTarget::SidebarSession(sid) => {
                    self.insert_floating_captures_into_session(Some(sid), window, cx);
                }
                FloatingDropTarget::Composer => {
                    self.insert_floating_captures_into_session(None, window, cx);
                }
            }
            return;
        }

        // 未命中任何有效投放区域：以带弧度的弹簧轨迹回弹回右下角原位（reduce_motion 时直接归位）。
        // 注意：此处在鼠标事件回调中执行，禁止调用 `window.request_animation_frame()`（此时
        // `rendered_entity_stack` 为空会触发 panic）；下方的 `cx.notify()` 会触发下一帧
        // `render_floating_capture_dock`，由渲染阶段安全驱动动画帧。
        if cx.reduce_motion() {
            self.floating_dock_drag.snap_back = None;
        } else {
            let viewport = window.viewport_size();
            let dock_scale = floating_dock_scale(viewport);
            let corner_inset = (20.0 * dock_scale).round();
            let rest_pos = self.floating_dock_drag.rest_pos(viewport, corner_inset);
            self.floating_dock_drag.snap_back = Some(CurvedSpringSnapBack::launch(
                self.floating_dock_drag.current_pos,
                rest_pos,
                self.floating_dock_drag.velocity,
            ));
        }
        cx.notify();
    }

    pub(super) fn render_floating_capture_dock(
        &mut self,
        palette: &DesktopPalette,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let has_items = !self.floating_captures.is_empty();
        let presence = motion::surface_presence(
            "floating-capture-dock-presence",
            has_items,
            motion::NORMAL,
            window,
            cx,
        );
        let dy = motion::snap_device_px(10.0 * (1.0 - presence), window.scale_factor());
        let viewport = window.viewport_size();
        let dock_scale = floating_dock_scale(viewport);
        let thumb_w = (112.0 * dock_scale).round();
        let thumb_h = (70.0 * dock_scale).round();
        let more_w = (36.0 * dock_scale).round();
        let header_h = (f32::from(height::INLINE) * dock_scale)
            .max(f32::from(height::INLINE))
            .round();
        let btn_sz = (f32::from(height::INLINE) * dock_scale)
            .max(f32::from(height::INLINE))
            .round();
        let icon_sz = (f32::from(icon::SM) * dock_scale)
            .clamp(f32::from(icon::XS), f32::from(icon::LG))
            .round();
        let grip_sz = (f32::from(icon::XS) * dock_scale)
            .clamp(f32::from(icon::XS), f32::from(icon::MD))
            .round();
        let placeholder_sz = (f32::from(icon::LG) * dock_scale).round();
        let pad = (8.0 * dock_scale).round();
        let gap = (6.0 * dock_scale).round();
        let header_gap = (8.0 * dock_scale).round();
        let action_gap = (4.0 * dock_scale).round();
        let corner_inset = (20.0 * dock_scale).round();

        // 清空或整组插入后的 150ms 退场期间保留只读视觉快照，退场完成后立即释放快照持有（C05 / P2-08）
        if !has_items {
            if presence <= 0.01 {
                self.last_floating_dock_snapshot = None;
                return None;
            }
            let snap = self.last_floating_dock_snapshot.as_ref()?;
            let extra = snap.count.saturating_sub(1);
            let thumb_box = div()
                .relative()
                .w(px(thumb_w))
                .h(px(thumb_h))
                .rounded(radius::CONTROL)
                .bg(palette.bg_surface)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center();
            let thumb_box = if let Some(ref thumb) = snap.thumb {
                thumb_box
                    .child(
                        img(ImageSource::Image(Arc::clone(thumb)))
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                    .children(
                        snap.has_env
                            .then(|| render_dock_env_corner_badge(palette, dock_scale)),
                    )
            } else {
                thumb_box
                    .child(
                        Icon::new(IconName::Image)
                            .size(px(placeholder_sz))
                            .text_color(palette.text_muted),
                    )
                    .children(
                        snap.has_env
                            .then(|| render_dock_env_corner_badge(palette, dock_scale)),
                    )
            };
            let mut body = div().flex().items_center().gap(px(gap)).child(thumb_box);
            if extra > 0 {
                body = body.child(
                    apply_scale(div(), scale::CAPTION_MEDIUM)
                        .font_features(motion::tabular_nums_features())
                        .w(px(more_w))
                        .h(px(thumb_h))
                        .rounded(radius::CONTROL)
                        .bg(palette.bg_surface)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(palette.text_secondary)
                        .child(SharedString::from(format!("+{extra}"))),
                );
            }
            let header = div()
                .w_full()
                .h(px(header_h))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(header_gap))
                .child(
                    div().flex().items_center().child(
                        Icon::new(IconName::GripVertical)
                            .size(px(grip_sz))
                            .text_color(palette.text_muted),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(action_gap))
                        .child(
                            div()
                                .w(px(btn_sz))
                                .h(px(btn_sz))
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Eye)
                                        .size(px(icon_sz))
                                        .text_color(palette.text_secondary),
                                ),
                        )
                        .child(
                            div()
                                .w(px(btn_sz))
                                .h(px(btn_sz))
                                .rounded(radius::CONTROL)
                                .bg(palette.accent_subtle)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Plus)
                                        .size(px(icon_sz))
                                        .text_color(palette.accent_ink),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(12.0)).bg(palette.border_subtle))
                        .child(
                            div()
                                .w(px(btn_sz))
                                .h(px(btn_sz))
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::X)
                                        .size(px(icon_sz))
                                        .text_color(palette.text_secondary),
                                ),
                        ),
                );
            return Some(
                div()
                    .id("floating-capture-dock-exit")
                    .absolute()
                    .right(px(corner_inset))
                    .bottom(px(corner_inset - dy))
                    .p(px(pad))
                    .rounded(radius::SPECIAL)
                    .border_1()
                    .border_color(palette.border_strong)
                    .bg(palette.bg_elevated)
                    .shadow(motion::scale_shadows(
                        palette.craft_lift_shadows(),
                        presence * presence,
                    ))
                    .opacity(0.01 + 0.99 * presence)
                    .flex()
                    .flex_col()
                    .gap(px(gap))
                    .child(header)
                    .child(body)
                    .into_any_element(),
            );
        }

        let latest = self.floating_captures.last()?.clone();
        let count = self.floating_captures.len();
        let extra = count.saturating_sub(1);
        let thumb_img = self.ensure_dock_thumb_loaded(&latest, cx);
        let has_env = latest.has_env_context();

        let reduce_motion = cx.reduce_motion();
        let window_active = window.is_window_active();
        let is_dragging = self.floating_dock_drag.dragging;
        let rest_pos = self.floating_dock_drag.rest_pos(viewport, corner_inset);
        let now = Instant::now();
        let active_override_pos = if is_dragging {
            Some(self.floating_dock_drag.current_pos)
        } else if let Some(ref mut sb) = self.floating_dock_drag.snap_back {
            if reduce_motion || !window_active {
                // 失焦或启用减少动效时直接归位并停帧，不悬停在半途（P2-02）
                self.floating_dock_drag.snap_back = None;
                self.floating_dock_drag.current_pos = rest_pos;
                None
            } else if let Some(pos) = sb.step(rest_pos, now) {
                self.floating_dock_drag.current_pos = pos;
                window.request_animation_frame();
                Some(pos)
            } else {
                self.floating_dock_drag.snap_back = None;
                self.floating_dock_drag.current_pos = rest_pos;
                None
            }
        } else {
            None
        };

        // 轻微上下悬浮动效（0..+5px 周期 3.4s）：悬停/拖拽/回弹/失焦或减少动效时归位并停帧（P2-02）
        let want_bob = !reduce_motion
            && window_active
            && active_override_pos.is_none()
            && self.floating_dock_drag.pending.is_none()
            && !self.floating_dock_drag.hovered
            && presence >= 0.99;
        let bob_dy = if reduce_motion || !window_active || active_override_pos.is_some() {
            self.floating_dock_drag.bob_weight = 0.0;
            self.floating_dock_drag.bob_last_tick = None;
            0.0
        } else {
            let origin = *self.floating_dock_drag.bob_origin.get_or_insert(now);
            let dt = self
                .floating_dock_drag
                .bob_last_tick
                .replace(now)
                .map_or(0.016, |prev| {
                    now.saturating_duration_since(prev)
                        .as_secs_f32()
                        .clamp(0.001, 0.05)
                });
            let target_w = if want_bob { 1.0_f32 } else { 0.0_f32 };
            let step = (dt * 6.0).min(1.0);
            self.floating_dock_drag.bob_weight +=
                (target_w - self.floating_dock_drag.bob_weight) * step;
            if (target_w - self.floating_dock_drag.bob_weight).abs() < 0.004 {
                self.floating_dock_drag.bob_weight = target_w;
            }
            if want_bob || self.floating_dock_drag.bob_weight > 0.004 {
                window.request_animation_frame();
            } else {
                self.floating_dock_drag.bob_last_tick = None;
            }
            let elapsed = now.saturating_duration_since(origin).as_secs_f32();
            let phase = elapsed * std::f32::consts::TAU / 3.4;
            // 0 .. +5px 向上轻浮（(1 - cos)/2 ∈ [0, 1]），避免底部超出视口边界
            let lift = 0.5 * (1.0 - phase.cos());
            motion::snap_device_px(
                5.0 * dock_scale * self.floating_dock_drag.bob_weight * lift,
                window.scale_factor(),
            )
        };

        let ent_eye = entity.clone();
        let ent_thumb = entity.clone();
        let ent_plus = entity.clone();
        let ent_close = entity.clone();
        let ent_more = entity.clone();
        let ent_drag_down = entity.clone();
        let ent_hover = entity.clone();
        let on_composer = self.is_on_composer_route();

        // Top bar (`czSHY` / `JQBoO`): left 6-dot drag grip (`GripVertical`), right eye / accent-tint plus / neutral close
        let top_bar = div()
            .w_full()
            .h(px(header_h))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(header_gap))
            .child(
                div().flex().items_center().child(
                    Icon::new(IconName::GripVertical)
                        .size(px(grip_sz))
                        .text_color(if is_dragging {
                            palette.accent_ink
                        } else {
                            palette.text_muted
                        }),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(action_gap))
                    .child(
                        div()
                            .id("floating-capture-preview-btn")
                            .test_support()
                            .a11y_button("floating-capture-preview-btn", "预览暂存截图")
                            .desktop_tooltip("floating-capture-preview-btn", "预览暂存截图")
                            .tab_index(0)
                            .cursor(CursorStyle::Arrow)
                            .w(px(btn_sz))
                            .h(px(btn_sz))
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                let prior = w.focused(cx);
                                ent_eye.update(cx, |this, cx| {
                                    if !this.floating_captures.is_empty() {
                                        this.floating_lightbox_prior_focus = prior;
                                        this.floating_lightbox_index =
                                            Some(this.floating_captures.len() - 1);
                                        this.floating_lightbox_close_focus.focus(w, cx);
                                        cx.notify();
                                    }
                                });
                            })
                            .child(
                                Icon::new(IconName::Eye)
                                    .size(px(icon_sz))
                                    .text_color(palette.text_secondary),
                            ),
                    )
                    .child(
                        div()
                            .id("floating-capture-insert-btn")
                            .test_support()
                            .a11y_button(
                                "floating-capture-insert-btn",
                                if on_composer {
                                    "添加到当前会话"
                                } else {
                                    "添加到新会话"
                                },
                            )
                            .desktop_tooltip(
                                "floating-capture-insert-btn",
                                if on_composer {
                                    "添加到当前会话"
                                } else {
                                    "添加到新会话"
                                },
                            )
                            .tab_index(0)
                            .cursor(CursorStyle::Arrow)
                            .w(px(btn_sz))
                            .h(px(btn_sz))
                            .rounded(radius::CONTROL)
                            .bg(palette.accent_subtle)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.accent_solid.opacity(0.20)))
                            .active(|s| s.bg(palette.accent_solid.opacity(0.28)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                ent_plus.update(cx, |this, cx| {
                                    this.insert_floating_captures_into_session(None, w, cx);
                                });
                            })
                            .child(
                                Icon::new(IconName::Plus)
                                    .size(px(icon_sz))
                                    .text_color(palette.accent_ink),
                            ),
                    )
                    .child(div().w(px(1.0)).h(px(12.0)).bg(palette.border_subtle))
                    .child(
                        div()
                            .id("floating-capture-close-btn")
                            .test_support()
                            .a11y_button("floating-capture-close-btn", "关闭并删除暂存截图")
                            .desktop_tooltip("floating-capture-close-btn", "关闭并删除暂存截图")
                            .tab_index(0)
                            .cursor(CursorStyle::Arrow)
                            .w(px(btn_sz))
                            .h(px(btn_sz))
                            .rounded(radius::CONTROL)
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(palette.status_danger_subtle))
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                ent_close.update(cx, |this, cx| {
                                    this.clear_floating_captures(cx);
                                });
                            })
                            .child(
                                Icon::new(IconName::X)
                                    .size(px(icon_sz))
                                    .text_color(palette.text_secondary),
                            ),
                    ),
            );

        let thumb_container = div()
            .id("floating-capture-thumb")
            .test_support()
            .a11y_button("floating-capture-thumb", "点击预览暂存截图")
            .cursor(if is_dragging {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::Arrow
            })
            .relative()
            .w(px(thumb_w))
            .h(px(thumb_h))
            .rounded(radius::CONTROL)
            .bg(palette.bg_surface)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .on_click(move |_, w, cx| {
                let prior = w.focused(cx);
                let handled = ent_thumb.update(cx, |this, cx| {
                    if this.floating_dock_drag.dragging
                        || this.floating_dock_drag.take_suppressed_click()
                    {
                        return false;
                    }
                    if !this.floating_captures.is_empty() {
                        this.floating_lightbox_prior_focus = prior;
                        this.floating_lightbox_index = Some(this.floating_captures.len() - 1);
                        this.floating_lightbox_close_focus.focus(w, cx);
                        cx.notify();
                        return true;
                    }
                    false
                });
                if handled {
                    cx.stop_propagation();
                }
            });
        let thumb_container = if let Some(img_arc) = thumb_img {
            thumb_container
                .child(
                    img(ImageSource::Image(img_arc))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .children(has_env.then(|| render_dock_env_corner_badge(palette, dock_scale)))
        } else {
            thumb_container
                .child(
                    Icon::new(IconName::Image)
                        .size(px(placeholder_sz))
                        .text_color(palette.text_muted),
                )
                .children(has_env.then(|| render_dock_env_corner_badge(palette, dock_scale)))
        };

        let mut body = div()
            .flex()
            .items_center()
            .gap(px(gap))
            .child(thumb_container);

        // Multi-capture equal-height counter slot matching `czSHY` / `onnDf` (`36×68` scaled)
        if extra > 0 {
            body = body.child(
                apply_scale(div(), scale::CAPTION_MEDIUM)
                    .font_features(motion::tabular_nums_features())
                    .id("floating-capture-more-btn")
                    .cursor(if is_dragging {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::Arrow
                    })
                    .w(px(more_w))
                    .h(px(thumb_h))
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.text_secondary)
                    .hover(|s| s.bg(palette.bg_item_hover))
                    .on_click(move |_, w, cx| {
                        let prior = w.focused(cx);
                        let handled = ent_more.update(cx, |this, cx| {
                            if this.floating_dock_drag.dragging
                                || this.floating_dock_drag.take_suppressed_click()
                            {
                                return false;
                            }
                            if !this.floating_captures.is_empty() {
                                this.floating_lightbox_prior_focus = prior;
                                this.floating_lightbox_index =
                                    Some(this.floating_captures.len() - 1);
                                this.floating_lightbox_close_focus.focus(w, cx);
                                cx.notify();
                                return true;
                            }
                            false
                        });
                        if handled {
                            cx.stop_propagation();
                        }
                    })
                    .child(SharedString::from(format!("+{extra}"))),
            );
        }

        let bounds_cell = Rc::clone(&self.floating_dock_drag.last_bounds);
        let dock_cursor = if is_dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        };
        let mut dock = div()
            .id("floating-capture-dock")
            .test_support()
            .a11y_region(
                "floating-capture-dock",
                format!("暂存截图悬浮窗，共 {count} 张"),
            )
            .absolute()
            .cursor(dock_cursor)
            .p(px(pad))
            .rounded(radius::SPECIAL)
            .border_1()
            .border_color(if is_dragging {
                palette.accent_ink
            } else {
                palette.border_strong
            })
            .bg(palette.bg_elevated)
            .shadow(if is_dragging {
                palette.craft_stack_shadows()
            } else {
                motion::scale_shadows(palette.craft_lift_shadows(), presence * presence)
            })
            .opacity(0.01 + 0.99 * presence)
            .flex()
            .flex_col()
            .gap(px(gap))
            .on_prepaint(move |bounds, _, _| {
                bounds_cell.set(Some(bounds));
            })
            .on_hover(move |active, _, cx| {
                ent_hover.update(cx, |this, cx| {
                    if this.floating_dock_drag.hovered != *active {
                        this.floating_dock_drag.hovered = *active;
                        cx.notify();
                    }
                });
            })
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                ent_drag_down.update(cx, |this, cx| {
                    // 支持回弹飞行中途随时重新抓起
                    let cur_origin = if this.floating_dock_drag.snap_back.is_some() {
                        this.floating_dock_drag.snap_back = None;
                        this.floating_dock_drag.current_pos
                    } else if let Some(b) = this.floating_dock_drag.last_bounds.get() {
                        (f32::from(b.origin.x), f32::from(b.origin.y))
                    } else {
                        let vp = window.viewport_size();
                        let s = floating_dock_scale(vp);
                        this.floating_dock_drag.rest_pos(vp, (20.0 * s).round())
                    };
                    let grab_offset = (
                        f32::from(ev.position.x) - cur_origin.0,
                        f32::from(ev.position.y) - cur_origin.1,
                    );
                    this.floating_dock_drag.current_pos = cur_origin;
                    this.floating_dock_drag.suppress_next_click = false;
                    this.floating_dock_drag.pending = Some(DockPendingPress {
                        start_pointer: ev.position,
                        grab_offset,
                    });
                    cx.notify();
                });
            })
            .child(top_bar)
            .child(body);

        if let Some((px_x, px_y)) = active_override_pos {
            dock = dock.left(px(px_x)).top(px(px_y));
        } else {
            dock = dock
                .right(px(corner_inset))
                .bottom(px(corner_inset - dy + bob_dy));
        }

        Some(dock.into_any_element())
    }

    pub(super) fn render_floating_capture_lightbox(
        &mut self,
        chrome: ShellChrome,
        entity: &Entity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active_entry = self.floating_lightbox_index.and_then(|idx| {
            let total = self.floating_captures.len();
            if total == 0 {
                return None;
            }
            let clamped = idx.min(total - 1);
            Some((clamped, total, self.floating_captures[clamped].clone()))
        });

        let scrim_p = motion::surface_presence(
            "floating-image-lightbox",
            active_entry.is_some(),
            motion::MODAL_OPEN,
            window,
            cx,
        );

        if let Some((clamped, total, entry)) = active_entry {
            let has_env = entry.has_env_context();
            let title = SharedString::from(format!("暂存截图 {}", clamped + 1));

            let ent_close = entity.clone();
            let ent_strip = entity.clone();
            let on_strip_env: Option<LightboxActionCb> = has_env.then(|| {
                Rc::new(move |_: &mut Window, cx: &mut App| {
                    ent_strip.update(cx, |this, cx| {
                        if let Some(item) = this.floating_captures.get_mut(clamped) {
                            item.clear_env_context();
                        }
                        this.show_top_notice("已移除附带环境文本，降级为普通图片", cx);
                        cx.notify();
                    });
                }) as LightboxActionCb
            });

            let on_prev: Option<LightboxActionCb> = (clamped > 0).then(|| {
                let ent = entity.clone();
                Rc::new(move |_: &mut Window, cx: &mut App| {
                    ent.update(cx, |this, cx| {
                        this.floating_lightbox_index = Some(clamped - 1);
                        cx.notify();
                    });
                }) as LightboxActionCb
            });
            let on_next: Option<LightboxActionCb> = (clamped + 1 < total).then(|| {
                let ent = entity.clone();
                Rc::new(move |_: &mut Window, cx: &mut App| {
                    ent.update(cx, |this, cx| {
                        this.floating_lightbox_index = Some(clamped + 1);
                        cx.notify();
                    });
                }) as LightboxActionCb
            });

            let ent_del = entity.clone();
            let on_delete: LightboxActionCb = Rc::new(move |w: &mut Window, cx: &mut App| {
                ent_del.update(cx, |this, cx| {
                    if clamped < this.floating_captures.len() {
                        if this.floating_captures.len() == 1 {
                            this.capture_dock_exit_snapshot();
                        }
                        let removed = this.floating_captures.remove(clamped);
                        evict_floating_entry_caches(&removed, cx);
                        if let Some(cid) = removed.capture_id().map(str::to_owned) {
                            let client = this.client.clone();
                            cx.spawn(async move |_, _| {
                                let _ = client.delete_staged_capture(cid).await;
                            })
                            .detach();
                        }
                    }
                    if this.floating_captures.is_empty() {
                        this.close_floating_lightbox(w, cx);
                    } else {
                        this.floating_lightbox_index =
                            Some(clamped.min(this.floating_captures.len() - 1));
                        cx.notify();
                    }
                });
            });

            let queue_nav = Some(LightboxQueueNav {
                index: clamped,
                total,
                show_blank_env_panel: true,
                on_prev,
                on_next,
                on_delete: Some(on_delete),
            });

            match self.ensure_lightbox_image_loaded(&entry, cx) {
                FloatingLightboxLoad::Loaded(image) => {
                    let (dimensions, draft_handle) = match &entry {
                        FloatingCaptureEntry::Loaded(h) => (Some(h.dimensions()), Some(h.clone())),
                        FloatingCaptureEntry::StagedDisk { .. } => (None, None),
                    };
                    let target = LightboxImageTarget {
                        title,
                        dimensions,
                        image,
                        prior_focus: self.floating_lightbox_prior_focus.clone(),
                        env_context: entry.env_context(),
                        draft_image_handle: draft_handle,
                        readonly_queue: None,
                    };
                    self.last_floating_lightbox = Some(target.clone());
                    return Some(
                        render_image_lightbox_modal_with_nav(
                            scrim_p,
                            &target,
                            &chrome.palette,
                            chrome.transparency_enabled,
                            chrome.scale_factor,
                            window.viewport_size(),
                            &self.floating_lightbox_trap_focus,
                            &self.floating_lightbox_close_focus,
                            move |w, cx| {
                                ent_close.update(cx, |this, cx| {
                                    this.close_floating_lightbox(w, cx);
                                });
                            },
                            on_strip_env,
                            queue_nav,
                            window,
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                FloatingLightboxLoad::Loading => {
                    let target = LightboxPlaceholderTarget {
                        title,
                        item_id: SharedString::from(entry.dock_cache_key()),
                        env_context: entry.env_context(),
                        stage: LightboxStagePlaceholder::Loading,
                    };
                    return Some(
                        render_image_lightbox_placeholder_modal_with_nav(
                            scrim_p,
                            &target,
                            &chrome.palette,
                            chrome.transparency_enabled,
                            chrome.scale_factor,
                            window.viewport_size(),
                            &self.floating_lightbox_trap_focus,
                            &self.floating_lightbox_close_focus,
                            move |w, cx| {
                                ent_close.update(cx, |this, cx| {
                                    this.close_floating_lightbox(w, cx);
                                });
                            },
                            on_strip_env,
                            queue_nav,
                            window,
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                FloatingLightboxLoad::Failed => {
                    let ent_retry = entity.clone();
                    let on_retry: LightboxActionCb =
                        Rc::new(move |_: &mut Window, cx: &mut App| {
                            ent_retry.update(cx, |this, cx| {
                                if let Some(item) = this.floating_captures.get(clamped).cloned() {
                                    evict_floating_entry_caches(&item, cx);
                                    cx.notify();
                                }
                            });
                        });
                    let target = LightboxPlaceholderTarget {
                        title,
                        item_id: SharedString::from(entry.dock_cache_key()),
                        env_context: entry.env_context(),
                        stage: LightboxStagePlaceholder::Failed {
                            message: SharedString::from("暂存截图读取失败，文件不可读或已移除。"),
                            on_retry: Some(on_retry),
                        },
                    };
                    return Some(
                        render_image_lightbox_placeholder_modal_with_nav(
                            scrim_p,
                            &target,
                            &chrome.palette,
                            chrome.transparency_enabled,
                            chrome.scale_factor,
                            window.viewport_size(),
                            &self.floating_lightbox_trap_focus,
                            &self.floating_lightbox_close_focus,
                            move |w, cx| {
                                ent_close.update(cx, |this, cx| {
                                    this.close_floating_lightbox(w, cx);
                                });
                            },
                            on_strip_env,
                            queue_nav,
                            window,
                            cx,
                        )
                        .into_any_element(),
                    );
                }
            }
        }

        if scrim_p > 0.001 {
            self.last_floating_lightbox.as_ref().map(|target| {
                render_image_lightbox_modal_inert(
                    scrim_p,
                    target,
                    &chrome.palette,
                    chrome.transparency_enabled,
                    chrome.scale_factor,
                    window.viewport_size(),
                    window,
                    cx,
                )
                .into_any_element()
            })
        } else {
            self.last_floating_lightbox = None;
            None
        }
    }
}

fn resolve_drop_target_on_release(
    targets: &FloatingCaptureDropTargets,
    release_point: Point<Pixels>,
    was_dragging: bool,
    cancelled: bool,
    window_active: bool,
) -> Option<FloatingDropTarget> {
    if !was_dragging || cancelled || !window_active {
        return None;
    }
    targets.hit_test(release_point)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;

    fn capture_png() -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn test_shell(
        cx: &mut gpui::TestAppContext,
        rt: &tokio::runtime::Runtime,
    ) -> gpui::WindowHandle<AppShell> {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::shell::register_shell_keys(cx);
        });
        let snapshot = cst_client::state::ClientSnapshot::default();
        let geometry = crate::resolve_startup_window_geometry(&snapshot.desktop_settings, &[]);
        let client = cst_client::ClientHandle::for_snapshot_test(rt.handle(), snapshot);
        cx.open_window(gpui::size(px(1200.0), px(760.0)), move |window, cx| {
            AppShell::new(client, &geometry, None, window, cx)
        })
    }

    #[gpui::test]
    fn standalone_shell_releases_voice_on_deactivation(cx: &mut gpui::TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let win = test_shell(cx, &rt);
        cx.simulate_window_pointer_state(*win, true, true);
        win.update(cx, |shell, _, _| {
            shell.pressed_voice_hotkey = Some("F2".into());
        })
        .unwrap();
        cx.simulate_window_pointer_state(*win, false, false);
        cx.run_until_parked();
        win.read_with(cx, |shell, _| assert!(shell.pressed_voice_hotkey.is_none()))
            .unwrap();
    }

    #[gpui::test]
    fn overflow_capture_survives_server_cleanup_and_is_removed_after_insert(
        cx: &mut gpui::TestAppContext,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let win = test_shell(cx, &rt);
        let png = capture_png();
        let server_file = DesktopStagingFile::write(&std::env::temp_dir(), &png).unwrap();
        let server_path = server_file.0.clone();
        let first_id = uuid::Uuid::new_v4().to_string();

        win.update(cx, |shell, _, cx| {
            let pool = shell.client.with_workspace(|ws| ws.image_pool().clone());
            for i in 0..=SOFT_FLOATING_MEMORY_CAP {
                let handle = pool
                    .admit_captured_image(
                        png.clone(),
                        Some(format!("capture-{i}.png")),
                        None,
                        Some(if i == 0 {
                            first_id.clone()
                        } else {
                            format!("{first_id}-{i}")
                        }),
                        Some(server_path.to_string_lossy().into_owned()),
                    )
                    .unwrap();
                shell.push_floating_entry(FloatingCaptureEntry::Loaded(handle), cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        let local_path = win
            .read_with(cx, |shell, _| {
                assert_eq!(shell.floating_captures.len(), SOFT_FLOATING_MEMORY_CAP + 1);
                shell.floating_captures[0]
                    .disk_path()
                    .expect("overflow entry was demoted")
                    .to_path_buf()
            })
            .unwrap();

        drop(server_file);
        assert!(!server_path.exists());
        assert_ne!(server_path, local_path);
        assert_eq!(read_staged_file_capped(&local_path), Some(png.clone()));

        win.update(cx, |shell, window, cx| {
            shell.insert_floating_captures_into_session(None, window, cx);
            assert!(shell.floating_captures.is_empty());
            shell.client.with_workspace(|ws| {
                let draft = ws.draft(&DraftKey::NewSession).unwrap();
                assert_eq!(draft.images.len(), SOFT_FLOATING_MEMORY_CAP + 1);
                assert_eq!(draft.images[0].capture_id(), Some(first_id.as_str()));
                assert_eq!(draft.images[0].compressed_bytes(), png.as_slice());
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!local_path.exists());
    }

    #[gpui::test]
    fn floating_lightbox_keeps_focus_until_a_higher_modal_opens(cx: &mut gpui::TestAppContext) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let win = test_shell(cx, &rt);
        cx.simulate_window_pointer_state(*win, true, true);
        win.update(cx, |shell, window, cx| {
            assert!(shell.focus_primary_input(window, cx));
            let handle = shell
                .client
                .with_workspace(|ws| {
                    ws.image_pool().admit_captured_image(
                        capture_png(),
                        None,
                        None,
                        Some("modal-test".to_owned()),
                        None,
                    )
                })
                .unwrap();
            shell.push_floating_entry(FloatingCaptureEntry::Loaded(handle), cx);
            shell.floating_lightbox_prior_focus = window.focused(cx);
            shell.floating_lightbox_index = Some(0);
            shell.floating_lightbox_close_focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
        cx.update_window(*win, |_, window, cx| {
            window.render_frame(cx);
            window.press("ctrl-j", cx);
        })
        .unwrap();
        win.update(cx, |shell, window, cx| {
            assert!(shell.floating_lightbox_close_focus.is_focused(window));
            assert!(!shell.focus_primary_input(window, cx));
            shell.exit_dialog = Some(super::super::ExitDialogModalState {
                report: cst_client::ExitCheckReport {
                    running_sessions: 0,
                    pending_server_inbox: 0,
                    active_exports: 0,
                    active_runbook_runs: 0,
                    active_shells: 0,
                    unresolved_local_outbox: 0,
                    unsent_drafts: 1,
                },
                exiting: false,
                prior_focus: window.focused(cx),
            });
            shell.exit_cancel_focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
        cx.update_window(*win, |_, window, cx| {
            window.render_frame(cx);
            window.click("exit-dialog-cancel-btn", cx);
        })
        .unwrap();
        win.read_with(cx, |shell, _| {
            assert!(
                shell.exit_dialog.is_none(),
                "exit dialog must receive the click"
            );
            assert_eq!(shell.floating_lightbox_index, Some(0));
        })
        .unwrap();
    }
    use gpui::{point, size};

    #[test]
    fn sidebar_projection_rejects_rows_hidden_by_scroll_clip() {
        let rect = |y| Bounds {
            origin: point(px(0.0), px(y)),
            size: size(px(200.0), px(36.0)),
        };
        let mut targets = FloatingCaptureDropTargets::default();
        targets.register_sidebar_row("hidden".into(), rect(8.0), rect(60.0));
        targets.register_sidebar_row("partial".into(), rect(39.0), rect(60.0));
        assert_eq!(targets.hit_test(point(px(40.0), px(50.0))), None);
        assert_eq!(
            targets.hit_test(point(px(40.0), px(66.0))),
            Some(FloatingDropTarget::SidebarSession("partial".into()))
        );
    }

    #[test]
    fn release_outside_drop_target_never_falls_back_to_stale_hovered_session() {
        let mut targets = FloatingCaptureDropTargets {
            dock_visible: true,
            dragging: true,
            hovered: Some(FloatingDropTarget::SidebarSession("session-a".into())),
            sidebar_rows: vec![(
                "session-a".into(),
                Bounds::new(point(px(10.0), px(50.0)), size(px(200.0), px(36.0))),
            )],
            composer_bounds: Some(Bounds::new(
                point(px(300.0), px(500.0)),
                size(px(500.0), px(120.0)),
            )),
        };

        // Last move was over session-a, release point is in blank area -> must snap back (None)
        assert_eq!(
            resolve_drop_target_on_release(
                &targets,
                point(px(260.0), px(200.0)),
                true,
                false,
                true
            ),
            None
        );
        // MouseUpOut (`cancelled = true`) even at old session-a coordinates -> must snap back (None)
        assert_eq!(
            resolve_drop_target_on_release(&targets, point(px(40.0), px(64.0)), true, true, true),
            None
        );
        // Inactive window -> must snap back (None)
        assert_eq!(
            resolve_drop_target_on_release(&targets, point(px(40.0), px(64.0)), true, false, false),
            None
        );
        // Valid active release inside session-a bounds -> hits session-a
        assert_eq!(
            resolve_drop_target_on_release(&targets, point(px(40.0), px(64.0)), true, false, true),
            Some(FloatingDropTarget::SidebarSession("session-a".into()))
        );
        // Sidebar row removed/scrolled before release -> no hit even if hovered was stale
        targets.sidebar_rows.clear();
        assert_eq!(
            resolve_drop_target_on_release(&targets, point(px(40.0), px(64.0)), true, false, true),
            None
        );
    }

    #[test]
    fn bounded_async_image_cache_enforces_byte_budget_and_eviction() {
        let mut cache = BoundedAsyncImageCache::new(4, 1024);
        let mk = |n: usize| gpui_image_from_bytes("image/png", vec![0u8; n]);
        let stale = cache.mark_loading("k1".into());
        cache.remove("k1");
        cache.finish("k1".into(), stale, Some((mk(600), 600)));
        assert!(cache.lookup("k1").is_none());
        let first = cache.mark_loading("k1".into());
        cache.finish("k1".into(), stale, None);
        assert!(matches!(cache.lookup("k1"), Some(AsyncImageSlot::Loading(id)) if id == first));
        cache.finish("k1".into(), first, Some((mk(600), 600)));
        let second = cache.mark_loading("k2".into());
        cache.finish("k2".into(), second, Some((mk(600), 600)));
        // 600 + 600 > 1024 -> k1 must be evicted so total_bytes stays <= 1024
        assert!(cache.lookup("k1").is_none());
        assert!(matches!(
            cache.lookup("k2"),
            Some(AsyncImageSlot::Loaded { bytes: 600, .. })
        ));
        assert_eq!(cache.total_bytes, 600);

        cache.remove("k2");
        assert_eq!(cache.total_bytes, 0);
        assert!(cache.lookup("k2").is_none());
    }

    #[gpui::test]
    async fn dock_thumb_drag_hits_composer_and_sidebar_while_click_opens_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::Render;
        use gpui_kit::InputEvent as _;
        use gpui_kit::prelude::FluentBuilder as _;

        struct DockDragHarness {
            drag: FloatingDockDragState,
            dropped: Vec<FloatingDropTarget>,
            preview_opens: usize,
            snap_backs: usize,
        }

        impl Render for DockDragHarness {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                {
                    let g = cx.default_global::<FloatingCaptureDropTargets>();
                    g.dock_visible = true;
                    g.dragging = self.drag.dragging;
                    g.sidebar_rows.clear();
                    g.composer_bounds = None;
                }
                let ent_down = cx.entity();
                let ent_click = cx.entity();
                let is_dragging = self.drag.dragging;
                let (dock_x, dock_y) = if is_dragging {
                    self.drag.current_pos
                } else {
                    (520.0, 360.0)
                };

                div()
                    .id("drag-harness-root")
                    .size_full()
                    .relative()
                    .when(self.drag.is_pointer_active(), |el| {
                        el.on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                            if !ev.dragging() {
                                this.drag.pending = None;
                                this.drag.dragging = false;
                                return;
                            }
                            if !this.drag.dragging
                                && let Some(pending) = this.drag.pending
                            {
                                let dx = f32::from(ev.position.x - pending.start_pointer.x);
                                let dy = f32::from(ev.position.y - pending.start_pointer.y);
                                if dx.hypot(dy) < DOCK_DRAG_THRESHOLD_PX {
                                    return;
                                }
                                this.drag.dragging = true;
                                this.drag.suppress_next_click = true;
                                this.drag.grab_offset = pending.grab_offset;
                                this.drag.pending = None;
                            }
                            if this.drag.dragging {
                                this.drag.current_pos = (
                                    f32::from(ev.position.x) - this.drag.grab_offset.0,
                                    f32::from(ev.position.y) - this.drag.grab_offset.1,
                                );
                                cx.notify();
                            }
                        }))
                        .capture_any_mouse_up(cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                            if ev.button != MouseButton::Left {
                                return;
                            }
                            let was_dragging = this.drag.dragging;
                            this.drag.pending = None;
                            this.drag.dragging = false;
                            if !was_dragging {
                                return;
                            }
                            let hit = cx.try_global::<FloatingCaptureDropTargets>().and_then(|g| {
                                resolve_drop_target_on_release(
                                    g,
                                    ev.position,
                                    true,
                                    false,
                                    window.is_window_active(),
                                )
                            });
                            if let Some(target) = hit {
                                this.dropped.push(target);
                            } else {
                                this.snap_backs += 1;
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                    })
                    .child(
                        div()
                            .id("harness-sidebar-row")
                            .test_support()
                            .absolute()
                            .left(px(16.0))
                            .top(px(40.0))
                            .w(px(180.0))
                            .h(px(36.0))
                            .on_prepaint(|bounds, _, cx| {
                                let g = cx.global_mut::<FloatingCaptureDropTargets>();
                                if g.dock_visible || g.dragging {
                                    g.sidebar_rows.push(("sess-1".into(), bounds));
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("harness-composer")
                            .test_support()
                            .absolute()
                            .left(px(240.0))
                            .top(px(340.0))
                            .w(px(240.0))
                            .h(px(90.0))
                            .on_prepaint(|bounds, _, cx| {
                                let g = cx.global_mut::<FloatingCaptureDropTargets>();
                                if g.dock_visible || g.dragging {
                                    g.composer_bounds = Some(bounds);
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("harness-dock")
                            .test_support()
                            .absolute()
                            .left(px(dock_x))
                            .top(px(dock_y))
                            .w(px(124.0))
                            .h(px(108.0))
                            .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                cx.stop_propagation();
                                ent_down.update(cx, |this, cx| {
                                    this.drag.current_pos = (dock_x, dock_y);
                                    this.drag.suppress_next_click = false;
                                    this.drag.pending = Some(DockPendingPress {
                                        start_pointer: ev.position,
                                        grab_offset: (
                                            f32::from(ev.position.x) - dock_x,
                                            f32::from(ev.position.y) - dock_y,
                                        ),
                                    });
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .id("harness-dock-thumb")
                                    .test_support()
                                    .size_full()
                                    .on_click(move |_, _, cx| {
                                        let handled = ent_click.update(cx, |this, cx| {
                                            if this.drag.dragging
                                                || this.drag.take_suppressed_click()
                                            {
                                                return false;
                                            }
                                            this.preview_opens += 1;
                                            cx.notify();
                                            true
                                        });
                                        if handled {
                                            cx.stop_propagation();
                                        }
                                    }),
                            ),
                    )
            }
        }

        let win = cx.open_window(size(px(720.0), px(520.0)), |_, _| DockDragHarness {
            drag: FloatingDockDragState::default(),
            dropped: Vec::new(),
            preview_opens: 0,
            snap_backs: 0,
        });
        cx.simulate_window_pointer_state(*win, true, true);

        let drag_to = |cx: &mut gpui::TestAppContext, to: Point<Pixels>| {
            cx.update_window(*win, |_, window, cx| {
                window.render_frame(cx);
                let from = window.find("harness-dock-thumb").bounds().center();
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: from,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                window.dispatch_event(
                    MouseMoveEvent {
                        position: to,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                window.dispatch_event(
                    MouseUpEvent {
                        button: MouseButton::Left,
                        position: to,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
            })
            .unwrap();
        };

        let (composer_pt, sidebar_pt, blank_pt) = cx
            .update_window(*win, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("harness-composer").bounds().center(),
                    window.find("harness-sidebar-row").bounds().center(),
                    point(px(300.0), px(120.0)),
                )
            })
            .unwrap();

        // 1. 拖动缩略图到主输入框：命中 Composer 且不误开预览
        drag_to(cx, composer_pt);
        // 2. 拖动缩略图到左侧会话行：命中 SidebarSession("sess-1") 且不误开预览
        drag_to(cx, sidebar_pt);
        // 3. 拖动缩略图到空白区：触发回弹且不误开预览
        drag_to(cx, blank_pt);

        // 4. 普通点击缩略图：正常打开预览
        cx.update_window(*win, |_, window, cx| {
            let thumb = window.find("harness-dock-thumb").bounds().center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: thumb,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: thumb,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();

        win.read_with(cx, |v, _| {
            assert_eq!(
                v.dropped,
                vec![
                    FloatingDropTarget::Composer,
                    FloatingDropTarget::SidebarSession("sess-1".into()),
                ]
            );
            assert_eq!(v.snap_backs, 1);
            assert_eq!(v.preview_opens, 1);
        })
        .unwrap();
    }

    #[gpui::test]
    fn failed_staged_disk_capture_keeps_lightbox_controls_and_recovers_on_retry(
        cx: &mut gpui::TestAppContext,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let win = test_shell(cx, &rt);
        let png = capture_png();
        let missing_path =
            std::env::temp_dir().join(format!("cst-missing-capture-{}.png", uuid::Uuid::new_v4()));
        let missing_id = format!("staged-missing-{}", uuid::Uuid::new_v4());

        win.update(cx, |shell, window, cx| {
            let loaded_handle = shell
                .client
                .with_workspace(|ws| {
                    ws.image_pool().admit_captured_image(
                        png.clone(),
                        Some("loaded.png".to_owned()),
                        None,
                        Some("loaded-0".to_owned()),
                        None,
                    )
                })
                .unwrap();
            shell
                .floating_captures
                .push(FloatingCaptureEntry::Loaded(loaded_handle));
            shell
                .floating_captures
                .push(FloatingCaptureEntry::StagedDisk {
                    capture_id: missing_id.clone(),
                    mime_type: "image/png".to_owned(),
                    staged_path: Some(missing_path.to_string_lossy().into_owned()),
                    local_copy: None,
                    env_context: None,
                    file_name: Some("missing.png".to_owned()),
                });
            shell.floating_lightbox_index = Some(1);
            shell.floating_lightbox_close_focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();

        // Render frame 1 (triggers async load -> Loading placeholder), settle background read -> Failed placeholder.
        cx.update_window(*win, |_, window, cx| {
            window.refresh();
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(*win, |_, window, cx| {
            window.refresh();
            window.render_frame(cx);
            assert!(window.try_find("image-lightbox-focus-trap").is_some());
            assert!(
                window
                    .try_find("image-lightbox-placeholder-stage")
                    .is_some()
            );
            assert!(window.try_find("image-lightbox-retry-btn").is_some());
            assert!(window.try_find("image-lightbox-prev-btn").is_some());
            assert!(window.try_find("image-lightbox-delete-btn").is_some());
        })
        .unwrap();

        // Restore the missing file on disk, click Retry, and confirm the image loads cleanly.
        std::fs::write(&missing_path, &png).unwrap();
        cx.update_window(*win, |_, window, cx| {
            window.click("image-lightbox-retry-btn", cx);
            window.refresh();
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(*win, |_, window, cx| {
            window.refresh();
            window.render_frame(cx);
            assert!(window.try_find("image-lightbox-retry-btn").is_none());
            assert!(window.try_find("image-lightbox-copy-btn").is_some());
        })
        .unwrap();

        // Verify navigation back to index 0 works from the same lightbox.
        cx.update_window(*win, |_, window, cx| {
            window.click("image-lightbox-prev-btn", cx);
        })
        .unwrap();
        win.read_with(cx, |shell, _| {
            assert_eq!(shell.floating_lightbox_index, Some(0));
        })
        .unwrap();

        let _ = std::fs::remove_file(&missing_path);
    }
}
