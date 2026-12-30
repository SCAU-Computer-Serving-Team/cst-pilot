use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cst_client::SharedImageHandle;
use gpui::{
    Bounds, BoxShadow, ClipboardItem, CursorStyle, Entity, FontWeight, Image, ImageFormat,
    ImageSource, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, Pixels, Point, RenderImage, ScrollDelta, ScrollEvent, Size,
    StyledImage as _, point,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::FocusTrapElement;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::{ElementExt as _, Icon};
use gpui_kit::{
    App, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, img, px,
};
use image::ImageDecoder as _;
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_scrim};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, motion, radius, scale, space,
};

pub type LightboxActionCb = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Debug, Clone)]
pub struct LightboxQueueEntry {
    pub title: SharedString,
    pub dimensions: Option<(u32, u32)>,
    pub image: Arc<Image>,
    pub env_context: Option<Value>,
}

/// 历史消息 / 待发消息只读多图队列（B13：支持 `←`/`→` 与 `i / N`，不提供删除/剥离）。
#[derive(Debug, Clone)]
pub struct LightboxReadOnlyQueue {
    pub entries: Arc<Vec<LightboxQueueEntry>>,
    pub index: usize,
}

#[derive(Debug, Clone)]
pub struct LightboxImageTarget {
    pub title: SharedString,
    pub dimensions: Option<(u32, u32)>,
    pub image: Arc<Image>,
    pub prior_focus: Option<FocusHandle>,
    pub env_context: Option<Value>,
    /// Present only for unsent draft/floating images so the lightbox drawer can downgrade or delete.
    pub draft_image_handle: Option<SharedImageHandle>,
    /// Present for multi-image historical/outgoing bubbles so the lightbox supports read-only `←`/`→`.
    pub readonly_queue: Option<LightboxReadOnlyQueue>,
}

/// Optional queue navigation & delete hooks for isolated queues (Floating Queue vs Composer Media Queue).
pub struct LightboxQueueNav {
    pub index: usize,
    pub total: usize,
    pub show_blank_env_panel: bool,
    pub on_prev: Option<LightboxActionCb>,
    pub on_next: Option<LightboxActionCb>,
    pub on_delete: Option<LightboxActionCb>,
}

/// Non-image stage state shown when a queued disk-backed capture is loading or failed to read,
/// keeping the lightbox modal frame, focus trap, queue navigation, and delete/close actions intact.
#[derive(Clone)]
pub enum LightboxStagePlaceholder {
    Loading,
    Failed {
        message: SharedString,
        on_retry: Option<LightboxActionCb>,
    },
}

/// Lightweight target metadata for a lightbox item whose image bytes are loading or unreadable.
pub struct LightboxPlaceholderTarget {
    pub title: SharedString,
    pub item_id: SharedString,
    pub env_context: Option<Value>,
    pub stage: LightboxStagePlaceholder,
}

#[derive(Debug, Clone)]
struct LightboxUiState {
    zoom_scale: f32,
    pan_x: f32,
    pan_y: f32,
    space_held: bool,
    dragging: bool,
    drag_start_pointer: Option<Point<Pixels>>,
    drag_start_pan: (f32, f32),
    env_panel_open: bool,
    last_item_key: SharedString,
    last_index: usize,
    last_total: usize,
    last_show_env_toggle: bool,
    last_can_delete: bool,
    last_can_strip_env: bool,
    last_can_prev: bool,
    last_can_next: bool,
    last_drawer_p: f32,
    open_generation: u64,
    was_exiting: bool,
    last_image: Option<Arc<Image>>,
    outgoing_image: Option<Arc<Image>>,
    slide_dir: i8,
    slide_started_at: Option<Instant>,
    stage_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    copied_image_until: Option<Instant>,
    copy_image_failed_until: Option<Instant>,
    copied_env_until: Option<Instant>,
}

const LIGHTBOX_MIN_ZOOM: f32 = 0.25;
const LIGHTBOX_MAX_ZOOM: f32 = 5.0;
const LIGHTBOX_WHEEL_LINE_PX: f32 = 28.0;
const LIGHTBOX_PAN_LIMIT: f32 = 3200.0;
const LIGHTBOX_SLIDE_DURATION: Duration = Duration::from_millis(180);
const LIGHTBOX_SLIDE_DISTANCE: f32 = 28.0;

fn lightbox_ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

pub(crate) fn format_image_byte_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let kb = bytes as f64 / 1024.0;
        if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{} KB", kb.round() as u64)
        }
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn gpui_image_from_bytes(mime_type: &str, bytes: Vec<u8>) -> Arc<Image> {
    let format = ImageFormat::from_mime_type(mime_type).unwrap_or(ImageFormat::Png);
    Arc::new(Image::from_bytes(format, bytes))
}

const MAX_CACHED_HANDLE_IMAGES: usize = 32;
const MAX_CACHED_HANDLE_BYTES: usize = 24 * 1024 * 1024;

#[derive(Default)]
struct BoundedHandleImageCache {
    entries: Vec<(u64, usize, Arc<Image>)>,
    total_bytes: usize,
}

impl BoundedHandleImageCache {
    fn get(&mut self, inst_id: u64) -> Option<Arc<Image>> {
        let pos = self.entries.iter().position(|(id, _, _)| *id == inst_id)?;
        let entry = self.entries.remove(pos);
        let cloned = Arc::clone(&entry.2);
        self.entries.push(entry);
        Some(cloned)
    }

    fn insert(&mut self, inst_id: u64, bytes_len: usize, image: Arc<Image>) {
        if let Some(pos) = self.entries.iter().position(|(id, _, _)| *id == inst_id) {
            let old = self.entries.remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(old.1);
        }
        if bytes_len > MAX_CACHED_HANDLE_BYTES {
            return;
        }
        while self.entries.len() >= MAX_CACHED_HANDLE_IMAGES
            || self.total_bytes.saturating_add(bytes_len) > MAX_CACHED_HANDLE_BYTES
        {
            if self.entries.is_empty() {
                break;
            }
            let evicted = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(evicted.1);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes_len);
        self.entries.push((inst_id, bytes_len, image));
    }

    fn remove(&mut self, inst_id: u64) -> Option<Arc<Image>> {
        if let Some(pos) = self.entries.iter().position(|(id, _, _)| *id == inst_id) {
            let removed = self.entries.remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(removed.1);
            return Some(removed.2);
        }
        None
    }
}

const MAX_HEADER_DIMS_ENTRIES: usize = 64;
const MAX_LIGHTBOX_MIP_ENTRIES: usize = 10;
const MAX_LIGHTBOX_MIP_BYTES: usize = 36 * 1024 * 1024;
const MAX_LIGHTBOX_DECODE_BYTES: usize = 160 * 1024 * 1024;
/// GPUI DirectX sprite atlas uses `MipLevels = 1` + bilinear filtering; downscaling >= 1.25x
/// triggers noticeable aliasing on crisp UI text, so generate a Lanczos3 display mip matching
/// physical display pixels while switching back to the full lossless original on zoom-in.
const LIGHTBOX_MIP_DOWNSCALE_THRESHOLD: f32 = 1.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LightboxMipKey {
    image_id: u64,
    dst_w: u32,
    dst_h: u32,
}

#[derive(Clone)]
enum LightboxMipSlot {
    Loading,
    Ready {
        image: Arc<RenderImage>,
        bytes: usize,
    },
    Failed,
}

#[derive(Default)]
struct BoundedLightboxMipCache {
    entries: Vec<(LightboxMipKey, LightboxMipSlot)>,
    total_bytes: usize,
    pending_drops: Vec<Arc<RenderImage>>,
    active: Option<LightboxMipKey>,
    wanted: Option<LightboxMipKey>,
}

impl BoundedLightboxMipCache {
    fn slot_bytes(slot: &LightboxMipSlot) -> usize {
        match slot {
            LightboxMipSlot::Ready { bytes, .. } => *bytes,
            LightboxMipSlot::Loading | LightboxMipSlot::Failed => 0,
        }
    }

    fn queue_slot_drop(&mut self, slot: LightboxMipSlot) {
        if let LightboxMipSlot::Ready { image, .. } = slot {
            self.pending_drops.push(image);
        }
    }

    fn drain_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.pending_drops)
    }

    fn lookup(&mut self, key: LightboxMipKey) -> Option<LightboxMipSlot> {
        let pos = self.entries.iter().position(|(k, _)| *k == key)?;
        let entry = self.entries.remove(pos);
        let cloned = entry.1.clone();
        self.entries.push(entry);
        Some(cloned)
    }

    /// Returns the closest already-ready mip for the same image (preferring the smallest mip
    /// `>= target`, otherwise the largest available mip) so zoom transitions stay sharp without flashing.
    fn lookup_best_ready(&self, image_id: u64, target_long: u32) -> Option<Arc<RenderImage>> {
        let mut best_ge: Option<(u32, Arc<RenderImage>)> = None;
        let mut best_lt: Option<(u32, Arc<RenderImage>)> = None;
        for (k, slot) in &self.entries {
            if k.image_id != image_id {
                continue;
            }
            let LightboxMipSlot::Ready { image, .. } = slot else {
                continue;
            };
            let long = k.dst_w.max(k.dst_h);
            if long >= target_long {
                if best_ge.as_ref().is_none_or(|(best_l, _)| long < *best_l) {
                    best_ge = Some((long, Arc::clone(image)));
                }
            } else if best_lt.as_ref().is_none_or(|(best_l, _)| long > *best_l) {
                best_lt = Some((long, Arc::clone(image)));
            }
        }
        best_ge.or(best_lt).map(|(_, img)| img)
    }

    fn start(&mut self, key: LightboxMipKey) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.active = Some(key);
        self.mark_loading(key);
        true
    }

    fn complete(
        &mut self,
        key: LightboxMipKey,
        view_alive: bool,
        result: Option<(Arc<RenderImage>, usize)>,
    ) {
        if self.active != Some(key) {
            return;
        }
        self.active = None;
        let is_loading = self
            .entries
            .iter()
            .any(|(k, slot)| *k == key && matches!(slot, LightboxMipSlot::Loading));
        if view_alive && self.wanted == Some(key) && is_loading {
            self.finish(key, result);
        } else {
            self.remove_key(key);
        }
    }

    fn mark_loading(&mut self, key: LightboxMipKey) {
        self.remove_key(key);
        if self.entries.len() >= MAX_LIGHTBOX_MIP_ENTRIES && !self.entries.is_empty() {
            let evicted = self.entries.remove(0);
            self.total_bytes = self
                .total_bytes
                .saturating_sub(Self::slot_bytes(&evicted.1));
            self.queue_slot_drop(evicted.1);
        }
        self.entries.push((key, LightboxMipSlot::Loading));
    }

    fn finish(&mut self, key: LightboxMipKey, result: Option<(Arc<RenderImage>, usize)>) {
        self.remove_key(key);
        let slot = match result {
            Some((image, bytes)) if bytes <= MAX_LIGHTBOX_MIP_BYTES => {
                while self.entries.len() >= MAX_LIGHTBOX_MIP_ENTRIES
                    || self.total_bytes.saturating_add(bytes) > MAX_LIGHTBOX_MIP_BYTES
                {
                    if self.entries.is_empty() {
                        break;
                    }
                    let evicted = self.entries.remove(0);
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(Self::slot_bytes(&evicted.1));
                    self.queue_slot_drop(evicted.1);
                }
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                LightboxMipSlot::Ready { image, bytes }
            }
            Some(_) | None => {
                if self.entries.len() >= MAX_LIGHTBOX_MIP_ENTRIES && !self.entries.is_empty() {
                    let evicted = self.entries.remove(0);
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(Self::slot_bytes(&evicted.1));
                    self.queue_slot_drop(evicted.1);
                }
                LightboxMipSlot::Failed
            }
        };
        self.entries.push((key, slot));
    }

    fn remove_key(&mut self, key: LightboxMipKey) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == key) {
            let removed = self.entries.remove(pos);
            self.total_bytes = self
                .total_bytes
                .saturating_sub(Self::slot_bytes(&removed.1));
            self.queue_slot_drop(removed.1);
        }
    }

    fn evict_image(&mut self, image_id: u64) {
        let mut idx = 0;
        while idx < self.entries.len() {
            if self.entries[idx].0.image_id == image_id {
                let removed = self.entries.remove(idx);
                self.total_bytes = self
                    .total_bytes
                    .saturating_sub(Self::slot_bytes(&removed.1));
                self.queue_slot_drop(removed.1);
            } else {
                idx += 1;
            }
        }
    }
}

type HeaderDimsEntry = (u64, Option<(u32, u32)>);

#[derive(Clone, Copy)]
struct LightboxMipViewport {
    src_dims: Option<(u32, u32)>,
    draw_logical_w: f32,
    draw_logical_h: f32,
    scale_factor: f32,
    zoom_scale: f32,
}

thread_local! {
    static HANDLE_IMAGE_CACHE: std::cell::RefCell<BoundedHandleImageCache> =
        std::cell::RefCell::new(BoundedHandleImageCache::default());
    static IMAGE_HEADER_DIMS_CACHE: std::cell::RefCell<Vec<HeaderDimsEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Default)]
struct LightboxMipWindows(HashMap<gpui::AnyWindowHandle, BoundedLightboxMipCache>);

impl gpui::Global for LightboxMipWindows {}

fn mip_cache(handle: gpui::AnyWindowHandle, cx: &mut App) -> &mut BoundedLightboxMipCache {
    if !cx.has_global::<LightboxMipWindows>() {
        cx.set_global(LightboxMipWindows::default());
        cx.on_window_closed(|cx, id| {
            cx.global_mut::<LightboxMipWindows>()
                .0
                .retain(|handle, _| handle.window_id() != id);
        })
        .detach();
    }
    cx.global_mut::<LightboxMipWindows>()
        .0
        .entry(handle)
        .or_default()
}

fn resolve_image_dimensions(image: &Image, hinted: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let hinted = hinted.filter(|&(w, h)| w > 0 && h > 0);
    if image.format() == ImageFormat::Gif && hinted.is_some() {
        return hinted;
    }
    let id = image.id();
    IMAGE_HEADER_DIMS_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(pos) = cache.iter().position(|(k, _)| *k == id) {
            let entry = cache.remove(pos);
            let dims = entry.1;
            cache.push(entry);
            return dims.or(hinted);
        }
        let dims = lightbox_decoder(image.bytes()).and_then(|mut decoder| {
            let (w, h) = decoder.dimensions();
            let orientation = decoder.orientation().ok()?;
            let swapped = matches!(
                orientation,
                image::metadata::Orientation::Rotate90
                    | image::metadata::Orientation::Rotate270
                    | image::metadata::Orientation::Rotate90FlipH
                    | image::metadata::Orientation::Rotate270FlipH
            );
            (w > 0 && h > 0).then_some(if swapped { (h, w) } else { (w, h) })
        });
        if cache.len() >= MAX_HEADER_DIMS_ENTRIES {
            cache.remove(0);
        }
        cache.push((id, dims));
        dims.or(hinted)
    })
}

fn lightbox_decoder(bytes: &[u8]) -> Option<impl image::ImageDecoder + '_> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()
}

fn compute_lightbox_mip_target(
    src_dims: (u32, u32),
    draw_logical_w: f32,
    draw_logical_h: f32,
    scale_factor: f32,
    zoom_scale: f32,
) -> Option<(u32, u32)> {
    let (src_w, src_h) = src_dims;
    if src_w < 64 || src_h < 64 {
        return None;
    }
    let sf = scale_factor.clamp(1.0, 4.0);
    let draw_phys_w = (draw_logical_w * sf).round().max(1.0) as u32;
    let draw_phys_h = (draw_logical_h * sf).round().max(1.0) as u32;
    let downscale = (src_w as f32 / draw_phys_w as f32).max(src_h as f32 / draw_phys_h as f32);
    if downscale < LIGHTBOX_MIP_DOWNSCALE_THRESHOLD {
        return None;
    }
    let src_long = src_w.max(src_h);
    let draw_long = draw_phys_w.max(draw_phys_h).max(64);
    let bucket_step = if (zoom_scale - 1.0).abs() < 0.01 {
        64
    } else {
        256
    };
    let quantized_long = draw_long
        .div_ceil(bucket_step)
        .saturating_mul(bucket_step)
        .min(src_long);
    let (dst_w, dst_h) = cst_image::fit_within_max_edge(src_w, src_h, quantized_long);
    if dst_w >= src_w && dst_h >= src_h {
        return None;
    }
    (fits_image_budget(src_w, src_h, MAX_LIGHTBOX_DECODE_BYTES)
        && fits_image_budget(dst_w, dst_h, MAX_LIGHTBOX_MIP_BYTES))
    .then_some((dst_w, dst_h))
}

fn build_lanczos_render_image(
    bytes: &[u8],
    format: ImageFormat,
    dst_w: u32,
    dst_h: u32,
) -> Option<(Arc<RenderImage>, usize)> {
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Webp | ImageFormat::Bmp
    ) {
        return None;
    }
    if format == ImageFormat::Webp
        && image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes))
            .ok()
            .is_some_and(|dec| dec.has_animation())
    {
        return None;
    }
    let mut decoder = lightbox_decoder(bytes)?;
    let (w, h) = decoder.dimensions();
    if !fits_image_budget(w, h, MAX_LIGHTBOX_DECODE_BYTES)
        || !fits_image_budget(dst_w, dst_h, MAX_LIGHTBOX_MIP_BYTES)
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut source = image::DynamicImage::from_decoder(decoder).ok()?;
    source.apply_orientation(orientation);
    let rgba = source.into_rgba8();
    let (src_w, src_h) = rgba.dimensions();
    if dst_w >= src_w && dst_h >= src_h {
        return None;
    }
    let mut resized =
        cst_image::resize_rgba_lanczos3(rgba.as_raw(), src_w, src_h, dst_w, dst_h).ok()?;
    for px in resized.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let byte_len = resized.len();
    let bgra_img = image::RgbaImage::from_raw(dst_w, dst_h, resized)?;
    let render_img = Arc::new(RenderImage::new(vec![image::Frame::new(bgra_img)]));
    Some((render_img, byte_len))
}

fn fits_image_budget(width: u32, height: u32, budget: usize) -> bool {
    width > 0
        && height > 0
        && u64::from(width)
            .saturating_mul(u64::from(height))
            .saturating_mul(4)
            <= budget as u64
}

fn schedule_mip_drops(handle: gpui::AnyWindowHandle, cx: &mut App) {
    let drops = cx
        .global_mut::<LightboxMipWindows>()
        .0
        .get_mut(&handle)
        .map(|cache| cache.drain_pending_drops())
        .unwrap_or_default();
    if drops.is_empty() {
        return;
    }
    // Defer until the current render or input dispatch has returned its window to the app.
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| {
            for image in drops {
                let _ = window.drop_image(image);
            }
        });
    });
}

fn resolve_lightbox_display_source(
    image: &Arc<Image>,
    viewport: LightboxMipViewport,
    ui_state: Option<&Entity<LightboxUiState>>,
    window: &Window,
    cx: &mut App,
) -> ImageSource {
    let handle = window.window_handle();
    let fallback = || ImageSource::Image(Arc::clone(image));
    if !matches!(
        image.format(),
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Webp | ImageFormat::Bmp
    ) {
        if ui_state.is_some() {
            mip_cache(handle, cx).wanted = None;
        }
        return fallback();
    }
    let Some(dims) = viewport.src_dims else {
        if ui_state.is_some() {
            mip_cache(handle, cx).wanted = None;
        }
        return fallback();
    };
    let Some((dst_w, dst_h)) = compute_lightbox_mip_target(
        dims,
        viewport.draw_logical_w,
        viewport.draw_logical_h,
        viewport.scale_factor,
        viewport.zoom_scale,
    ) else {
        if ui_state.is_some() {
            mip_cache(handle, cx).wanted = None;
        }
        return fallback();
    };
    let key = LightboxMipKey {
        image_id: image.id(),
        dst_w,
        dst_h,
    };
    let cache = mip_cache(handle, cx);
    if ui_state.is_some() {
        cache.wanted = Some(key);
    }
    let existing = cache.lookup(key);
    match existing {
        Some(LightboxMipSlot::Ready { image: mip, .. }) => return ImageSource::Render(mip),
        Some(LightboxMipSlot::Failed) => return ImageSource::Image(Arc::clone(image)),
        Some(LightboxMipSlot::Loading) => {
            if let Some(best) = cache.lookup_best_ready(key.image_id, dst_w.max(dst_h)) {
                return ImageSource::Render(best);
            }
            return fallback();
        }
        None => {}
    }

    let fallback = cache
        .lookup_best_ready(key.image_id, dst_w.max(dst_h))
        .map(ImageSource::Render)
        .unwrap_or_else(|| ImageSource::Image(Arc::clone(image)));

    let Some(notify_state) = ui_state.map(Entity::downgrade) else {
        return fallback;
    };
    if !cache.start(key) {
        return fallback;
    }
    let source = Arc::clone(image);
    schedule_mip_drops(handle, cx);
    let bg = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let built = bg
            .spawn(async move {
                build_lanczos_render_image(source.bytes(), source.format(), dst_w, dst_h)
            })
            .await;
        cx.update(|cx| {
            let state = notify_state
                .upgrade()
                .filter(|state| !state.read(cx).was_exiting);
            let Some(cache) = cx.global_mut::<LightboxMipWindows>().0.get_mut(&handle) else {
                return;
            };
            cache.complete(key, state.is_some(), built);
            schedule_mip_drops(handle, cx);
            if let Some(state) = state {
                state.update(cx, |_, cx| cx.notify());
            } else {
                // A different lightbox may have opened in the same window while the worker ran.
                let _ = handle.update(cx, |_, window, _| window.refresh());
            }
        });
    })
    .detach();

    fallback
}

/// 按附件实例 ID 缓存 GPUI `Arc<Image>`，受 32 张与 24 MiB 统一字节预算约束（C01 / P2-08）。
pub fn gpui_image_from_handle(handle: &SharedImageHandle) -> Arc<Image> {
    let inst_id = handle.instance_id();
    HANDLE_IMAGE_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(img) = cache.get(inst_id) {
            return img;
        }
        let raw = handle.compressed_bytes();
        let bytes_len = raw.len();
        let img = gpui_image_from_bytes(handle.mime_type(), raw.to_vec());
        cache.insert(inst_id, bytes_len, Arc::clone(&img));
        img
    })
}

/// 附件或浮窗项被移除时主动释放对应 GPUI 预览缓存与灯箱 Lanczos 纹理副本（P2-08）。
pub fn evict_gpui_image_cache_handle(instance_id: u64, cx: &mut App) {
    let removed = HANDLE_IMAGE_CACHE.with(|cell| cell.borrow_mut().remove(instance_id));
    if let Some(img) = removed {
        let image_id = img.id();
        if cx.has_global::<LightboxMipWindows>() {
            let caches = &mut cx.global_mut::<LightboxMipWindows>().0;
            let handles: Vec<_> = caches
                .iter_mut()
                .map(|(handle, cache)| {
                    cache.evict_image(image_id);
                    *handle
                })
                .collect();
            for handle in handles {
                schedule_mip_drops(handle, cx);
            }
        }
        IMAGE_HEADER_DIMS_CACHE.with(|c| c.borrow_mut().retain(|(k, _)| *k != image_id));
    }
}

/// 在后台线程把大图压缩成 `<= 320px` 有界缩略图供悬浮窗展示，避免浮窗持有整张 4K 副本（P2-08）。
pub fn build_bounded_dock_thumbnail_bytes(
    mime_type: &str,
    raw_bytes: &[u8],
) -> Option<(String, Vec<u8>)> {
    if raw_bytes.is_empty() {
        return None;
    }
    if raw_bytes.len() <= 96 * 1024 {
        return Some((mime_type.to_owned(), raw_bytes.to_vec()));
    }
    let decoded = image::load_from_memory(raw_bytes).ok()?;
    let thumb = if decoded.width() > 320 || decoded.height() > 320 {
        decoded.thumbnail(320, 320)
    } else {
        decoded
    };
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    thumb.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
    Some(("image/png".to_owned(), out))
}

/// Compact bottom-left corner "环境" badge (`cst-pilot-desktop.pen` `s7lysV` / `tuufL` / `cl0IV`):
/// `h: 18px`, `px: 5px`, `gap: 3px`, `$bg-modal` fill + `1px $border-subtle` + `10px Layers` `$accent-ink` + `10px/500` `$accent-ink` label.
pub fn render_env_corner_badge(palette: &DesktopPalette) -> impl IntoElement {
    render_env_corner_badge_scaled(palette, 1.0)
}

pub fn render_env_corner_badge_scaled(
    palette: &DesktopPalette,
    badge_scale: f32,
) -> impl IntoElement {
    let s = badge_scale.clamp(0.75, 1.45);
    let offset = (4.0 * s).round();
    let h = (18.0 * s).round();
    let pad_x = (5.0 * s).round();
    let gap = (3.0 * s).round();
    let icon_sz = (10.0 * s).clamp(8.5, 13.0).round();
    let font_sz = (10.0 * s).clamp(8.5, 13.0).round();
    let line_h = (12.0 * s).clamp(10.0, 16.0).round();
    div()
        .absolute()
        .left(px(offset))
        .bottom(px(offset))
        .h(px(h))
        .px(px(pad_x))
        .rounded(radius::CONTROL)
        .bg(palette.bg_modal)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .gap(px(gap))
        .child(
            Icon::new(IconName::Layers)
                .size(px(icon_sz))
                .text_color(palette.accent_ink),
        )
        .child(
            div()
                .pb(px(1.0))
                .text_size(px(font_sz))
                .line_height(px(line_h))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_ink)
                .child("环境"),
        )
}

fn format_env_copy_text(ctx_val: &Value) -> String {
    if let Some(summary) = ctx_val
        .get("summaryText")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return summary.to_owned();
    }
    let mut lines = Vec::new();
    if let Some(fw) = ctx_val.get("foregroundWindow") {
        let title = fw.get("title").and_then(Value::as_str).unwrap_or("");
        let proc = fw.get("processName").and_then(Value::as_str).unwrap_or("");
        let pid = fw.get("pid").and_then(Value::as_u64).unwrap_or(0);
        let exe = fw
            .get("executablePath")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !title.is_empty() || !proc.is_empty() {
            lines.push(format!("前台窗口：{title} | 进程：{proc} (PID {pid})"));
        }
        if !exe.is_empty() {
            lines.push(format!("路径：{exe}"));
        }
    }
    if let Some(arr) = ctx_val.get("uiTextSummary").and_then(Value::as_array) {
        let ui: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
        if !ui.is_empty() {
            lines.push("界面文本摘要：".to_owned());
            for item in ui {
                lines.push(format!("- {item}"));
            }
        }
    }
    lines.join("\n")
}

fn copy_image_bytes_to_clipboard(
    bytes: Vec<u8>,
) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawn_res = std::thread::Builder::new()
        .name("cst-lightbox-copy".into())
        .spawn(move || {
            let result = cst_image::decode_to_rgba(&bytes)
                .map_err(|err| err.to_string())
                .and_then(|(rgba, w, h)| {
                    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
                    let png_opt = is_png.then_some(bytes.as_slice());
                    cst_capture::clipboard::write_image_to_clipboard(png_opt, &rgba, w, h)
                        .map_err(|err| err.to_string())
                });
            let _ = tx.send(result);
        });
    if let Err(err) = spawn_res {
        let (err_tx, err_rx) = tokio::sync::oneshot::channel();
        let _ = err_tx.send(Err(err.to_string()));
        return err_rx;
    }
    rx
}

fn render_kv_row(
    label: &'static str,
    value: String,
    mono: bool,
    palette: &DesktopPalette,
) -> impl IntoElement {
    let mut val_el = apply_scale(div(), scale::CAPTION)
        .flex_1()
        .min_w_0()
        .text_color(palette.text_primary)
        .child(SharedString::from(value));
    if mono {
        val_el = val_el.font_family(crate::theme::typography::MONO_FONT_FAMILY);
    }
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(10.0))
        .child(
            apply_scale(div(), scale::CAPTION)
                .w(px(36.0))
                .flex_shrink_0()
                .text_color(palette.text_muted)
                .child(cjk_inline_label(label)),
        )
        .child(val_el)
}

#[allow(clippy::too_many_arguments)]
fn render_env_context_card(
    ctx_opt: Option<&Value>,
    inert_can_strip_env: bool,
    copied_env: bool,
    shadow_scale: f32,
    inert: bool,
    palette: &DesktopPalette,
    on_copy_env: Option<LightboxActionCb>,
    on_strip_env: Option<LightboxActionCb>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    // 卡片内部始终锁定 340px，由外层壳裁切宽度，展开/收起时不发生重排抖动（C05）
    let mut drawer = div()
        .id("image-lightbox-env-drawer")
        .test_support()
        .w(px(340.0))
        .h_full()
        .flex_shrink_0()
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_modal)
        .shadow(motion::scale_shadows(
            palette.craft_lift_shadows(),
            shadow_scale,
        ))
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .overflow_hidden();
    if !inert {
        drawer = drawer.on_click(|_, _, cx| cx.stop_propagation());
    }

    // Header (`ZK1jD`: left `[Layers] 附带环境信息`, right `[Copy 26×26]` + `[移出文本]`)
    let mut right_actions = div()
        .flex()
        .items_center()
        .gap(space::INLINE)
        .flex_shrink_0();
    if ctx_opt.is_some() {
        if inert {
            right_actions = right_actions.child(
                div()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(radius::CONTROL)
                    .bg(palette.bg_surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if copied_env {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .size(px(13.0))
                        .text_color(if copied_env {
                            palette.status_success
                        } else {
                            palette.text_secondary
                        }),
                    ),
            );
            if inert_can_strip_env {
                right_actions = right_actions.child(
                    apply_scale(div(), scale::CAPTION)
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.bg_surface)
                        .text_color(palette.status_danger)
                        .flex()
                        .items_center()
                        .child(cjk_inline_label("移出文本")),
                );
            }
        } else {
            if let Some(copy_cb) = on_copy_env {
                let copy_icon = motion::animated_icon_swap(
                    "lightbox-env-copy-swap",
                    copied_env,
                    IconName::Copy,
                    IconName::Check,
                    px(13.0),
                    palette.text_secondary,
                    palette.status_success,
                    window,
                    cx,
                );
                right_actions = right_actions.child(
                    div()
                        .id("lightbox-copy-env-btn")
                        .test_support()
                        .a11y_button("lightbox-copy-env-btn", "复制附带环境文本")
                        .tab_index(0)
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(radius::CONTROL)
                        .bg(palette.bg_surface)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(palette.bg_item_hover))
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            copy_cb(w, cx);
                        })
                        .child(copy_icon),
                );
            }
            if let Some(strip_cb) = on_strip_env {
                right_actions = right_actions.child(
                    apply_scale(div(), scale::CAPTION)
                        .id("lightbox-strip-env-btn")
                        .test_support()
                        .a11y_button("lightbox-strip-env-btn", "移出附带环境文本")
                        .tab_index(0)
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.bg_surface)
                        .text_color(palette.status_danger)
                        .flex()
                        .items_center()
                        .hover(|s| s.bg(palette.status_danger_subtle))
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            strip_cb(w, cx);
                        })
                        .child(cjk_inline_label("移出文本")),
                );
            }
        }
    }

    let header = div()
        .w_full()
        .pb(px(10.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::INLINE)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(
                    Icon::new(IconName::Layers)
                        .size(px(15.0))
                        .text_color(palette.accent_ink),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("附带环境信息")),
                ),
        )
        .child(right_actions);

    drawer = drawer.child(header);

    // Scrollable body (`P1-29`: full text, structured 3 sections matching `BMALi` / `dEfYg`)
    let (body_scroll, body_smooth) = crate::theme::smooth_scroll::keyed_smooth_scroll_pair(
        "image-lightbox-env-scroll",
        window,
        cx,
    );
    let mut body = div()
        .id("image-lightbox-env-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&body_scroll)
        .flex()
        .flex_col()
        .gap(px(14.0));

    let Some(ctx_val) = ctx_opt else {
        body = body.child(
            apply_scale(div(), scale::CAPTION)
                .py(px(24.0))
                .text_color(palette.text_muted)
                .child(cjk_inline_label("该图片未附带环境信息")),
        );
        return drawer.child(body);
    };

    let fw = ctx_val.get("foregroundWindow");
    let win_title = fw
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("（无标题）");
    let proc_name = fw
        .and_then(|v| v.get("processName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let pid = fw
        .and_then(|v| v.get("pid"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let win_w = fw
        .and_then(|v| v.get("width"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let win_h = fw
        .and_then(|v| v.get("height"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let win_dpi = fw
        .and_then(|v| v.get("dpi"))
        .and_then(Value::as_u64)
        .unwrap_or(96);
    let exe_path = fw
        .and_then(|v| v.get("executablePath"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let ui_lines: Vec<String> = ctx_val
        .get("uiTextSummary")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let sys = ctx_val.get("systemState");
    let cpu_pct = sys
        .and_then(|v| v.get("cpuUsedPercent"))
        .and_then(Value::as_u64);
    let mem_used = sys
        .and_then(|v| v.get("memoryUsedMb"))
        .and_then(Value::as_u64);
    let mem_total = sys
        .and_then(|v| v.get("memoryTotalMb"))
        .and_then(Value::as_u64);
    let net_summary = sys
        .and_then(|v| v.get("networkSummary"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let monitors: Vec<String> = sys
        .and_then(|v| v.get("monitors"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    // Section 1: 前台窗口 (4-row KV table)
    let scale_pct = ((win_dpi as f64 / 96.0) * 100.0).round() as u32;
    let mut sec1 = div()
        .pb(px(10.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            apply_scale(div(), scale::CAPTION)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_secondary)
                .child(cjk_inline_label("前台窗口")),
        )
        .child(render_kv_row("标题", win_title.to_owned(), false, palette));
    if !proc_name.is_empty() {
        sec1 = sec1.child(render_kv_row(
            "进程",
            format!("{proc_name} (PID {pid})"),
            true,
            palette,
        ));
    }
    if !exe_path.is_empty() {
        sec1 = sec1.child(render_kv_row("路径", exe_path.to_owned(), true, palette));
    }
    if win_w > 0 && win_h > 0 {
        sec1 = sec1.child(render_kv_row(
            "尺寸",
            format!("{win_w} × {win_h} · {scale_pct}% DPI"),
            true,
            palette,
        ));
    }
    body = body.child(sec1);

    // Section 2: 无障碍文本摘要 (borderless `$bg-surface` box matching `xMH1G`)
    let mut ui_box = div()
        .w_full()
        .px(px(10.0))
        .py(space::INLINE)
        .rounded(radius::CONTROL)
        .bg(palette.bg_surface)
        .flex()
        .flex_col()
        .gap(px(4.0));
    if ui_lines.is_empty() {
        ui_box = ui_box.child(
            apply_scale(div(), scale::CAPTION)
                .text_color(palette.text_muted)
                .child(cjk_inline_label("无可提取文本")),
        );
    } else {
        for line in ui_lines {
            ui_box = ui_box.child(
                apply_scale(div(), scale::CAPTION)
                    .w_full()
                    .text_color(palette.text_primary)
                    .child(SharedString::from(line)),
            );
        }
    }
    let sec2 = div()
        .pb(px(10.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            apply_scale(div(), scale::CAPTION)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_secondary)
                .child(cjk_inline_label("无障碍文本摘要")),
        )
        .child(ui_box);
    body = body.child(sec2);

    // Section 3: 系统瞬时状态 (3 structured KV rows matching `BMALi` / `dEfYg`: 负载 / 网络 / 屏幕)
    let mut sec3 = div().flex().flex_col().gap(px(6.0)).child(
        apply_scale(div(), scale::CAPTION)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text_secondary)
            .child(cjk_inline_label("系统瞬时状态")),
    );
    let mut load_parts = Vec::new();
    if let Some(cpu) = cpu_pct {
        load_parts.push(format!("CPU {cpu}%"));
    }
    if let (Some(u), Some(t)) = (mem_used, mem_total) {
        load_parts.push(format!(
            "内存 {:.1} / {:.1} GB",
            u as f64 / 1024.0,
            t as f64 / 1024.0
        ));
    }
    if !load_parts.is_empty() {
        sec3 = sec3.child(render_kv_row("负载", load_parts.join(" · "), true, palette));
    }
    if !net_summary.is_empty() {
        sec3 = sec3.child(render_kv_row("网络", net_summary.to_owned(), true, palette));
    }
    if !monitors.is_empty() {
        sec3 = sec3.child(render_kv_row("屏幕", monitors.join(" / "), true, palette));
    }
    body = body.child(sec3);

    drawer.child(crate::theme::smooth_scroll::smooth_wheel_scroll(
        &body_scroll,
        &body_smooth,
        cx.reduce_motion(),
        body,
    ))
}

/// Renders the unified dual-queue image lightbox (`cst-pilot-desktop.pen` `Ym16b` / `W2qoUw` / `rbsQe`):
/// - Centered `i / N` queue pill seated `10px` above the cards (dismiss via `Esc` or outside scrim click)
/// - Two separated rounded cards (`gap: 16px`): left image card with unified bottom toolbar (`文件大小` / `适应窗口` /
///   `复制图片` / `删除` | `环境信息` toggle) + right collapsible structured env card
/// - Pointer-anchored `Ctrl+Wheel` zoom (strictly inside image canvas), PS/Figma `Space` grab cursor,
///   directional `←`/`→` slide crossfade (`180ms ease_out`), and interruptible drawer slide (`240ms`/`150ms`)
#[allow(clippy::too_many_arguments)]
pub fn render_image_lightbox_modal_with_nav<T: Fn(&mut Window, &mut App) + 'static>(
    scrim_progress: f32,
    target: &LightboxImageTarget,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    viewport_size: Size<Pixels>,
    trap_focus: &FocusHandle,
    close_focus: &FocusHandle,
    on_close: T,
    on_strip_env: Option<LightboxActionCb>,
    queue_nav: Option<LightboxQueueNav>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<T> {
    let img_ptr_id = Arc::as_ptr(&target.image) as usize;
    let identity = format!("img:{img_ptr_id:x}");
    render_image_lightbox_modal_core(
        scrim_progress,
        &target.title,
        target.dimensions,
        &identity,
        Some(&target.image),
        None,
        target.env_context.as_ref(),
        palette,
        transparency_enabled,
        scale_factor,
        viewport_size,
        trap_focus,
        close_focus,
        on_close,
        on_strip_env,
        queue_nav,
        window,
        cx,
    )
}

/// Renders the full lightbox modal frame (focus trap, queue nav, delete, env drawer, Esc/scrim close)
/// with a loading or retryable error stage when an async disk-backed image is unavailable.
#[allow(clippy::too_many_arguments)]
pub fn render_image_lightbox_placeholder_modal_with_nav<T: Fn(&mut Window, &mut App) + 'static>(
    scrim_progress: f32,
    target: &LightboxPlaceholderTarget,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    viewport_size: Size<Pixels>,
    trap_focus: &FocusHandle,
    close_focus: &FocusHandle,
    on_close: T,
    on_strip_env: Option<LightboxActionCb>,
    queue_nav: Option<LightboxQueueNav>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<T> {
    let state_tag = match &target.stage {
        LightboxStagePlaceholder::Loading => "loading",
        LightboxStagePlaceholder::Failed { .. } => "failed",
    };
    let identity = format!("placeholder:{}:{state_tag}", target.item_id);
    render_image_lightbox_modal_core(
        scrim_progress,
        &target.title,
        None,
        &identity,
        None,
        Some(&target.stage),
        target.env_context.as_ref(),
        palette,
        transparency_enabled,
        scale_factor,
        viewport_size,
        trap_focus,
        close_focus,
        on_close,
        on_strip_env,
        queue_nav,
        window,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_image_lightbox_modal_core<T: Fn(&mut Window, &mut App) + 'static>(
    scrim_progress: f32,
    title: &SharedString,
    dimensions: Option<(u32, u32)>,
    identity: &str,
    image: Option<&Arc<Image>>,
    placeholder: Option<&LightboxStagePlaceholder>,
    env_context: Option<&Value>,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    viewport_size: Size<Pixels>,
    trap_focus: &FocusHandle,
    close_focus: &FocusHandle,
    on_close: T,
    on_strip_env: Option<LightboxActionCb>,
    queue_nav: Option<LightboxQueueNav>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<T> {
    let has_env = env_context.is_some();
    let total = queue_nav.as_ref().map_or(1, |q| q.total.max(1));
    let cur_index = queue_nav.as_ref().map_or(0, |q| q.index);
    let show_env_toggle = has_env || queue_nav.as_ref().is_some_and(|q| q.show_blank_env_panel);

    let item_key = SharedString::from(format!("{title}#{cur_index}/{total}@{identity}"));
    let can_delete_nav = queue_nav.as_ref().is_some_and(|q| q.on_delete.is_some());
    let can_strip_env = on_strip_env.is_some();
    let can_prev_nav = queue_nav.as_ref().is_some_and(|q| q.on_prev.is_some());
    let can_next_nav = queue_nav.as_ref().is_some_and(|q| q.on_next.is_some());
    let ui_state = window.use_keyed_state("image-lightbox-ui-state", cx, |_, _| LightboxUiState {
        zoom_scale: 1.0,
        pan_x: 0.0,
        pan_y: 0.0,
        space_held: false,
        dragging: false,
        drag_start_pointer: None,
        drag_start_pan: (0.0, 0.0),
        env_panel_open: has_env,
        last_item_key: item_key.clone(),
        last_index: cur_index,
        last_total: total,
        last_show_env_toggle: show_env_toggle,
        last_can_delete: can_delete_nav,
        last_can_strip_env: can_strip_env,
        last_can_prev: can_prev_nav,
        last_can_next: can_next_nav,
        last_drawer_p: if show_env_toggle && has_env { 1.0 } else { 0.0 },
        open_generation: 0,
        was_exiting: false,
        last_image: image.cloned(),
        outgoing_image: None,
        slide_dir: 0,
        slide_started_at: None,
        stage_bounds: Rc::new(Cell::new(None)),
        copied_image_until: None,
        copy_image_failed_until: None,
        copied_env_until: None,
    });
    let now = Instant::now();
    let mut state_snap = ui_state.read(cx).clone();
    if state_snap.was_exiting {
        ui_state.update(cx, |s, _| {
            s.zoom_scale = 1.0;
            s.pan_x = 0.0;
            s.pan_y = 0.0;
            s.space_held = false;
            s.dragging = false;
            s.drag_start_pointer = None;
            s.drag_start_pan = (0.0, 0.0);
            s.env_panel_open = has_env;
            s.last_item_key = item_key.clone();
            s.last_index = cur_index;
            s.last_total = total;
            s.last_show_env_toggle = show_env_toggle;
            s.last_can_delete = can_delete_nav;
            s.last_can_prev = can_prev_nav;
            s.last_can_next = can_next_nav;
            s.open_generation = s.open_generation.saturating_add(1);
            s.was_exiting = false;
            s.outgoing_image = None;
            s.last_image = image.cloned();
            s.slide_dir = 0;
            s.slide_started_at = None;
            s.copied_image_until = None;
            s.copy_image_failed_until = None;
            s.copied_env_until = None;
        });
        state_snap = ui_state.read(cx).clone();
    } else if state_snap.last_item_key != item_key {
        let should_open = has_env || state_snap.env_panel_open && show_env_toggle;
        let same_img = match (state_snap.last_image.as_ref(), image) {
            (Some(prev), Some(curr)) => Arc::ptr_eq(prev, curr),
            (None, None) => cur_index == state_snap.last_index,
            _ => false,
        };
        let dir: i8 = if same_img || image.is_none() {
            0
        } else if cur_index < state_snap.last_index {
            -1
        } else {
            1
        };
        let prev_img = if same_img || image.is_none() {
            None
        } else {
            state_snap.last_image.clone()
        };
        ui_state.update(cx, |s, _| {
            s.zoom_scale = 1.0;
            s.pan_x = 0.0;
            s.pan_y = 0.0;
            s.space_held = false;
            s.dragging = false;
            s.drag_start_pointer = None;
            s.drag_start_pan = (0.0, 0.0);
            s.env_panel_open = should_open;
            s.last_item_key = item_key.clone();
            s.last_index = cur_index;
            s.last_total = total;
            s.last_show_env_toggle = show_env_toggle;
            s.last_can_delete = can_delete_nav;
            s.last_can_prev = can_prev_nav;
            s.last_can_next = can_next_nav;
            s.outgoing_image = prev_img;
            s.last_image = image.cloned();
            if dir != 0 {
                s.slide_dir = dir;
                s.slide_started_at = Some(now);
            } else {
                s.slide_dir = 0;
                s.slide_started_at = None;
            }
            s.copied_image_until = None;
            s.copy_image_failed_until = None;
            s.copied_env_until = None;
        });
        state_snap = ui_state.read(cx).clone();
    } else if !window.is_window_active() && (state_snap.space_held || state_snap.dragging) {
        ui_state.update(cx, |s, _| {
            s.space_held = false;
            s.dragging = false;
            s.drag_start_pointer = None;
        });
        state_snap = ui_state.read(cx).clone();
    }

    let reduce_motion = cx.reduce_motion();
    let slide_progress = if let Some(started) = state_snap.slide_started_at {
        if reduce_motion {
            let elapsed = now.saturating_duration_since(started).as_secs_f32();
            let raw = (elapsed / 0.12).clamp(0.0, 1.0);
            if raw < 1.0 {
                window.request_animation_frame();
            }
            raw
        } else {
            let elapsed = now.saturating_duration_since(started).as_secs_f32();
            let dur = LIGHTBOX_SLIDE_DURATION.as_secs_f32();
            let raw = (elapsed / dur).clamp(0.0, 1.0);
            if raw < 1.0 {
                window.request_animation_frame();
            }
            lightbox_ease_out(raw)
        }
    } else {
        1.0
    };
    if slide_progress >= 1.0 && state_snap.outgoing_image.is_some() {
        ui_state.update(cx, |s, _| {
            s.outgoing_image = None;
            s.slide_started_at = None;
            s.slide_dir = 0;
        });
        state_snap.outgoing_image = None;
        state_snap.slide_started_at = None;
        state_snap.slide_dir = 0;
    }

    let copied_image = state_snap.copied_image_until.is_some_and(|t| now < t);
    let copy_image_failed = state_snap.copy_image_failed_until.is_some_and(|t| now < t);
    let copied_env = state_snap.copied_env_until.is_some_and(|t| now < t);
    let drawer_open = show_env_toggle && state_snap.env_panel_open;

    let drawer_p = transition(
        SharedString::from(format!(
            "lightbox-env-drawer-presence-{}",
            state_snap.open_generation
        )),
        if drawer_open { 1.0_f32 } else { 0.0_f32 },
        Transition::new(if drawer_open {
            motion::NORMAL
        } else {
            motion::SURFACE_CLOSE
        })
        .ease(motion::ease_out()),
        window,
        cx,
    )
    .clamp(0.0, 1.0);
    if state_snap.last_total != total
        || state_snap.last_show_env_toggle != show_env_toggle
        || state_snap.last_can_delete != can_delete_nav
        || state_snap.last_can_strip_env != can_strip_env
        || state_snap.last_can_prev != can_prev_nav
        || state_snap.last_can_next != can_next_nav
        || (state_snap.last_drawer_p - drawer_p).abs() > 1e-3
    {
        ui_state.update(cx, |s, _| {
            s.last_index = cur_index;
            s.last_total = total;
            s.last_show_env_toggle = show_env_toggle;
            s.last_can_delete = can_delete_nav;
            s.last_can_prev = can_prev_nav;
            s.last_can_next = can_next_nav;
            s.last_can_strip_env = can_strip_env;
            s.last_drawer_p = drawer_p;
        });
    }
    let drawer_w = motion::snap_device_px(340.0 * drawer_p, scale_factor);
    let shadow_scale = scrim_progress.clamp(0.0, 1.0).powi(2);

    let meta_label = match dimensions {
        Some((w, h)) => format!("{title} · {w}×{h}"),
        None => title.to_string(),
    };

    let close_cb: LightboxActionCb = Rc::new(on_close);
    let close_scrim = Rc::clone(&close_cb);
    let close_key = Rc::clone(&close_cb);
    let close_btn_click = Rc::clone(&close_cb);
    let close_btn_key = Rc::clone(&close_cb);

    let ui_scrim_click = ui_state.clone();
    let ui_scrim_move = ui_state.clone();
    let ui_scrim_up = ui_state.clone();
    let ui_scrim_up_out = ui_state.clone();
    let mut scrim = render_frosted_scrim(
        "image-lightbox-scrim",
        FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
        palette.bg_scrim,
        transparency_enabled,
        scale_factor,
    )
    .id("image-lightbox-scrim")
    .absolute()
    .top_0()
    .left_0()
    .right_0()
    .bottom_0()
    .flex()
    .items_center()
    .justify_center()
    .on_scroll(|_, _, cx| {
        cx.stop_propagation();
    })
    .on_click(move |_, w, cx| {
        cx.stop_propagation();
        if ui_scrim_click.read(cx).dragging {
            return;
        }
        close_scrim(w, cx);
    })
    .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
        if !ui_scrim_move.read(cx).dragging {
            return;
        }
        ui_scrim_move.update(cx, |s, cx| {
            if !ev.dragging() {
                s.dragging = false;
                s.drag_start_pointer = None;
                cx.notify();
                return;
            }
            if let Some(start) = s.drag_start_pointer {
                let dx = f32::from(ev.position.x - start.x);
                let dy = f32::from(ev.position.y - start.y);
                let next_x = (s.drag_start_pan.0 + dx).clamp(-3200.0, 3200.0);
                let next_y = (s.drag_start_pan.1 + dy).clamp(-3200.0, 3200.0);
                if (next_x - s.pan_x).abs() > f32::EPSILON
                    || (next_y - s.pan_y).abs() > f32::EPSILON
                {
                    s.pan_x = next_x;
                    s.pan_y = next_y;
                    cx.notify();
                }
            }
        });
    })
    .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
        if ui_scrim_up.read(cx).dragging {
            ui_scrim_up.update(cx, |s, cx| {
                s.dragging = false;
                s.drag_start_pointer = None;
                cx.notify();
            });
        }
    })
    .on_mouse_up_out(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
        if ui_scrim_up_out.read(cx).dragging {
            ui_scrim_up_out.update(cx, |s, cx| {
                s.dragging = false;
                s.drag_start_pointer = None;
                cx.notify();
            });
        }
    });

    let on_prev = queue_nav.as_ref().and_then(|q| q.on_prev.clone());
    let on_next = queue_nav.as_ref().and_then(|q| q.on_next.clone());
    let on_delete = queue_nav.as_ref().and_then(|q| q.on_delete.clone());
    let on_prev_key = on_prev.clone();
    let on_next_key = on_next.clone();

    let trigger_copy_image: Option<LightboxActionCb> = image.map(|img_arc| {
        let ui_copy_img = ui_state.clone();
        let img_arc_for_copy = Arc::clone(img_arc);
        let expected_copy_key = item_key.clone();
        // 仅在点击复制/Ctrl+C 时提取字节，并等待剪贴板写入真实成功后再点亮对勾（B11 / C01）
        Rc::new(move |_window: &mut Window, cx: &mut App| {
            let bytes = img_arc_for_copy.bytes().to_vec();
            let rx = copy_image_bytes_to_clipboard(bytes);
            let ui_res = ui_copy_img.clone();
            let expected_key = expected_copy_key.clone();
            cx.spawn(async move |cx| {
                let ok = matches!(rx.await, Ok(Ok(())));
                let until = Instant::now() + motion::ICON_SWAP_RESTORE;
                let should_clear = ui_res.update(cx, |s, cx| {
                    if s.last_item_key != expected_key {
                        return false;
                    }
                    if ok {
                        s.copied_image_until = Some(until);
                        s.copy_image_failed_until = None;
                    } else {
                        s.copied_image_until = None;
                        s.copy_image_failed_until = Some(until);
                    }
                    cx.notify();
                    true
                });
                if !should_clear {
                    return;
                }
                cx.background_executor()
                    .timer(motion::ICON_SWAP_RESTORE)
                    .await;
                ui_res.update(cx, |s, cx| {
                    let now = Instant::now();
                    let mut changed = false;
                    if s.copied_image_until.is_some_and(|t| now >= t) {
                        s.copied_image_until = None;
                        changed = true;
                    }
                    if s.copy_image_failed_until.is_some_and(|t| now >= t) {
                        s.copy_image_failed_until = None;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
            })
            .detach();
        }) as LightboxActionCb
    });
    let copy_img_key = trigger_copy_image.clone();

    let on_copy_env: Option<LightboxActionCb> = env_context.map(|ctx_val| {
        let text = format_env_copy_text(ctx_val);
        let ui_copy_env = ui_state.clone();
        Rc::new(move |_window: &mut Window, cx: &mut App| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            let until = Instant::now() + motion::ICON_SWAP_RESTORE;
            ui_copy_env.update(cx, |s, cx| {
                s.copied_env_until = Some(until);
                cx.notify();
            });
            let ui_clear = ui_copy_env.clone();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(motion::ICON_SWAP_RESTORE)
                    .await;
                ui_clear.update(cx, |s, cx| {
                    if s.copied_env_until.is_some_and(|t| Instant::now() >= t) {
                        s.copied_env_until = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }) as LightboxActionCb
    });

    // Counter pill seated `10px` above the cards (`lSY1f` / `Cd59u`); no `×` button (Esc or scrim click closes).
    let counter_pill = (total > 1).then(|| {
        apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("image-lightbox-counter")
            .h(px(28.0))
            .px(px(12.0))
            .rounded(radius::FULL)
            .bg(palette.bg_elevated)
            .border_1()
            .border_color(palette.border_subtle)
            .shadow(motion::scale_shadows(
                palette.craft_lift_shadows(),
                shadow_scale,
            ))
            .flex()
            .items_center()
            .font_family(crate::theme::typography::MONO_FONT_FAMILY)
            .text_color(palette.text_primary)
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(SharedString::from(format!("{} / {total}", cur_index + 1)))
    });

    // Left card: image canvas + floating `<` / `>` arrows + bottom toolbar (`ywDxv` / `AdSBr` / `zTG0b`)
    let stage_h = (f32::from(viewport_size.height) - if total > 1 { 126.0 } else { 88.0 })
        .clamp(240.0, 680.0);
    let drawer_reserve = if drawer_w > 1.0 { drawer_w + 16.0 } else { 0.0 };
    let fallback_stage_w =
        (f32::from(viewport_size.width) - 112.0 - drawer_reserve).clamp(180.0, 1080.0);
    let fallback_stage_h = (stage_h - 80.0).clamp(160.0, 600.0);
    let (stage_w, stage_h_inner) = match state_snap.stage_bounds.get() {
        Some(b) if f32::from(b.size.width) > 32.0 && f32::from(b.size.height) > 32.0 => {
            (f32::from(b.size.width), f32::from(b.size.height))
        }
        _ => (fallback_stage_w, fallback_stage_h),
    };
    let resolved_dims = image.and_then(|img_arc| resolve_image_dimensions(img_arc, dimensions));
    let zoom_scale = state_snap
        .zoom_scale
        .clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
    let nav_horizontal_reserve = if total > 1 { 112.0 } else { 0.0 };
    let avail_stage_w = (stage_w - nav_horizontal_reserve).max(120.0);
    let (fit_w, fit_h) = match resolved_dims {
        Some((iw, ih)) if iw > 0 && ih > 0 => {
            let ratio = (avail_stage_w / iw as f32)
                .min(stage_h_inner / ih as f32)
                .min(1.0);
            ((iw as f32 * ratio).max(1.0), (ih as f32 * ratio).max(1.0))
        }
        _ => (avail_stage_w, stage_h_inner),
    };

    // 单一光标状态机：拖动中全窗锁定握拳，按住空格在图像预览区直接变手掌，其余恢复默认箭头。
    let stage_cursor = if image.is_none() {
        CursorStyle::Arrow
    } else if state_snap.dragging {
        CursorStyle::ClosedHand
    } else if state_snap.space_held {
        CursorStyle::OpenHand
    } else {
        CursorStyle::Arrow
    };

    let slide_dx = if reduce_motion || state_snap.slide_dir == 0 || slide_progress >= 1.0 {
        0.0
    } else {
        motion::snap_device_px(
            state_snap.slide_dir as f32 * LIGHTBOX_SLIDE_DISTANCE * (1.0 - slide_progress),
            scale_factor,
        )
    };
    let incoming_opacity = if state_snap.slide_started_at.is_some() && slide_progress < 1.0 {
        (0.05 + 0.95 * slide_progress).clamp(0.05, 1.0)
    } else {
        1.0
    };

    let outgoing_layer = if let Some(ref prev_img) = state_snap.outgoing_image {
        if slide_progress < 1.0 {
            let out_dx = if reduce_motion || state_snap.slide_dir == 0 {
                0.0
            } else {
                motion::snap_device_px(
                    -(state_snap.slide_dir as f32)
                        * (LIGHTBOX_SLIDE_DISTANCE * 0.72)
                        * slide_progress,
                    scale_factor,
                )
            };
            let out_op = ((1.0 - slide_progress) * 0.9).clamp(0.0, 1.0);
            let prev_dims = resolve_image_dimensions(prev_img, None);
            let (prev_fit_w, prev_fit_h) = match prev_dims {
                Some((iw, ih)) if iw > 0 && ih > 0 => {
                    let ratio = (stage_w / iw as f32)
                        .min(stage_h_inner / ih as f32)
                        .min(1.0);
                    ((iw as f32 * ratio).max(1.0), (ih as f32 * ratio).max(1.0))
                }
                _ => (stage_w, stage_h_inner),
            };
            let prev_source = resolve_lightbox_display_source(
                prev_img,
                LightboxMipViewport {
                    src_dims: prev_dims,
                    draw_logical_w: prev_fit_w,
                    draw_logical_h: prev_fit_h,
                    scale_factor,
                    zoom_scale: 1.0,
                },
                None,
                window,
                cx,
            );
            Some(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(out_op)
                    .child(
                        div().relative().left(px(out_dx)).child(
                            img(prev_source)
                                .w(px(prev_fit_w))
                                .h(px(prev_fit_h))
                                .object_fit(ObjectFit::Contain),
                        ),
                    ),
            )
        } else {
            None
        }
    } else {
        None
    };

    // 始终复用同一图像舞台节点，避免起手拖动跨越 0.5px 时销毁/重建子树导致闪烁。
    let img_view = if let Some(img_arc) = image {
        let scaled_w = (fit_w * zoom_scale).max(16.0);
        let scaled_h = (fit_h * zoom_scale).max(16.0);
        let display_source = resolve_lightbox_display_source(
            img_arc,
            LightboxMipViewport {
                src_dims: resolved_dims,
                draw_logical_w: scaled_w,
                draw_logical_h: scaled_h,
                scale_factor,
                zoom_scale,
            },
            Some(&ui_state),
            window,
            cx,
        );
        let pan_x = motion::snap_device_px(state_snap.pan_x + slide_dx, scale_factor);
        let pan_y = motion::snap_device_px(state_snap.pan_y, scale_factor);
        div()
            .id("lightbox-transform-stage")
            .size_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .opacity(incoming_opacity)
            .child(
                div()
                    .relative()
                    .left(px(pan_x))
                    .top(px(pan_y))
                    .w(px(scaled_w))
                    .h(px(scaled_h))
                    .flex_shrink_0()
                    .child(
                        img(display_source)
                            .w(px(scaled_w))
                            .h(px(scaled_h))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
    } else {
        let mut inner = div()
            .id("image-lightbox-placeholder-stage")
            .test_support()
            .max_w(px(360.0))
            .px(space::GROUP)
            .py(space::SECTION)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(space::COMPONENT);
        match placeholder {
            Some(LightboxStagePlaceholder::Failed { message, on_retry }) => {
                inner = inner
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(24.0))
                            .text_color(palette.status_warning),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("image-lightbox-error-text")
                            .test_support()
                            .text_color(palette.text_secondary)
                            .text_center()
                            .child(message.clone()),
                    );
                if let Some(retry_cb) = on_retry.clone() {
                    let focus_retry = close_focus.clone();
                    inner = inner.child(
                        apply_scale(div(), scale::CAPTION_MEDIUM)
                            .id("image-lightbox-retry-btn")
                            .test_support()
                            .a11y_button("image-lightbox-retry-btn", "重新加载图片")
                            .tab_index(0)
                            .h(px(28.0))
                            .px(space::COMPONENT)
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_strong)
                            .bg(palette.bg_surface)
                            .text_color(palette.text_primary)
                            .flex()
                            .items_center()
                            .gap(space::TIGHT)
                            .hover(|s| s.bg(palette.bg_item_hover))
                            .active(|s| s.bg(palette.bg_active_press))
                            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                cx.stop_propagation();
                                focus_retry.focus(w, cx);
                            })
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                retry_cb(w, cx);
                            })
                            .child(
                                Icon::new(IconName::RefreshCw)
                                    .size(px(13.0))
                                    .text_color(palette.text_primary),
                            )
                            .child(cjk_inline_label("重新加载")),
                    );
                }
            }
            _ => {
                inner = inner
                    .child(
                        Icon::new(IconName::LoaderCircle)
                            .size(px(22.0))
                            .text_color(palette.text_muted),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .id("image-lightbox-loading-text")
                            .test_support()
                            .text_color(palette.text_muted)
                            .child(cjk_inline_label("正在读取暂存截图…")),
                    );
            }
        }
        div()
            .id("lightbox-transform-stage")
            .size_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(inner)
    };

    let has_image = image.is_some();
    let ui_wheel = ui_state.clone();
    let ui_mdown = ui_state.clone();
    let bounds_prepaint = Rc::clone(&state_snap.stage_bounds);
    let bounds_wheel = Rc::clone(&state_snap.stage_bounds);
    let focus_on_stage = close_focus.clone();

    let mut image_stage = div()
        .id("lightbox-image-area")
        .test_support()
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_surface)
        .overflow_hidden()
        .cursor(stage_cursor)
        .flex()
        .items_center()
        .justify_center()
        .on_prepaint(move |bounds, _, _| {
            bounds_prepaint.set(Some(bounds));
        })
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_scroll(move |ev: &ScrollEvent, _, cx| {
            if !has_image {
                return;
            }
            let Some(bounds) = bounds_wheel.get() else {
                return;
            };
            if !bounds.contains(&ev.position) {
                return;
            }
            cx.stop_propagation();
            if ev.modifiers.control || ev.modifiers.platform {
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => {
                        if p.y.abs() > f32::EPSILON {
                            p.y
                        } else {
                            p.x
                        }
                    }
                    ScrollDelta::Pixels(p) => {
                        let py = f32::from(p.y);
                        (if py.abs() > f32::EPSILON {
                            py
                        } else {
                            f32::from(p.x)
                        }) / 40.0
                    }
                };
                if dy.abs() <= f32::EPSILON {
                    return;
                }
                let factor = 1.15_f32.powf(dy.clamp(-3.0, 3.0));
                let cx_px = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy_px = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let mx = f32::from(ev.position.x) - cx_px;
                let my = f32::from(ev.position.y) - cy_px;
                ui_wheel.update(cx, |s, cx| {
                    let old_z = s.zoom_scale.clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
                    let new_z = (old_z * factor).clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
                    if (new_z - old_z).abs() < 1e-4 {
                        return;
                    }
                    let ratio = new_z / old_z;
                    s.pan_x = (mx - (mx - s.pan_x) * ratio)
                        .clamp(-LIGHTBOX_PAN_LIMIT, LIGHTBOX_PAN_LIMIT);
                    s.pan_y = (my - (my - s.pan_y) * ratio)
                        .clamp(-LIGHTBOX_PAN_LIMIT, LIGHTBOX_PAN_LIMIT);
                    s.zoom_scale = new_z;
                    cx.notify();
                });
                return;
            }

            let (raw_dx, raw_dy) = match ev.delta {
                ScrollDelta::Lines(p) => {
                    (p.x * LIGHTBOX_WHEEL_LINE_PX, p.y * LIGHTBOX_WHEEL_LINE_PX)
                }
                ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            };
            // On Windows, `gpui-pre-windows` already maps Shift+wheel into `delta.x`.
            // Fall back to mapping `delta.y -> pan_x` when Shift is held and `delta.x == 0`.
            let (pan_dx, pan_dy) = if ev.modifiers.shift && raw_dx.abs() <= f32::EPSILON {
                (raw_dy, 0.0)
            } else {
                (raw_dx, raw_dy)
            };
            if pan_dx.abs() <= f32::EPSILON && pan_dy.abs() <= f32::EPSILON {
                return;
            }
            ui_wheel.update(cx, |s, cx| {
                let next_x = (s.pan_x + pan_dx).clamp(-LIGHTBOX_PAN_LIMIT, LIGHTBOX_PAN_LIMIT);
                let next_y = (s.pan_y + pan_dy).clamp(-LIGHTBOX_PAN_LIMIT, LIGHTBOX_PAN_LIMIT);
                let applied_dx = next_x - s.pan_x;
                let applied_dy = next_y - s.pan_y;
                if applied_dx.abs() > f32::EPSILON || applied_dy.abs() > f32::EPSILON {
                    s.pan_x = next_x;
                    s.pan_y = next_y;
                    if s.dragging {
                        s.drag_start_pan.0 += applied_dx;
                        s.drag_start_pan.1 += applied_dy;
                    }
                    cx.notify();
                }
            });
        })
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, w, cx| {
            cx.stop_propagation();
            focus_on_stage.focus(w, cx);
            if !has_image {
                return;
            }
            ui_mdown.update(cx, |s, cx| {
                if ev.click_count >= 2 {
                    s.zoom_scale = 1.0;
                    s.pan_x = 0.0;
                    s.pan_y = 0.0;
                    s.dragging = false;
                    s.drag_start_pointer = None;
                    cx.notify();
                    return;
                }
                let is_transformed = (s.zoom_scale - 1.0).abs() >= 0.005
                    || s.pan_x.abs() >= 0.5
                    || s.pan_y.abs() >= 0.5;
                if s.space_held || is_transformed {
                    s.dragging = true;
                    s.drag_start_pointer = Some(ev.position);
                    s.drag_start_pan = (s.pan_x, s.pan_y);
                    cx.notify();
                }
            });
        })
        .children(outgoing_layer)
        .child(img_view);

    if total > 1 {
        let nav_cursor = if state_snap.dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::Arrow
        };
        let can_prev = on_prev.is_some();
        let prev_cb = on_prev.clone();
        let focus_on_prev = close_focus.clone();
        image_stage = image_stage.child(
            div()
                .id("image-lightbox-prev-btn")
                .test_support()
                .a11y_button("image-lightbox-prev-btn", "上一张图片")
                .tab_index(0)
                .cursor(nav_cursor)
                .absolute()
                .left(px(12.0))
                .w(height::CONTROL)
                .h(height::CONTROL)
                .rounded(radius::FULL)
                .bg(palette.bg_elevated)
                .border_1()
                .border_color(palette.border_subtle)
                .shadow(palette.craft_lift_shadows())
                .opacity(if can_prev { 1.0 } else { 0.35 })
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| {
                    if can_prev {
                        s.bg(palette.bg_surface)
                    } else {
                        s
                    }
                })
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    focus_on_prev.focus(w, cx);
                })
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    if let Some(ref cb) = prev_cb {
                        cb(w, cx);
                    }
                })
                .child(
                    Icon::new(IconName::ChevronLeft)
                        .size(px(16.0))
                        .text_color(palette.text_primary),
                ),
        );

        let can_next = on_next.is_some();
        let next_cb = on_next.clone();
        let focus_on_next = close_focus.clone();
        image_stage = image_stage.child(
            div()
                .id("image-lightbox-next-btn")
                .test_support()
                .a11y_button("image-lightbox-next-btn", "下一张图片")
                .tab_index(0)
                .cursor(nav_cursor)
                .absolute()
                .right(px(12.0))
                .w(height::CONTROL)
                .h(height::CONTROL)
                .rounded(radius::FULL)
                .bg(palette.bg_elevated)
                .border_1()
                .border_color(palette.border_subtle)
                .shadow(palette.craft_lift_shadows())
                .opacity(if can_next { 1.0 } else { 0.35 })
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| {
                    if can_next {
                        s.bg(palette.bg_surface)
                    } else {
                        s
                    }
                })
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    focus_on_next.focus(w, cx);
                })
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    if let Some(ref cb) = next_cb {
                        cb(w, cx);
                    }
                })
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(16.0))
                        .text_color(palette.text_primary),
                ),
        );
    }

    // Bottom toolbar (`zTG0b` / `LVBGX` / `gLTv9` / `APLUA`: unified `$bg-surface` + `1px $border-subtle` + `28px` + `CAPTION_MEDIUM`)
    let mut bottom_left = div().flex().items_center().gap(px(6.0));
    if let (Some(img_arc), Some(copy_img_click)) = (image, trigger_copy_image) {
        let ui_zoom_fit = ui_state.clone();
        let file_size_text = format_image_byte_size(img_arc.bytes().len());

        let file_size_pill = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("image-lightbox-file-size")
            .test_support()
            .h(px(28.0))
            .px(px(10.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_surface)
            .font_family(crate::theme::typography::MONO_FONT_FAMILY)
            .text_color(palette.text_primary)
            .flex()
            .items_center()
            .child(SharedString::from(file_size_text));

        let zoom_fit_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("image-lightbox-zoom-fit-btn")
            .test_support()
            .a11y_button("image-lightbox-zoom-fit-btn", "适应窗口")
            .tab_index(0)
            .h(px(28.0))
            .px(px(10.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_surface)
            .text_color(palette.text_primary)
            .flex()
            .items_center()
            .hover(|s| s.bg(palette.bg_item_hover))
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                ui_zoom_fit.update(cx, |s, cx| {
                    s.zoom_scale = 1.0;
                    s.pan_x = 0.0;
                    s.pan_y = 0.0;
                    s.dragging = false;
                    s.drag_start_pointer = None;
                    cx.notify();
                });
            })
            .child(cjk_inline_label("适应窗口"));

        let copy_img_icon = motion::animated_icon_swap(
            "lightbox-img-copy-swap",
            copied_image,
            IconName::Copy,
            IconName::Check,
            px(13.0),
            palette.text_primary,
            palette.status_success,
            window,
            cx,
        );
        let copy_img_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("image-lightbox-copy-btn")
            .test_support()
            .a11y_button("image-lightbox-copy-btn", "复制图片")
            .tab_index(0)
            .h(px(28.0))
            .px(px(10.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_surface)
            .text_color(if copied_image {
                palette.status_success
            } else if copy_image_failed {
                palette.status_danger
            } else {
                palette.text_primary
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .hover(|s| s.bg(palette.bg_item_hover))
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                copy_img_click(w, cx);
            })
            .child(copy_img_icon)
            .child(cjk_inline_label(if copied_image {
                "已复制"
            } else if copy_image_failed {
                "复制失败"
            } else {
                "复制图片"
            }));

        bottom_left = bottom_left
            .child(file_size_pill)
            .child(zoom_fit_btn)
            .child(copy_img_btn);
    }

    if let Some(del_cb) = on_delete {
        bottom_left = bottom_left.child(
            apply_scale(div(), scale::CAPTION_MEDIUM)
                .id("image-lightbox-delete-btn")
                .test_support()
                .a11y_button("image-lightbox-delete-btn", "删除当前图片")
                .tab_index(0)
                .h(px(28.0))
                .px(px(10.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_subtle)
                .bg(palette.bg_surface)
                .text_color(palette.status_danger)
                .flex()
                .items_center()
                .gap(px(5.0))
                .hover(|s| s.bg(palette.status_danger_subtle))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    del_cb(w, cx);
                })
                .child(
                    Icon::new(IconName::Trash)
                        .size(px(13.0))
                        .text_color(palette.status_danger),
                )
                .child(cjk_inline_label("删除")),
        );
    }

    let mut bottom_bar = div()
        .w_full()
        .h(px(32.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(space::INLINE)
        .child(bottom_left);

    if show_env_toggle {
        let ui_env_toggle = ui_state.clone();
        bottom_bar = bottom_bar.child(
            apply_scale(div(), scale::CAPTION_MEDIUM)
                .id("image-lightbox-env-toggle-btn")
                .test_support()
                .a11y_button("image-lightbox-env-toggle-btn", "切换附带环境信息面板")
                .tab_index(0)
                .h(px(28.0))
                .px(px(10.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(if drawer_open {
                    palette.accent_ink
                } else {
                    palette.border_subtle
                })
                .bg(if drawer_open {
                    palette.accent_subtle
                } else {
                    palette.bg_surface
                })
                .text_color(if drawer_open {
                    palette.accent_ink
                } else {
                    palette.text_secondary
                })
                .flex()
                .items_center()
                .gap(px(6.0))
                .hover(|s| s.bg(palette.bg_item_hover))
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    ui_env_toggle.update(cx, |s, cx| {
                        s.env_panel_open = !s.env_panel_open;
                        cx.notify();
                    });
                })
                .child(
                    Icon::new(IconName::Layers)
                        .size(px(13.0))
                        .text_color(if drawer_open {
                            palette.accent_ink
                        } else {
                            palette.text_secondary
                        }),
                )
                .child(cjk_inline_label("环境信息")),
        );
    }

    let left_card = div()
        .id("image-lightbox-left-card")
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_workspace)
        .shadow(motion::scale_shadows(
            palette.craft_lift_shadows(),
            shadow_scale,
        ))
        .p(space::SECTION)
        .flex()
        .flex_col()
        .gap(space::SECTION)
        .overflow_hidden()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(image_stage)
        .child(bottom_bar);

    let drawer_gap = motion::snap_device_px(16.0 * drawer_p, scale_factor);
    let mut split_body = div()
        .id("image-lightbox-body")
        .w_full()
        .h(px(stage_h))
        .max_w(px(1160.0))
        .min_w_0()
        .min_h_0()
        .flex()
        .items_stretch()
        .gap(px(drawer_gap))
        .child(left_card);

    if drawer_w > 0.5 {
        split_body = split_body.child(
            div()
                .id("image-lightbox-env-drawer-shell")
                .w(px(drawer_w))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .opacity(0.01 + 0.99 * drawer_p)
                .child(render_env_context_card(
                    env_context,
                    false,
                    copied_env,
                    shadow_scale,
                    false,
                    palette,
                    on_copy_env,
                    on_strip_env,
                    window,
                    cx,
                )),
        );
    }

    // `modal_stack` 独立挂载 `close_focus`，外层 `card` 挂载 `focus_trap(trap_focus)`，
    // 防止 `FocusTrapContainer::new` 的 `track_focus(trap_focus)` 覆盖 `close_focus` 导致所有键盘监听失效。
    let modal_stack = div()
        .id("image-lightbox-focus-anchor")
        .track_focus(close_focus)
        .tab_stop(false)
        .w_full()
        .max_w(px(1160.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .children(counter_pill)
        .child(split_body);

    let ui_space_down = ui_state.clone();
    let ui_space_up = ui_state.clone();
    let card = div()
        .id("image-lightbox-card")
        .test_support()
        .a11y_dialog("image-lightbox-card", format!("图片预览：{meta_label}"))
        .relative()
        .size_full()
        .p(space::GROUP)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .tab_stop(false)
        .capture_key_down(move |ev: &KeyDownEvent, w, cx| {
            let mods = ev.keystroke.modifiers;
            let no_mods = !mods.control && !mods.alt && !mods.platform;
            if ev.keystroke.key.as_str() == "space" && no_mods && has_image {
                cx.stop_propagation();
                w.prevent_default();
                if !ui_space_down.read(cx).space_held {
                    ui_space_down.update(cx, |s, cx| {
                        s.space_held = true;
                        cx.notify();
                    });
                }
                return;
            }
            if (mods.control || mods.platform)
                && !mods.alt
                && ev.keystroke.key.eq_ignore_ascii_case("c")
            {
                if let Some(ref copy_cb) = copy_img_key {
                    cx.stop_propagation();
                    w.prevent_default();
                    copy_cb(w, cx);
                }
                return;
            }
            let ui_zoom_key = ui_space_down.clone();
            if no_mods && has_image {
                match ev.keystroke.key.as_str() {
                    "+" | "=" => {
                        cx.stop_propagation();
                        w.prevent_default();
                        ui_zoom_key.update(cx, |s, cx| {
                            let next =
                                (s.zoom_scale * 1.25).clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
                            if (next - s.zoom_scale).abs() > 0.001 {
                                s.zoom_scale = next;
                                cx.notify();
                            }
                        });
                        return;
                    }
                    "-" | "_" => {
                        cx.stop_propagation();
                        w.prevent_default();
                        ui_zoom_key.update(cx, |s, cx| {
                            let next =
                                (s.zoom_scale / 1.25).clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
                            if (next - s.zoom_scale).abs() > 0.001 {
                                s.zoom_scale = next;
                                if next <= 1.001 {
                                    s.pan_x = 0.0;
                                    s.pan_y = 0.0;
                                }
                                cx.notify();
                            }
                        });
                        return;
                    }
                    "0" if !mods.shift => {
                        cx.stop_propagation();
                        w.prevent_default();
                        ui_zoom_key.update(cx, |s, cx| {
                            s.zoom_scale = 1.0;
                            s.pan_x = 0.0;
                            s.pan_y = 0.0;
                            cx.notify();
                        });
                        return;
                    }
                    _ => {}
                }
            }
            if no_mods && !mods.shift {
                match ev.keystroke.key.as_str() {
                    "left" => {
                        cx.stop_propagation();
                        w.prevent_default();
                        if let Some(ref cb) = on_prev_key {
                            cb(w, cx);
                        }
                    }
                    "right" => {
                        cx.stop_propagation();
                        w.prevent_default();
                        if let Some(ref cb) = on_next_key {
                            cb(w, cx);
                        }
                    }
                    "escape" => {
                        cx.stop_propagation();
                        w.prevent_default();
                        close_key(w, cx);
                    }
                    _ => {}
                }
            }
        })
        .capture_key_up(move |ev: &KeyUpEvent, _, cx| {
            if ev.keystroke.key.as_str() == "space" {
                ui_space_up.update(cx, |s, cx| {
                    // 空格仅控制进入抓手状态；松开空格不中断已经开始的拖图，拖图由松鼠/失焦结束（P2-01）
                    if s.space_held {
                        s.space_held = false;
                        cx.notify();
                    }
                });
            }
        })
        .child(motion::apply_modal_motion(
            modal_stack,
            scrim_progress,
            scale_factor,
            Vec::new(),
        ))
        .child(
            div()
                .id("image-lightbox-close-btn")
                .test_support()
                .a11y_button("image-lightbox-close-btn", "关闭图片预览")
                .tab_index(0)
                .absolute()
                .top(space::GROUP)
                .right(space::GROUP)
                .w(height::FIELD)
                .h(height::FIELD)
                .rounded(radius::FULL)
                .bg(palette.bg_elevated)
                .border_1()
                .border_color(palette.border_subtle)
                .shadow(motion::scale_shadows(
                    vec![BoxShadow {
                        color: palette.shadow_panel_sm,
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(8.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }],
                    shadow_scale,
                ))
                .opacity(0.01 + 0.99 * scrim_progress.clamp(0.0, 1.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(palette.bg_surface))
                .active(|s| s.bg(palette.bg_workspace))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    close_btn_click(w, cx);
                })
                .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                    let mods = ev.keystroke.modifiers;
                    if !mods.control
                        && !mods.alt
                        && !mods.platform
                        && ev.keystroke.key.as_str() == "enter"
                    {
                        cx.stop_propagation();
                        w.prevent_default();
                        close_btn_key(w, cx);
                    }
                })
                .child(
                    Icon::new(IconName::X)
                        .size(px(22.0))
                        .text_color(palette.text_secondary),
                ),
        );

    scrim = scrim.child(card.focus_trap("image-lightbox-focus-trap", trap_focus));
    if state_snap.dragging {
        scrim = scrim.child(
            gpui::canvas(
                |_, _, _| {},
                |_, (), window, _| {
                    window.set_window_cursor_style(CursorStyle::ClosedHand);
                },
            )
            .absolute()
            .size(px(0.0)),
        );
    }
    scrim
}

/// Backwards-compatible wrapper for single-image previews (`message_list`, `normal_card`).
#[allow(clippy::too_many_arguments)]
pub fn render_image_lightbox_modal(
    scrim_progress: f32,
    target: &LightboxImageTarget,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    viewport_size: Size<Pixels>,
    trap_focus: &FocusHandle,
    close_focus: &FocusHandle,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    on_strip_env: Option<LightboxActionCb>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    render_image_lightbox_modal_with_nav(
        scrim_progress,
        target,
        palette,
        transparency_enabled,
        scale_factor,
        viewport_size,
        trap_focus,
        close_focus,
        on_close,
        on_strip_env,
        None,
        window,
        cx,
    )
}

/// Visual-only inert exit snapshot for [`render_image_lightbox_modal`] during `150ms` close fade-out.
/// Preserves the exact visual tree of the last open frame (`counter_pill`, zoomed/panned image stage,
/// `<`/`>` arrows, `32px` bottom toolbar, `40×40` close button, and full env drawer at its frozen
/// `drawer_p`) so closing glides smoothly without jumping or flashing blank panels.
#[allow(clippy::too_many_arguments)]
pub fn render_image_lightbox_modal_inert(
    scrim_progress: f32,
    target: &LightboxImageTarget,
    palette: &DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
    viewport_size: Size<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let has_env = target.env_context.is_some();
    let ui_state = window.use_keyed_state("image-lightbox-ui-state", cx, |_, _| LightboxUiState {
        zoom_scale: 1.0,
        pan_x: 0.0,
        pan_y: 0.0,
        space_held: false,
        dragging: false,
        drag_start_pointer: None,
        drag_start_pan: (0.0, 0.0),
        env_panel_open: has_env,
        last_item_key: SharedString::default(),
        last_index: 0,
        last_total: 1,
        last_show_env_toggle: has_env,
        last_can_delete: false,
        last_can_strip_env: false,
        last_can_prev: false,
        last_can_next: false,
        last_drawer_p: if has_env { 1.0 } else { 0.0 },
        open_generation: 0,
        was_exiting: true,
        last_image: Some(Arc::clone(&target.image)),
        outgoing_image: None,
        slide_dir: 0,
        slide_started_at: None,
        stage_bounds: Rc::new(Cell::new(None)),
        copied_image_until: None,
        copy_image_failed_until: None,
        copied_env_until: None,
    });
    let state_snap = ui_state.update(cx, |s, _| {
        s.was_exiting = true;
        s.space_held = false;
        s.dragging = false;
        s.drag_start_pointer = None;
        s.clone()
    });

    let total = state_snap.last_total.max(1);
    let cur_index = state_snap.last_index.min(total - 1);
    let show_env_toggle = state_snap.last_show_env_toggle || has_env;
    let drawer_p = if show_env_toggle {
        state_snap.last_drawer_p.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let drawer_open = show_env_toggle && state_snap.env_panel_open;
    let drawer_w = motion::snap_device_px(340.0 * drawer_p, scale_factor);
    let drawer_gap = motion::snap_device_px(16.0 * drawer_p, scale_factor);
    let shadow_scale = scrim_progress.clamp(0.0, 1.0).powi(2);

    let counter_pill = (total > 1).then(|| {
        apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("image-lightbox-counter")
            .h(px(28.0))
            .px(px(12.0))
            .rounded(radius::FULL)
            .bg(palette.bg_elevated)
            .border_1()
            .border_color(palette.border_subtle)
            .shadow(motion::scale_shadows(
                palette.craft_lift_shadows(),
                shadow_scale,
            ))
            .flex()
            .items_center()
            .font_family(crate::theme::typography::MONO_FONT_FAMILY)
            .text_color(palette.text_primary)
            .child(SharedString::from(format!("{} / {total}", cur_index + 1)))
    });

    let stage_h = (f32::from(viewport_size.height) - if total > 1 { 126.0 } else { 88.0 })
        .clamp(240.0, 680.0);
    let drawer_reserve = if drawer_w > 1.0 { drawer_w + 16.0 } else { 0.0 };
    let fallback_stage_w =
        (f32::from(viewport_size.width) - 112.0 - drawer_reserve).clamp(180.0, 1080.0);
    let fallback_stage_h = (stage_h - 80.0).clamp(160.0, 600.0);
    let (stage_w, stage_h_inner) = match state_snap.stage_bounds.get() {
        Some(b) if f32::from(b.size.width) > 32.0 && f32::from(b.size.height) > 32.0 => {
            (f32::from(b.size.width), f32::from(b.size.height))
        }
        _ => (fallback_stage_w, fallback_stage_h),
    };
    mip_cache(window.window_handle(), cx).wanted = None;
    let resolved_dims = resolve_image_dimensions(&target.image, target.dimensions);
    let zoom_scale = state_snap
        .zoom_scale
        .clamp(LIGHTBOX_MIN_ZOOM, LIGHTBOX_MAX_ZOOM);
    let nav_horizontal_reserve = if total > 1 { 112.0 } else { 0.0 };
    let avail_stage_w = (stage_w - nav_horizontal_reserve).max(120.0);
    let (fit_w, fit_h) = match resolved_dims {
        Some((iw, ih)) if iw > 0 && ih > 0 => {
            let ratio = (avail_stage_w / iw as f32)
                .min(stage_h_inner / ih as f32)
                .min(1.0);
            ((iw as f32 * ratio).max(1.0), (ih as f32 * ratio).max(1.0))
        }
        _ => (avail_stage_w, stage_h_inner),
    };
    let scaled_w = (fit_w * zoom_scale).max(16.0);
    let scaled_h = (fit_h * zoom_scale).max(16.0);
    let exit_display_source = resolve_lightbox_display_source(
        &target.image,
        LightboxMipViewport {
            src_dims: resolved_dims,
            draw_logical_w: scaled_w,
            draw_logical_h: scaled_h,
            scale_factor,
            zoom_scale,
        },
        None,
        window,
        cx,
    );
    let pan_x = motion::snap_device_px(state_snap.pan_x, scale_factor);
    let pan_y = motion::snap_device_px(state_snap.pan_y, scale_factor);

    let mut image_stage = div()
        .id("lightbox-image-area")
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_surface)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("lightbox-transform-stage")
                .size_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .left(px(pan_x))
                        .top(px(pan_y))
                        .w(px(scaled_w))
                        .h(px(scaled_h))
                        .flex_shrink_0()
                        .child(
                            img(exit_display_source)
                                .w(px(scaled_w))
                                .h(px(scaled_h))
                                .object_fit(ObjectFit::Contain),
                        ),
                ),
        );

    if total > 1 {
        image_stage = image_stage
            .child(
                div()
                    .absolute()
                    .left(px(12.0))
                    .w(height::CONTROL)
                    .h(height::CONTROL)
                    .rounded(radius::FULL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(motion::scale_shadows(
                        palette.craft_lift_shadows(),
                        shadow_scale,
                    ))
                    .opacity(if state_snap.last_can_prev { 1.0 } else { 0.35 })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::ChevronLeft)
                            .size(px(16.0))
                            .text_color(palette.text_primary),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right(px(12.0))
                    .w(height::CONTROL)
                    .h(height::CONTROL)
                    .rounded(radius::FULL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(motion::scale_shadows(
                        palette.craft_lift_shadows(),
                        shadow_scale,
                    ))
                    .opacity(if state_snap.last_can_next { 1.0 } else { 0.35 })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px(16.0))
                            .text_color(palette.text_primary),
                    ),
            );
    }

    let file_size_text = format_image_byte_size(target.image.bytes().len());
    let file_size_pill = apply_scale(div(), scale::CAPTION_MEDIUM)
        .h(px(28.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_surface)
        .font_family(crate::theme::typography::MONO_FONT_FAMILY)
        .text_color(palette.text_primary)
        .flex()
        .items_center()
        .child(SharedString::from(file_size_text));

    let zoom_fit_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
        .h(px(28.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_surface)
        .text_color(palette.text_primary)
        .flex()
        .items_center()
        .child(cjk_inline_label("适应窗口"));

    let now = Instant::now();
    let copied_image = state_snap.copied_image_until.is_some_and(|t| now < t);
    let copy_image_failed = state_snap.copy_image_failed_until.is_some_and(|t| now < t);
    let copied_env = state_snap.copied_env_until.is_some_and(|t| now < t);

    let copy_img_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
        .h(px(28.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_surface)
        .text_color(if copied_image {
            palette.status_success
        } else if copy_image_failed {
            palette.status_danger
        } else {
            palette.text_primary
        })
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            Icon::new(if copied_image {
                IconName::Check
            } else {
                IconName::Copy
            })
            .size(px(13.0))
            .text_color(if copied_image {
                palette.status_success
            } else {
                palette.text_primary
            }),
        )
        .child(cjk_inline_label(if copied_image {
            "已复制"
        } else if copy_image_failed {
            "复制失败"
        } else {
            "复制图片"
        }));

    let mut bottom_left = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(file_size_pill)
        .child(zoom_fit_btn)
        .child(copy_img_btn);

    if state_snap.last_can_delete {
        bottom_left = bottom_left.child(
            apply_scale(div(), scale::CAPTION_MEDIUM)
                .h(px(28.0))
                .px(px(10.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_subtle)
                .bg(palette.bg_surface)
                .text_color(palette.status_danger)
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    Icon::new(IconName::Trash)
                        .size(px(13.0))
                        .text_color(palette.status_danger),
                )
                .child(cjk_inline_label("删除")),
        );
    }

    let mut bottom_bar = div()
        .w_full()
        .h(px(32.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(space::INLINE)
        .child(bottom_left);

    if show_env_toggle {
        bottom_bar = bottom_bar.child(
            apply_scale(div(), scale::CAPTION_MEDIUM)
                .h(px(28.0))
                .px(px(10.0))
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(if drawer_open {
                    palette.accent_ink
                } else {
                    palette.border_subtle
                })
                .bg(if drawer_open {
                    palette.accent_subtle
                } else {
                    palette.bg_surface
                })
                .text_color(if drawer_open {
                    palette.accent_ink
                } else {
                    palette.text_secondary
                })
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    Icon::new(IconName::Layers)
                        .size(px(13.0))
                        .text_color(if drawer_open {
                            palette.accent_ink
                        } else {
                            palette.text_secondary
                        }),
                )
                .child(cjk_inline_label("环境信息")),
        );
    }

    let left_card = div()
        .id("image-lightbox-left-card")
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_workspace)
        .shadow(motion::scale_shadows(
            palette.craft_lift_shadows(),
            shadow_scale,
        ))
        .p(space::SECTION)
        .flex()
        .flex_col()
        .gap(space::SECTION)
        .overflow_hidden()
        .child(image_stage)
        .child(bottom_bar);

    let mut split_body = div()
        .id("image-lightbox-body")
        .w_full()
        .h(px(stage_h))
        .max_w(px(1160.0))
        .min_w_0()
        .min_h_0()
        .flex()
        .items_stretch()
        .gap(px(drawer_gap))
        .child(left_card);

    if drawer_w > 0.5 {
        split_body = split_body.child(
            div()
                .id("image-lightbox-env-drawer-shell")
                .w(px(drawer_w))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .opacity(0.01 + 0.99 * drawer_p)
                .child(render_env_context_card(
                    target.env_context.as_ref(),
                    state_snap.last_can_strip_env,
                    copied_env,
                    shadow_scale,
                    true,
                    palette,
                    None,
                    None,
                    window,
                    cx,
                )),
        );
    }

    let modal_stack = div()
        .w_full()
        .max_w(px(1160.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .children(counter_pill)
        .child(split_body);

    render_frosted_scrim(
        "image-lightbox-scrim",
        FrostedGlassSpec::scrim(palette).with_opacity(scrim_progress),
        palette.bg_scrim,
        transparency_enabled,
        scale_factor,
    )
    .absolute()
    .top_0()
    .left_0()
    .right_0()
    .bottom_0()
    .flex()
    .items_center()
    .justify_center()
    .child(
        div()
            .relative()
            .size_full()
            .p(space::GROUP)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(motion::apply_modal_motion(
                modal_stack,
                scrim_progress,
                scale_factor,
                Vec::new(),
            ))
            .child(
                div()
                    .absolute()
                    .top(space::GROUP)
                    .right(space::GROUP)
                    .w(height::FIELD)
                    .h(height::FIELD)
                    .rounded(radius::FULL)
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .shadow(motion::scale_shadows(
                        vec![BoxShadow {
                            color: palette.shadow_panel_sm,
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(8.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }],
                        shadow_scale,
                    ))
                    .opacity(0.01 + 0.99 * scrim_progress.clamp(0.0, 1.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::X)
                            .size(px(22.0))
                            .text_color(palette.text_secondary),
                    ),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Context, CursorHideMode, InputEvent as _, Keystroke, Modifiers, Render,
        TestAppContext,
    };
    use gpui_kit::test::TestWindowExt as _;

    fn tiny_png_image(seed: u8) -> Arc<Image> {
        let mut rgba = image::RgbaImage::new(2, 2);
        for p in rgba.pixels_mut() {
            *p = image::Rgba([seed, seed.wrapping_add(40), 180, 255]);
        }
        let mut bytes = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut bytes);
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode tiny png");
        gpui_image_from_bytes("image/png", bytes)
    }

    struct TestLightboxHost {
        trap_focus: FocusHandle,
        close_focus: FocusHandle,
        images: Vec<Arc<Image>>,
        index: usize,
        closed: bool,
        env_context: Option<Value>,
        can_strip_env: bool,
        ui_state: Option<gpui::Entity<LightboxUiState>>,
    }

    impl Render for TestLightboxHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = DesktopPalette::dark();
            let idx = self.index;
            let target = LightboxImageTarget {
                title: SharedString::from(format!("截图 {}", idx + 1)),
                dimensions: Some((640, 480)),
                image: Arc::clone(&self.images[idx]),
                prior_focus: None,
                env_context: self.env_context.clone(),
                draft_image_handle: None,
                readonly_queue: None,
            };
            if self.closed {
                let exit_modal = render_image_lightbox_modal_inert(
                    0.5,
                    &target,
                    &palette,
                    false,
                    1.0,
                    window.viewport_size(),
                    window,
                    cx,
                );
                return div()
                    .id("lightbox-test-closed")
                    .relative()
                    .size_full()
                    .child(exit_modal)
                    .into_any_element();
            }
            let ent_prev = cx.entity();
            let ent_next = cx.entity();
            let ent_close = cx.entity();
            let on_strip_env = self.can_strip_env.then(|| {
                let host = cx.entity();
                Rc::new(move |_: &mut Window, cx: &mut App| {
                    host.update(cx, |host, cx| {
                        host.env_context = None;
                        cx.notify();
                    });
                }) as LightboxActionCb
            });
            let total = self.images.len();
            let nav = LightboxQueueNav {
                index: idx,
                total,
                show_blank_env_panel: true,
                on_prev: (idx > 0).then(|| {
                    Rc::new(move |_: &mut Window, cx: &mut App| {
                        ent_prev.update(cx, |this, cx| {
                            this.index = this.index.saturating_sub(1);
                            cx.notify();
                        });
                    }) as LightboxActionCb
                }),
                on_next: (idx + 1 < total).then(|| {
                    Rc::new(move |_: &mut Window, cx: &mut App| {
                        ent_next.update(cx, |this, cx| {
                            this.index = (this.index + 1).min(this.images.len().saturating_sub(1));
                            cx.notify();
                        });
                    }) as LightboxActionCb
                }),
                on_delete: None,
            };
            let modal = render_image_lightbox_modal_with_nav(
                1.0,
                &target,
                &palette,
                false,
                1.0,
                window.viewport_size(),
                &self.trap_focus,
                &self.close_focus,
                move |_, cx| {
                    ent_close.update(cx, |this, cx| {
                        this.closed = true;
                        cx.notify();
                    });
                },
                on_strip_env,
                Some(nav),
                window,
                cx,
            );
            self.ui_state = Some(
                window.use_keyed_state("image-lightbox-ui-state", cx, |_, _| {
                    unreachable!("lightbox modal must initialize keyed state")
                }),
            );
            div().relative().size_full().child(modal).into_any_element()
        }
    }

    #[gpui::test]
    fn lightbox_without_draft_handle_uses_strip_env_capability(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let win = cx.open_window(gpui::size(px(1100.0), px(720.0)), |_, cx| {
            TestLightboxHost {
                trap_focus: cx.focus_handle(),
                close_focus: cx.focus_handle(),
                images: vec![tiny_png_image(20)],
                index: 0,
                closed: false,
                env_context: Some(serde_json::json!({ "summaryText": "捕获环境" })),
                can_strip_env: false,
                ui_state: None,
            }
        });
        cx.simulate_window_pointer_state(*win, true, true);
        cx.update_window(*win, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("image-lightbox-env-drawer").is_some());
            assert!(window.try_find("lightbox-strip-env-btn").is_none());
        })
        .unwrap();
        win.update(cx, |host, _, cx| {
            host.can_strip_env = true;
            cx.notify();
        })
        .unwrap();
        cx.update_window(*win, |_, window, cx| {
            window.render_frame(cx);
            window.click("lightbox-strip-env-btn", cx);
        })
        .unwrap();
        assert!(
            win.read_with(cx, |host, _| host.env_context.is_none())
                .unwrap()
        );
    }

    #[gpui::test]
    fn lightbox_focus_trap_supports_arrow_keys_space_pan_and_escape(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_cursor_hide_mode(CursorHideMode::Never);
        });

        let images = vec![tiny_png_image(20), tiny_png_image(120), tiny_png_image(220)];
        let win = cx.add_window(|window, cx| {
            let trap_focus = cx.focus_handle();
            let close_focus = cx.focus_handle();
            close_focus.focus(window, cx);
            TestLightboxHost {
                trap_focus,
                close_focus,
                images,
                index: 0,
                closed: false,
                env_context: None,
                can_strip_env: false,
                ui_state: None,
            }
        });

        cx.simulate_window_pointer_state(*win, true, true);
        let trap_focus = win.read_with(cx, |v, _| v.trap_focus.clone()).unwrap();
        cx.update_window(*win, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                trap_focus.contains_focused(window, cx),
                "close_focus must stay nested inside focus_trap instead of being overwritten"
            );
        })
        .unwrap();

        // 1. 初始打开后直接按左右方向键即可切图，无需先点击页面
        cx.update_window(*win, |_, window, cx| {
            window.press("right", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(win.read_with(cx, |v, _| v.index).unwrap(), 1);

        cx.update_window(*win, |_, window, cx| {
            window.press("right", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(win.read_with(cx, |v, _| v.index).unwrap(), 2);

        cx.update_window(*win, |_, window, cx| {
            window.press("left", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(win.read_with(cx, |v, _| v.index).unwrap(), 1);

        // 2. 点击底栏按钮或切图按钮后，方向键与空格快捷键仍保持有效
        cx.update_window(*win, |_, window, cx| {
            window.click("image-lightbox-zoom-fit-btn", cx);
            window.click("image-lightbox-prev-btn", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(win.read_with(cx, |v, _| v.index).unwrap(), 0);

        cx.update_window(*win, |_, window, cx| {
            window.press("right", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(win.read_with(cx, |v, _| v.index).unwrap(), 1);

        // 3. 空格键直接进入抓手态（含重复按键），在预览区拖至图外不关弹窗且维持拖图，松开左键收尾
        let space_keystroke = Keystroke {
            key: "space".into(),
            key_char: Some(" ".into()),
            modifiers: Modifiers::default(),
        };
        let ui = win
            .read_with(cx, |v, _| v.ui_state.clone())
            .unwrap()
            .expect("lightbox ui_state must be captured on first render");
        cx.update_window(*win, |_, window, cx| {
            let stage_bounds = window.find("lightbox-image-area").bounds();
            let stage_center = stage_bounds.center();
            let outside_scrim = point(px(4.0), px(4.0));

            window.dispatch_event(
                MouseMoveEvent {
                    position: stage_center,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: space_keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: space_keystroke.clone(),
                    is_held: true,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(cx.is_cursor_visible(), "Space must not hide the cursor");

            let snap: LightboxUiState = ui.read(cx).clone();
            assert!(snap.space_held);
            assert!(!snap.dragging);

            // 按下左键起拖并移出图像区到蒙层外
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: stage_center,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(ui.read(cx).dragging);

            window.dispatch_event(
                MouseMoveEvent {
                    position: outside_scrim,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let dragged = ui.read(cx).clone();
            assert!(dragged.dragging);
            assert!(
                dragged.pan_x.abs() > 1.0 || dragged.pan_y.abs() > 1.0,
                "dragging outside image stage must continue updating pan offset"
            );

            // 拖动途中先松开空格不应中断拖图；松开左键才结束拖图，且不误关预览
            window.dispatch_event(
                KeyUpEvent {
                    keystroke: space_keystroke,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(!ui.read(cx).space_held);
            assert!(ui.read(cx).dragging);

            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: outside_scrim,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(!ui.read(cx).dragging);
            // 3.5 普通滚轮上下平移、Shift+滚轮左右平移、Ctrl+滚轮缩放
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: stage_center,
                    click_count: 2,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!((ui.read(cx).pan_x, ui.read(cx).pan_y), (0.0, 0.0));

            // 向下滚轮 -> pan_y 减小（内容上移）
            window.dispatch_event(
                ScrollEvent {
                    position: stage_center,
                    delta: ScrollDelta::Lines(point(0.0, -3.0)),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let after_v = ui.read(cx).clone();
            assert_eq!(after_v.pan_x, 0.0);
            assert!(
                after_v.pan_y < -80.0,
                "plain vertical wheel must pan vertically, got {}",
                after_v.pan_y
            );

            // Shift+滚轮（Windows 已映射到 delta.x）-> pan_x 减小（内容左移）
            window.dispatch_event(
                ScrollEvent {
                    position: stage_center,
                    delta: ScrollDelta::Lines(point(-3.0, 0.0)),
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let after_h_win = ui.read(cx).clone();
            assert!(
                after_h_win.pan_x < -80.0,
                "Shift+wheel (delta.x) must pan horizontally, got {}",
                after_h_win.pan_x
            );
            assert_eq!(after_h_win.pan_y, after_v.pan_y);

            // Shift+滚轮（delta.y 形式回退）-> pan_x 增大（内容右移）
            window.dispatch_event(
                ScrollEvent {
                    position: stage_center,
                    delta: ScrollDelta::Lines(point(0.0, 3.0)),
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let after_h_fallback = ui.read(cx).clone();
            assert!(
                after_h_fallback.pan_x.abs() < 1e-3,
                "Shift+wheel (delta.y fallback) must restore pan_x to 0, got {}",
                after_h_fallback.pan_x
            );
            assert_eq!(after_h_fallback.pan_y, after_v.pan_y);

            // Ctrl+滚轮 -> 缩放
            window.dispatch_event(
                ScrollEvent {
                    position: stage_center,
                    delta: ScrollDelta::Lines(point(0.0, 2.0)),
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                ui.read(cx).zoom_scale > 1.1,
                "Ctrl+wheel must still zoom the image"
            );

            // 图像区外滚轮不平移图像
            let before_out = (ui.read(cx).pan_x, ui.read(cx).pan_y);
            window.dispatch_event(
                ScrollEvent {
                    position: outside_scrim,
                    delta: ScrollDelta::Lines(point(0.0, -3.0)),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!((ui.read(cx).pan_x, ui.read(cx).pan_y), before_out);
        })
        .unwrap();
        assert!(!win.read_with(cx, |v, _| v.closed).unwrap());

        // 4. Esc 正常关闭预览，并验证退场帧完整渲染且保留最后状态；重新打开时洁净复位
        let pre_close = cx.read(|cx| ui.read(cx).clone());
        assert_eq!(pre_close.last_total, 3);
        assert!(pre_close.zoom_scale > 1.1);
        assert!(!pre_close.was_exiting);

        cx.update_window(*win, |_, window, cx| {
            window.press("escape", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(win.read_with(cx, |v, _| v.closed).unwrap());
        let during_exit = cx.read(|cx| ui.read(cx).clone());
        assert!(during_exit.was_exiting);
        assert_eq!(during_exit.last_total, 3);
        assert!(
            (during_exit.zoom_scale - pre_close.zoom_scale).abs() < 1e-4,
            "inert exit frame must keep last zoom scale without snapping back to 1.0x"
        );

        // 重新打开：必须清空 was_exiting、复位缩放并递增 open_generation
        cx.update_window(*win, |view, window, cx| {
            view.downcast::<TestLightboxHost>()
                .unwrap()
                .update(cx, |host, cx| {
                    host.closed = false;
                    cx.notify();
                });
            window.render_frame(cx);
        })
        .unwrap();
        let reopened = cx.read(|cx| ui.read(cx).clone());
        assert!(!reopened.was_exiting);
        assert!(reopened.open_generation > pre_close.open_generation);
        assert!((reopened.zoom_scale - 1.0).abs() < 1e-4);
    }

    #[test]
    fn lightbox_mip_target_matches_physical_fit_and_switches_to_original_on_zoom() {
        // 4K lossless screenshot (3840x2064) fitted into 800x430 logical px at 200% DPI => 1600x860 physical px
        assert_eq!(
            compute_lightbox_mip_target((3840, 2064), 800.0, 430.0, 2.0, 1.0),
            Some((1600, 860))
        );
        // Zoomed near 1:1 physical pixels (3200x1720, ratio 1.20 < 1.25) => render full lossless original
        assert_eq!(
            compute_lightbox_mip_target((3840, 2064), 1600.0, 860.0, 2.0, 2.0),
            None
        );
        // Intermediate zoom (2200x1182 physical) => bucketed upward to 256px step (2304)
        let mid = compute_lightbox_mip_target((3840, 2064), 1100.0, 591.0, 2.0, 1.375);
        assert_eq!(mid, Some((2304, 1238)));
        // Small images never downscale
        assert_eq!(
            compute_lightbox_mip_target((48, 48), 24.0, 24.0, 1.0, 1.0),
            None
        );
    }

    #[test]
    fn mip_job_limits_work_and_drops_obsolete_results() {
        let key = LightboxMipKey {
            image_id: 1,
            dst_w: 192,
            dst_h: 128,
        };
        let mut cache = BoundedLightboxMipCache {
            wanted: Some(key),
            ..Default::default()
        };
        assert!(cache.start(key));
        assert!(!cache.start(LightboxMipKey { dst_w: 256, ..key }));
        cache.evict_image(key.image_id);
        let rgba = image::RgbaImage::new(192, 128);
        let bitmap = Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]));
        cache.complete(key, true, Some((Arc::clone(&bitmap), 192 * 128 * 4)));
        assert!(cache.lookup(key).is_none());
        assert!(cache.drain_pending_drops().is_empty(), "未上传结果直接释放");

        assert!(cache.start(key));
        cache.complete(key, true, Some((bitmap, 192 * 128 * 4)));
        assert!(matches!(
            cache.lookup(key),
            Some(LightboxMipSlot::Ready { .. })
        ));
        cache.evict_image(key.image_id);
        assert_eq!(cache.drain_pending_drops().len(), 1);
        assert_eq!(cache.total_bytes, 0);
        assert_eq!(
            compute_lightbox_mip_target((7680, 4320), 6000.0, 3375.0, 1.0, 2.0),
            None
        );
    }

    #[gpui::test]
    fn retiring_mip_releases_its_atlas_without_rendering_a_lightbox(cx: &mut gpui::TestAppContext) {
        use gpui::Render;
        use gpui_kit::test::TestWindowExt as _;

        struct ImageHost(Option<Arc<RenderImage>>);
        impl Render for ImageHost {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().children(
                    self.0
                        .clone()
                        .map(|data| img(ImageSource::Render(data)).w(px(64.0)).h(px(64.0))),
                )
            }
        }
        let bitmap = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(64, 64),
        )]));
        let win = cx.open_window(gpui::size(px(300.0), px(240.0)), |_, _| {
            ImageHost(Some(Arc::clone(&bitmap)))
        });
        let key = LightboxMipKey {
            image_id: 1,
            dst_w: 64,
            dst_h: 64,
        };
        cx.update_window(*win, |root, window, cx| {
            window.render_frame(cx);
            assert!(window.has_image_atlas_entry(&bitmap));
            root.downcast::<ImageHost>()
                .unwrap()
                .update(cx, |host, cx| {
                    host.0 = None;
                    cx.notify();
                });
            let handle = window.window_handle();
            let cache = mip_cache(handle, cx);
            cache.finish(key, Some((Arc::clone(&bitmap), 64 * 64 * 4)));
            cache.evict_image(key.image_id);
            schedule_mip_drops(handle, cx);
        })
        .unwrap();
        cx.update_window(*win, |_, window, _| {
            assert!(!window.has_image_atlas_entry(&bitmap));
        })
        .unwrap();
    }

    #[test]
    fn lightbox_jpeg_orientation_applies_to_header_and_downsample() {
        let rgba = image::RgbImage::from_pixel(256, 128, image::Rgb([90, 100, 120]));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(rgba)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = jpeg.into_inner();
        let exif: &[u8] =
            b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut oriented = jpeg[..2].to_vec();
        oriented.extend([0xff, 0xe1]);
        oriented.extend(((exif.len() + 2) as u16).to_be_bytes());
        oriented.extend(exif);
        oriented.extend(&jpeg[2..]);
        let original = gpui_image_from_bytes("image/jpeg", oriented);
        assert_eq!(
            resolve_image_dimensions(&original, Some((256, 128))),
            Some((128, 256))
        );
        let (mip, _) =
            build_lanczos_render_image(original.bytes(), ImageFormat::Jpeg, 64, 128).unwrap();
        assert_eq!((mip.size(0).width.0, mip.size(0).height.0), (64, 128));
    }

    #[test]
    fn lanczos_render_image_preserves_bgra_channels_and_cache_eviction_queues_drops() {
        let mut rgba = image::RgbaImage::new(256, 128);
        for p in rgba.pixels_mut() {
            *p = image::Rgba([200, 100, 40, 255]);
        }
        let mut png_bytes = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut png_bytes);
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode 256x128 png");

        // Animated GIF format stays untouched on GPUI's native path
        assert!(build_lanczos_render_image(&png_bytes, ImageFormat::Gif, 128, 64).is_none());

        let (render_img, bytes_len) =
            build_lanczos_render_image(&png_bytes, ImageFormat::Png, 128, 64)
                .expect("build lanczos mip");
        assert_eq!(bytes_len, 128 * 64 * 4);
        assert_eq!(render_img.size(0).width.0, 128);
        assert_eq!(render_img.size(0).height.0, 64);
        let raw_bgra = render_img.as_bytes(0).expect("frame 0 bytes");
        // RGBA (200, 100, 40, 255) -> BGRA (40, 100, 200, 255)
        assert_eq!(&raw_bgra[0..4], &[40, 100, 200, 255]);

        let (small_img, small_bytes) =
            build_lanczos_render_image(&png_bytes, ImageFormat::Png, 64, 32)
                .expect("build 64x32 mip");
        let mut cache = BoundedLightboxMipCache::default();
        let k_small = LightboxMipKey {
            image_id: 7,
            dst_w: 64,
            dst_h: 32,
        };
        let k_mid = LightboxMipKey {
            image_id: 7,
            dst_w: 128,
            dst_h: 64,
        };
        cache.finish(k_small, Some((Arc::clone(&small_img), small_bytes)));
        cache.finish(k_mid, Some((Arc::clone(&render_img), bytes_len)));

        // Lookup for target 96 picks smallest ready >= 96 (128x64)
        let picked = cache.lookup_best_ready(7, 96).expect("best mip");
        assert_eq!(picked.size(0).width.0, 128);

        // Evicting image_id queues both RenderImages for `window.drop_image`
        cache.evict_image(7);
        assert!(cache.lookup_best_ready(7, 64).is_none());
        assert_eq!(cache.drain_pending_drops().len(), 2);
        assert_eq!(cache.total_bytes, 0);
    }
}
