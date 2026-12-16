use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use cst_client::tool_presenter::{
    CardStatus, CommandItem, FieldRow, ListingItem, NoticeStatus, ToolBlock, ToolCardView,
};
use gpui::{ImageSource, ObjectFit, StyledImage as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{
    App, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, img, px,
};
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, motion, radius, scale, space,
};
use crate::workbench::image_viewer::{LightboxImageTarget, gpui_image_from_bytes};
use crate::workbench::markdown_view::{
    render_copyable_text_block, render_copyable_text_block_inert,
};

pub fn localized_normal_tool_title(tool_name: &str) -> &'static str {
    match tool_name {
        "disk" => "磁盘与卷检查",
        "driver" => "驱动程序检查",
        "eventlog" => "系统事件日志",
        "ls" => "目录列表",
        "startup" => "开机自启审查",
        "sys" => "硬件与进程采样",
        "bitlocker" => "BitLocker 卷状态",
        "runbook" => "命令清单管理",
        "read" => "读取文件内容",
        "fffind" => "按名查找文件",
        "ffgrep" => "内容全文检索",
        "source_check" => "软件来源核验",
        "web_fetch" | "fetch_content" => "抓取网页正文",
        "get_search_content" => "读取检索缓存",
        "pwsh" => "PowerShell 诊断",
        _ => "诊断工具调用",
    }
}

pub fn format_duration_en_sec(ms: u64) -> String {
    let secs = ((ms as f64) / 1000.0).max(0.1);
    format!("{secs:.1}s")
}

fn format_call_arg_value(val: &Value) -> String {
    match val {
        Value::String(s) => {
            if s.chars().count() > 42 {
                let prefix: String = s.chars().take(39).collect();
                format!("{prefix}…")
            } else {
                format!("{s:?}")
            }
        }
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(arr) => format!("[…{}]", arr.len()),
        Value::Object(_) => "{…}".to_owned(),
    }
}

fn call_scope<'a>(tool_name: &str, call_args: Option<&'a Value>) -> Option<&'a str> {
    let args = call_args?;
    args.get(if tool_name == "runbook" {
        "action"
    } else {
        "scope"
    })?
    .as_str()
    .filter(|s| !s.is_empty())
}

fn format_call_capsule(tool_name: &str, call_args: Option<&Value>) -> String {
    let Some(obj) = call_args.and_then(Value::as_object) else {
        return format!("{tool_name}()");
    };
    if obj.is_empty() {
        return format!("{tool_name}()");
    }
    let mut parts = Vec::with_capacity(obj.len());
    if let Some(sc) = obj.get("scope") {
        parts.push(format!("scope: {}", format_call_arg_value(sc)));
    }
    for (k, v) in obj {
        if k == "scope" || v.is_null() {
            continue;
        }
        parts.push(format!("{k}: {}", format_call_arg_value(v)));
    }
    format!("{tool_name}({})", parts.join(", "))
}

pub type OpenLightboxFn = Rc<dyn Fn(LightboxImageTarget, &mut Window, &mut App)>;
pub type ToggleKeyFn = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type CopyMarkedFn = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

/// Maximum height for `read` tool inline image previews: 5 lines of body text (`5 × 24px = 120px`).
const TOOL_IMAGE_MAX_HEIGHT_PX: f32 = 120.0;
const TOOL_IMAGE_MAX_WIDTH_PX: f32 = 420.0;
const TOOL_IMAGE_MIN_SIDE_PX: f32 = 24.0;

fn decode_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// Computes an aspect-preserving preview size capped at `TOOL_IMAGE_MAX_WIDTH_PX × TOOL_IMAGE_MAX_HEIGHT_PX`
/// so tool-read images never clip inside collapsed/expanded tool cards.
fn fit_tool_image_preview_size(natural: Option<(u32, u32)>) -> (f32, f32) {
    let Some((w, h)) = natural else {
        return (TOOL_IMAGE_MAX_HEIGHT_PX, TOOL_IMAGE_MAX_HEIGHT_PX);
    };
    if w == 0 || h == 0 {
        return (TOOL_IMAGE_MAX_HEIGHT_PX, TOOL_IMAGE_MAX_HEIGHT_PX);
    }
    let nw = w as f32;
    let nh = h as f32;
    let scale = (TOOL_IMAGE_MAX_WIDTH_PX / nw)
        .min(TOOL_IMAGE_MAX_HEIGHT_PX / nh)
        .min(1.0);
    let fit_w = (nw * scale)
        .round()
        .clamp(TOOL_IMAGE_MIN_SIDE_PX, TOOL_IMAGE_MAX_WIDTH_PX);
    let fit_h = (nh * scale)
        .round()
        .clamp(TOOL_IMAGE_MIN_SIDE_PX, TOOL_IMAGE_MAX_HEIGHT_PX);
    (fit_w, fit_h)
}

/// Renders an ordinary diagnostic tool card (`BuK2W` collapsed / `E9dWo9`, `VM8ko`, `VwO1J` expanded).
#[allow(clippy::too_many_arguments)]
pub fn render_normal_tool_card<V: 'static>(
    call_id: &str,
    tool_name: &str,
    duration_ms: Option<u64>,
    has_result: bool,
    is_error_result: bool,
    live: bool,
    card_view: Option<&ToolCardView>,
    is_expanded: bool,
    is_raw_expanded: bool,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle_card: ToggleKeyFn,
    on_toggle_raw: ToggleKeyFn,
    on_open_lightbox: OpenLightboxFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    render_normal_tool_card_with_args(
        call_id,
        tool_name,
        None,
        duration_ms,
        has_result,
        is_error_result,
        live,
        false,
        None,
        card_view,
        is_expanded,
        is_raw_expanded,
        mono_family,
        palette,
        is_copied_fn,
        on_toggle_card,
        on_toggle_raw,
        on_open_lightbox,
        on_mark_copied,
        window,
        cx,
    )
}

/// Renders an ordinary diagnostic tool card (`cst-pilot-desktop.pen` `BuK2W`, `E9dWo9`, `VM8ko`, `VwO1J`)
/// with `16×16px` semantic status icon, continuous `2px` vertical guide rail, `24px` `$bg-surface`
/// call parameter capsule, frameless aligned rows, `VwO1J` copyable text block, and `24px` `"原始数据"` disclosure.
#[allow(clippy::too_many_arguments)]
pub fn render_normal_tool_card_with_args<V: 'static>(
    call_id: &str,
    tool_name: &str,
    call_args: Option<&Value>,
    duration_ms: Option<u64>,
    has_result: bool,
    is_error_result: bool,
    live: bool,
    running_light_allowed: bool,
    started_at: Option<Instant>,
    card_view: Option<&ToolCardView>,
    is_expanded: bool,
    is_raw_expanded: bool,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle_card: ToggleKeyFn,
    on_toggle_raw: ToggleKeyFn,
    on_open_lightbox: OpenLightboxFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let card_view = has_result.then_some(card_view).flatten();
    let card_status = card_view.map(|view| view.status);
    let is_running = !has_result && live;
    let (status_icon, status_color, status_word) = if !has_result {
        if live {
            (IconName::LoaderCircle, palette.accent_ink, "运行中")
        } else {
            (IconName::TriangleAlert, palette.status_warning, "已中断")
        }
    } else if is_error_result || card_status == Some(CardStatus::Error) {
        (IconName::CircleAlert, palette.status_danger, "执行失败")
    } else if card_status == Some(CardStatus::Degraded) {
        (IconName::TriangleAlert, palette.status_warning, "部分降级")
    } else {
        (IconName::CircleCheck, palette.status_success, "已完成")
    };

    let scope_opt = call_scope(tool_name, call_args);
    let summary_text = match scope_opt {
        Some(sc) => format!("{tool_name}({sc}) · {status_word}"),
        None => format!(
            "{tool_name} · {} · {status_word}",
            localized_normal_tool_title(tool_name)
        ),
    };

    let card_key = format!("tool-card-{call_id}");
    let raw_key = format!("tool-raw-{call_id}");

    let duration_badge = duration_ms.filter(|&ms| ms > 0).map(|ms| {
        apply_scale(div(), scale::CAPTION)
            .font_family(mono_family.clone())
            .text_color(palette.text_muted)
            .child(SharedString::from(format_duration_en_sec(ms)))
    });

    let toggle_hdr = Rc::clone(&on_toggle_card);
    let key_hdr = card_key.clone();
    let card_a11y_id = SharedString::from(format!("normal-tool-card-{call_id}"));
    let hdr_a11y_id = SharedString::from(format!("normal-tool-hdr-{call_id}"));
    let summary_label = SharedString::from(summary_text.clone());

    let (hdr_hovered, hdr_hs) =
        motion::PointerFlag::keyed(format!("hover-normal-tool-hdr-{call_id}"), window, cx);
    let hdr_hover_t = motion::animated_state_progress(
        format!("normal-tool-hdr-{call_id}"),
        hdr_hovered,
        window,
        cx,
    );
    let hdr_fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, hdr_hover_t);

    let status_icon_el = if is_running {
        motion::animated_spinner(
            format!("normal-tool-spin-{call_id}"),
            px(16.0),
            status_color,
            running_light_allowed,
            window,
            cx,
        )
    } else {
        Icon::new(status_icon)
            .size(px(16.0))
            .text_color(status_color)
            .into_any_element()
    };
    let stable_started_at = started_at.unwrap_or_else(|| {
        let start_state = window.use_keyed_state(
            SharedString::from(format!("normal-tool-start-{call_id}")),
            cx,
            |_, cx| cx.background_executor().now(),
        );
        *start_state.read(cx)
    });
    let summary_el = if is_running && running_light_allowed {
        crate::workbench::turn_segments::render_running_light_label_with_scale(
            &summary_text,
            true,
            stable_started_at,
            hdr_fg,
            palette.text_primary,
            scale::UI,
            window,
            cx,
        )
        .into_any_element()
    } else {
        div()
            .min_w_0()
            .truncate()
            .child(cjk_inline_label(summary_text))
            .into_any_element()
    };

    let header_row = apply_scale(div(), scale::UI)
        .id(hdr_a11y_id.clone())
        .test_support()
        .a11y_toggle_button(hdr_a11y_id, summary_label.clone(), is_expanded)
        .w_full()
        .h(height::COMPACT)
        .px(px(0.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(space::SM)
        .text_color(hdr_fg)
        .on_hover(move |active, w, cx| {
            if *active {
                motion::PointerFlag::enter(&hdr_hs, w, cx);
            } else {
                motion::PointerFlag::set(&hdr_hs, false, cx);
            }
        })
        .on_click(move |_, w, cx| (toggle_hdr)(key_hdr.clone(), w, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .min_w_0()
                .child(status_icon_el)
                .child(summary_el),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .flex_shrink_0()
                .children(duration_badge)
                .child(motion::animated_chevron(
                    format!("normal-card-{call_id}"),
                    is_expanded,
                    false,
                    px(16.0),
                    hdr_fg,
                    window,
                    cx,
                )),
        );

    let mut card_shell = div()
        .id(card_a11y_id.clone())
        .test_support()
        .a11y_region(card_a11y_id, summary_label)
        .w_full()
        .flex()
        .flex_col()
        .child(header_row);

    let call_capsule_str = format_call_capsule(tool_name, call_args);
    let label_col_px = super::aligned_label_col_px(
        card_view
            .into_iter()
            .flat_map(|view| view.blocks.iter())
            .flat_map(|block| match block {
                ToolBlock::Fields { rows, .. } => rows.as_slice(),
                _ => &[],
            }),
    );

    if let Some(animated_body) = motion::animated_collapse_with_exit(
        format!("normal-tool-body-{call_id}"),
        is_expanded,
        window,
        cx,
        |interactive, window, cx| {
            let call_capsule_copy_id = SharedString::from(format!("norm-cmd-call-{call_id}"));
            let call_copied = is_copied_fn(call_capsule_copy_id.as_ref());
            let call_capsule_for_copy = call_capsule_str.clone();
            let call_mark_cb = on_mark_copied.clone();
            let call_cid_click = call_capsule_copy_id.clone();
            let call_motion_id = call_capsule_copy_id.clone();
            let call_capsule_row = div()
                .id(SharedString::from(format!("normal-tool-capsule-{call_id}")))
                .test_support()
                .w_full()
                .flex()
                .items_center()
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .min_h(height::INLINE)
                        .pl(space::SM)
                        .pr(if interactive { space::XS } else { space::SM })
                        .py(px(2.0))
                        .rounded(radius::CONTROL)
                        .bg(palette.bg_surface)
                        .font_family(mono_family.clone())
                        .text_color(palette.text_secondary)
                        .max_w_full()
                        .flex()
                        .items_center()
                        .gap(space::XS)
                        .child(if interactive {
                            div()
                                .min_w_0()
                                .cursor_text()
                                .child(super::selectable_tool_text(
                                    format!("norm-capsule-text-{call_id}"),
                                    call_capsule_str,
                                    palette,
                                ))
                        } else {
                            div()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(call_capsule_str))
                        })
                        .children(interactive.then(|| {
                            div()
                                .id(call_capsule_copy_id.clone())
                                .test_support()
                                .a11y_button(call_capsule_copy_id, "复制调用命令")
                                .w(px(20.0))
                                .h(px(20.0))
                                .flex_shrink_0()
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(palette.bg_item_hover))
                                .on_click(cx.listener(move |view, _, w, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        call_capsule_for_copy.clone(),
                                    ));
                                    call_mark_cb(view, call_cid_click.clone(), w, cx);
                                }))
                                .child(motion::animated_copy_icon(
                                    call_motion_id,
                                    call_copied,
                                    px(12.0),
                                    if call_copied {
                                        palette.status_success
                                    } else {
                                        palette.text_muted
                                    },
                                    window,
                                    cx,
                                ))
                        })),
                );

            let mut right_col = div()
                .flex_1()
                .min_w_0()
                .pt(space::MICRO)
                .pb(space::MICRO)
                .flex()
                .flex_col()
                .gap(space::SM)
                .child(call_capsule_row);

            if let Some(card_view) = card_view {
                if interactive {
                    // For `read` with images, render image thumbnails FIRST, then path / text blocks
                    let mut ordered_blocks: Vec<&ToolBlock> =
                        Vec::with_capacity(card_view.blocks.len());
                    for blk in &card_view.blocks {
                        if matches!(blk, ToolBlock::Image { .. }) {
                            ordered_blocks.push(blk);
                        }
                    }
                    for blk in &card_view.blocks {
                        if !matches!(blk, ToolBlock::Image { .. }) {
                            ordered_blocks.push(blk);
                        }
                    }

                    for (blk_idx, block) in ordered_blocks.into_iter().enumerate() {
                        match block {
                            ToolBlock::Image {
                                mime_type, data, ..
                            } => {
                                if let Ok(bytes) =
                                    base64::engine::general_purpose::STANDARD.decode(data.trim())
                                    && !bytes.is_empty()
                                {
                                    let natural_dims = decode_image_dimensions(&bytes);
                                    let (fit_w, fit_h) = fit_tool_image_preview_size(natural_dims);
                                    let gpui_img = gpui_image_from_bytes(mime_type, bytes);
                                    let img_open = Arc::clone(&gpui_img);
                                    let lb_cb = Rc::clone(&on_open_lightbox);
                                    let read_img_id = SharedString::from(format!(
                                        "tool-read-img-{call_id}-{blk_idx}"
                                    ));
                                    right_col = right_col.child(
                                        div()
                                            .id(read_img_id.clone())
                                            .test_support()
                                            .a11y_button(read_img_id, "预览工具读取图片")
                                            .w(px(fit_w + 2.0))
                                            .h(px(fit_h + 2.0))
                                            .max_w_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(radius::CONTROL)
                                            .border_1()
                                            .border_color(palette.border_subtle)
                                            .bg(palette.bg_surface)
                                            .overflow_hidden()
                                            .on_click(move |_, w, cx| {
                                                let prior = w.focused(cx);
                                                (lb_cb)(
                                                    LightboxImageTarget {
                                                        title: SharedString::from("工具读取图片"),
                                                        dimensions: natural_dims,
                                                        image: Arc::clone(&img_open),
                                                        prior_focus: prior,
                                                        env_context: None,
                                                        draft_image_handle: None,
                                                        readonly_queue: None,
                                                    },
                                                    w,
                                                    cx,
                                                );
                                            })
                                            .child(
                                                img(ImageSource::Image(gpui_img))
                                                    .w(px(fit_w))
                                                    .h(px(fit_h))
                                                    .max_w_full()
                                                    .max_h(px(fit_h))
                                                    .object_fit(ObjectFit::ScaleDown),
                                            ),
                                    );
                                }
                            }
                            ToolBlock::Fields { title, rows, .. } => {
                                let mut group = div().w_full().flex().flex_col().gap(space::MICRO);
                                if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
                                    group = group.child(
                                        apply_scale(div(), scale::CAPTION_MEDIUM)
                                            .cursor_text()
                                            .text_color(palette.text_secondary)
                                            .child(super::selectable_tool_text(
                                                format!("norm-fields-title-{call_id}-{blk_idx}"),
                                                t.to_owned(),
                                                palette,
                                            )),
                                    );
                                }
                                for (row_idx, row) in rows.iter().enumerate() {
                                    group = group.child(render_aligned_field_row(
                                        row,
                                        label_col_px,
                                        mono_family.clone(),
                                        palette,
                                        Some(&format!("norm-field-{call_id}-{blk_idx}-{row_idx}")),
                                    ));
                                }
                                right_col = right_col.child(group);
                            }
                            ToolBlock::Listing { items, .. } => {
                                right_col = right_col.child(render_listing_table(
                                    items,
                                    mono_family.clone(),
                                    palette,
                                    Some(&format!("norm-list-{call_id}-{blk_idx}")),
                                ));
                            }
                            ToolBlock::Commands { items, .. } => {
                                right_col = right_col.child(render_inline_commands_list(
                                    call_id,
                                    blk_idx,
                                    items,
                                    mono_family.clone(),
                                    palette,
                                    is_copied_fn,
                                    on_mark_copied.clone(),
                                    window,
                                    cx,
                                ));
                            }
                            ToolBlock::Notice { text, status, .. } => {
                                let (icon, color) = match status {
                                    NoticeStatus::Danger => {
                                        (IconName::CircleAlert, palette.status_danger)
                                    }
                                    NoticeStatus::Warning => {
                                        (IconName::TriangleAlert, palette.status_warning)
                                    }
                                    NoticeStatus::Default => {
                                        (IconName::Info, palette.text_secondary)
                                    }
                                };
                                right_col =
                                    right_col.child(super::render_selectable_tool_notice_line(
                                        format!("norm-notice-{call_id}-{blk_idx}"),
                                        icon,
                                        color,
                                        text.clone(),
                                        palette,
                                    ));
                            }
                            ToolBlock::Text { text, .. } => {
                                let txt_copy_id = SharedString::from(format!(
                                    "norm-text-copy-{call_id}-{blk_idx}"
                                ));
                                let copied = is_copied_fn(txt_copy_id.as_ref());
                                let txt_owned = text.clone();
                                let cid_click = txt_copy_id.clone();
                                let mark_cb = on_mark_copied.clone();

                                // `VwO1J`: `p: 12px, r: 4px, bg: $bg-surface` + right `28×28px` copy button
                                right_col = right_col.child(
                                    div()
                                        .w_full()
                                        .p(space::MD)
                                        .rounded(radius::CONTROL)
                                        .bg(palette.bg_surface)
                                        .flex()
                                        .items_start()
                                        .justify_between()
                                        .gap(space::MD)
                                        .child(
                                            apply_scale(div(), scale::CAPTION)
                                                .flex_1()
                                                .min_w_0()
                                                .cursor_text()
                                                .font_family(mono_family.clone())
                                                .text_color(palette.text_secondary)
                                                .child(super::selectable_tool_text(
                                                    format!("norm-text-body-{call_id}-{blk_idx}"),
                                                    text.clone(),
                                                    palette,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id(txt_copy_id.clone())
                                                .test_support()
                                                .a11y_button(txt_copy_id, "复制输出内容")
                                                .w(height::COMPACT)
                                                .h(height::COMPACT)
                                                .flex_shrink_0()
                                                .rounded(radius::CONTROL)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .hover(|s| s.bg(palette.bg_item_hover))
                                                .on_click(cx.listener(move |view, _, w, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            txt_owned.clone(),
                                                        ),
                                                    );
                                                    mark_cb(view, cid_click.clone(), w, cx);
                                                }))
                                                .child(motion::animated_copy_icon(
                                                    SharedString::from(format!(
                                                        "normal-out-{call_id}-{blk_idx}"
                                                    )),
                                                    copied,
                                                    px(14.0),
                                                    if copied {
                                                        palette.status_success
                                                    } else {
                                                        palette.text_secondary
                                                    },
                                                    window,
                                                    cx,
                                                )),
                                        ),
                                );
                            }
                        }
                    }

                    if !card_view.raw.trim().is_empty() {
                        let toggle_raw = Rc::clone(&on_toggle_raw);
                        let rk = raw_key;
                        let raw_toggle_id =
                            SharedString::from(format!("normal-tool-raw-toggle-{call_id}"));
                        let mut raw_section =
                            div().w_full().flex().flex_col().gap(space::TIGHT).child(
                                apply_scale(div(), scale::CAPTION)
                                    .id(raw_toggle_id.clone())
                                    .test_support()
                                    .a11y_toggle_button(raw_toggle_id, "原始数据", is_raw_expanded)
                                    .w_full()
                                    .h(height::INLINE)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_color(palette.text_secondary)
                                    .hover(|s| s.text_color(palette.text_primary))
                                    .on_click(move |_, w, cx| (toggle_raw)(rk.clone(), w, cx))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(space::SM)
                                            .child(
                                                Icon::new(IconName::Braces)
                                                    .size(px(12.0))
                                                    .text_color(palette.text_secondary),
                                            )
                                            .child(cjk_inline_label("原始数据")),
                                    )
                                    .child(motion::animated_chevron(
                                        format!("normal-raw-{call_id}"),
                                        is_raw_expanded,
                                        false,
                                        px(12.0),
                                        palette.text_secondary,
                                        window,
                                        cx,
                                    )),
                            );

                        if let Some(raw_body) = motion::animated_collapse_with_exit(
                            format!("normal-raw-body-{call_id}"),
                            is_raw_expanded,
                            window,
                            cx,
                            |interactive, window, cx| {
                                if !interactive {
                                    return render_copyable_text_block_inert(
                                        card_view.raw.clone(),
                                        true,
                                        mono_family,
                                        palette,
                                    )
                                    .into_any_element();
                                }
                                let blk_id =
                                    SharedString::from(format!("tool-raw-block-{call_id}"));
                                let copied = is_copied_fn(blk_id.as_ref());
                                let mark_cb = on_mark_copied.clone();
                                render_copyable_text_block(
                                    blk_id,
                                    card_view.raw.clone(),
                                    true,
                                    mono_family,
                                    copied,
                                    palette,
                                    move |view, cid, w, cx| mark_cb(view, cid, w, cx),
                                    window,
                                    cx,
                                )
                                .into_any_element()
                            },
                        ) {
                            raw_section = raw_section.child(raw_body);
                        }

                        right_col = right_col.child(raw_section);
                    }
                } else {
                    right_col = append_normal_tool_card_inert_blocks(
                        right_col,
                        card_view,
                        label_col_px,
                        is_raw_expanded,
                        mono_family.clone(),
                        palette,
                    );
                }
            }

            let guide_rail = div()
                .w(px(16.0))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .pt(px(2.0))
                .pb(px(4.0))
                .child(
                    div()
                        .w(px(2.0))
                        .h_full()
                        .rounded(radius::FULL)
                        .bg(palette.border_subtle),
                );

            div()
                .w_full()
                .flex()
                .gap(space::SM)
                .child(guide_rail)
                .child(right_col)
                .into_any_element()
        },
    ) {
        card_shell = card_shell.child(animated_body);
    }

    card_shell.into_any_element()
}

fn append_normal_tool_card_inert_blocks(
    mut right_col: gpui::Div,
    card_view: &ToolCardView,
    label_col_px: f32,
    is_raw_expanded: bool,
    mono_family: SharedString,
    palette: &DesktopPalette,
) -> gpui::Div {
    // Match active-branch ordering: render image thumbnails first, then non-image blocks.
    let mut ordered_blocks: Vec<&ToolBlock> = Vec::with_capacity(card_view.blocks.len());
    for blk in &card_view.blocks {
        if matches!(blk, ToolBlock::Image { .. }) {
            ordered_blocks.push(blk);
        }
    }
    for blk in &card_view.blocks {
        if !matches!(blk, ToolBlock::Image { .. }) {
            ordered_blocks.push(blk);
        }
    }

    for block in ordered_blocks {
        match block {
            ToolBlock::Image {
                mime_type, data, ..
            } => {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim())
                    && !bytes.is_empty()
                {
                    let natural_dims = decode_image_dimensions(&bytes);
                    let (fit_w, fit_h) = fit_tool_image_preview_size(natural_dims);
                    let gpui_img = gpui_image_from_bytes(mime_type, bytes);
                    right_col = right_col.child(
                        div()
                            .w(px(fit_w + 2.0))
                            .h(px(fit_h + 2.0))
                            .max_w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::CONTROL)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .bg(palette.bg_surface)
                            .overflow_hidden()
                            .child(
                                img(ImageSource::Image(gpui_img))
                                    .w(px(fit_w))
                                    .h(px(fit_h))
                                    .max_w_full()
                                    .max_h(px(fit_h))
                                    .object_fit(ObjectFit::ScaleDown),
                            ),
                    );
                }
            }
            ToolBlock::Fields { title, rows, .. } => {
                let mut group = div().w_full().flex().flex_col().gap(space::MICRO);
                if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
                    group = group.child(
                        apply_scale(div(), scale::CAPTION_MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(SharedString::from(t.to_owned())),
                    );
                }
                for row in rows {
                    group = group.child(render_aligned_field_row(
                        row,
                        label_col_px,
                        mono_family.clone(),
                        palette,
                        None,
                    ));
                }
                right_col = right_col.child(group);
            }
            ToolBlock::Listing { items, .. } => {
                right_col = right_col.child(render_listing_table(
                    items,
                    mono_family.clone(),
                    palette,
                    None,
                ));
            }
            ToolBlock::Commands { items, .. } => {
                right_col = right_col.child(render_inline_commands_list_inert(
                    items,
                    mono_family.clone(),
                    palette,
                ));
            }
            ToolBlock::Notice { text, status, .. } => {
                let (icon, color) = match status {
                    NoticeStatus::Danger => (IconName::CircleAlert, palette.status_danger),
                    NoticeStatus::Warning => (IconName::TriangleAlert, palette.status_warning),
                    NoticeStatus::Default => (IconName::Info, palette.text_secondary),
                };
                right_col = right_col.child(super::render_tool_notice_line(
                    icon,
                    color,
                    text.clone(),
                    palette,
                ));
            }
            ToolBlock::Text { text, .. } => {
                right_col = right_col.child(render_copyable_text_block_inert(
                    text.clone(),
                    true,
                    mono_family.clone(),
                    palette,
                ));
            }
        }
    }

    if !card_view.raw.trim().is_empty() {
        let mut raw_section = div().w_full().flex().flex_col().gap(space::TIGHT).child(
            apply_scale(div(), scale::CAPTION)
                .w_full()
                .h(height::INLINE)
                .flex()
                .items_center()
                .justify_between()
                .text_color(palette.text_secondary)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::SM)
                        .child(
                            Icon::new(IconName::Braces)
                                .size(px(12.0))
                                .text_color(palette.text_secondary),
                        )
                        .child(cjk_inline_label("原始数据")),
                )
                .child(
                    Icon::new(if is_raw_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(px(12.0))
                    .text_color(palette.text_secondary),
                ),
        );
        if is_raw_expanded {
            raw_section = raw_section.child(render_copyable_text_block_inert(
                card_view.raw.clone(),
                true,
                mono_family,
                palette,
            ));
        }
        right_col = right_col.child(raw_section);
    }

    right_col
}

/// Visual-only inert clone of a normal tool card (preserving its expanded details when `is_expanded`
/// is true), used during the parent process drawer's `150ms` close animation so frame 1 never swaps content.
#[allow(clippy::too_many_arguments)]
pub fn render_normal_tool_row_inert(
    tool_name: &str,
    call_args: Option<&Value>,
    card_view: Option<&ToolCardView>,
    duration_ms: Option<u64>,
    has_result: bool,
    is_error_result: bool,
    live: bool,
    is_expanded: bool,
    is_raw_expanded: bool,
    mono_family: SharedString,
    palette: &DesktopPalette,
) -> gpui_kit::AnyElement {
    let (status_icon, status_color, status_word) = if !has_result {
        if live {
            (IconName::LoaderCircle, palette.accent_ink, "运行中")
        } else {
            (IconName::TriangleAlert, palette.status_warning, "已中断")
        }
    } else if is_error_result {
        (IconName::CircleAlert, palette.status_danger, "执行失败")
    } else {
        (IconName::CircleCheck, palette.status_success, "已完成")
    };

    let scope_opt = call_scope(tool_name, call_args);
    let summary_text = match scope_opt {
        Some(sc) => format!("{tool_name}({sc}) · {status_word}"),
        None => format!(
            "{tool_name} · {} · {status_word}",
            localized_normal_tool_title(tool_name)
        ),
    };

    let duration_badge = duration_ms.filter(|&ms| ms > 0).map(|ms| {
        apply_scale(div(), scale::CAPTION)
            .font_family(mono_family.clone())
            .text_color(palette.text_muted)
            .child(SharedString::from(format_duration_en_sec(ms)))
    });

    let header_row = apply_scale(div(), scale::UI)
        .w_full()
        .h(height::COMPACT)
        .px(px(0.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(space::SM)
        .text_color(palette.text_secondary)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .min_w_0()
                .child(
                    Icon::new(status_icon)
                        .size(px(16.0))
                        .text_color(status_color),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(cjk_inline_label(summary_text)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .flex_shrink_0()
                .children(duration_badge)
                .child(
                    Icon::new(if is_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
                ),
        );

    if !is_expanded {
        return header_row.into_any_element();
    }

    let call_capsule_str = format_call_capsule(tool_name, call_args);
    let label_col_px = super::aligned_label_col_px(
        card_view
            .into_iter()
            .flat_map(|view| view.blocks.iter())
            .flat_map(|block| match block {
                ToolBlock::Fields { rows, .. } => rows.as_slice(),
                _ => &[],
            }),
    );

    let call_capsule_row = div().w_full().flex().items_center().child(
        apply_scale(div(), scale::CAPTION)
            .h(height::INLINE)
            .px(space::SM)
            .rounded(radius::CONTROL)
            .bg(palette.bg_surface)
            .font_family(mono_family.clone())
            .text_color(palette.text_secondary)
            .max_w_full()
            .flex()
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(call_capsule_str)),
            ),
    );

    let mut right_col = div()
        .flex_1()
        .min_w_0()
        .pt(space::MICRO)
        .pb(space::MICRO)
        .flex()
        .flex_col()
        .gap(space::SM)
        .child(call_capsule_row);

    if let Some(view) = card_view {
        right_col = append_normal_tool_card_inert_blocks(
            right_col,
            view,
            label_col_px,
            is_raw_expanded,
            mono_family,
            palette,
        );
    }

    let guide_rail = div()
        .w(px(16.0))
        .flex_shrink_0()
        .flex()
        .justify_center()
        .pt(px(2.0))
        .pb(px(4.0))
        .child(
            div()
                .w(px(2.0))
                .h_full()
                .rounded(radius::FULL)
                .bg(palette.border_subtle),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(header_row)
        .child(
            div()
                .w_full()
                .flex()
                .gap(space::SM)
                .child(guide_rail)
                .child(right_col),
        )
        .into_any_element()
}

fn render_aligned_field_row(
    row: &FieldRow,
    label_col_px: f32,
    mono_family: SharedString,
    palette: &DesktopPalette,
    selectable_prefix: Option<&str>,
) -> impl IntoElement {
    let looks_numeric = row
        .value
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, 'C' | 'D' | 'E' | 'F' | '/' | '\\'));
    let mut val_div = apply_scale(div(), scale::CAPTION)
        .flex_1()
        .min_w_0()
        .text_color(palette.text_secondary);
    if looks_numeric {
        val_div = val_div.font_family(mono_family);
    }

    let label_div = apply_scale(div(), scale::CAPTION)
        .w(px(label_col_px))
        .flex_shrink_0()
        .text_color(palette.text_secondary);

    let (label_el, val_el) = if let Some(prefix) = selectable_prefix {
        (
            label_div.cursor_text().child(super::selectable_tool_text(
                format!("{prefix}-k"),
                row.label.clone(),
                palette,
            )),
            val_div.cursor_text().child(super::selectable_tool_text(
                format!("{prefix}-v"),
                row.value.clone(),
                palette,
            )),
        )
    } else {
        (
            label_div.child(cjk_inline_label(row.label.clone())),
            val_div.child(SharedString::from(row.value.clone())),
        )
    };

    div()
        .w_full()
        .min_h(px(18.0))
        .flex()
        .items_center()
        .gap(space::SM)
        .child(label_el)
        .child(val_el)
}

/// Frameless transparent aligned ranking/listing rows (`VM8ko` — no outer card border or surface background).
fn render_listing_table(
    items: &[ListingItem],
    mono_family: SharedString,
    palette: &DesktopPalette,
    selectable_prefix: Option<&str>,
) -> impl IntoElement {
    let mut table = div().w_full().flex().flex_col().gap(space::MICRO);

    for (idx, item) in items.iter().enumerate() {
        let mut metrics_parts: Vec<String> = Vec::with_capacity(item.metrics.len());
        for m in &item.metrics {
            if m.label.is_empty() || matches!(m.label.as_str(), "大小" | "占比") {
                metrics_parts.push(m.value.clone());
            } else {
                metrics_parts.push(format!("{} {}", m.label, m.value));
            }
        }
        let metrics_text = metrics_parts.join(" · ");

        let name_div = apply_scale(div(), scale::CAPTION)
            .w(px(160.0))
            .flex_shrink_0()
            .overflow_x_hidden()
            .whitespace_nowrap()
            .text_color(palette.text_secondary);
        let metrics_div = apply_scale(div(), scale::CAPTION)
            .flex_1()
            .min_w_0()
            .font_family(mono_family.clone())
            .text_color(palette.text_secondary);

        let (name_el, metrics_el) = if let Some(prefix) = selectable_prefix {
            (
                name_div.cursor_text().child(super::selectable_tool_text(
                    format!("{prefix}-name-{idx}"),
                    item.name.clone(),
                    palette,
                )),
                metrics_div.cursor_text().child(super::selectable_tool_text(
                    format!("{prefix}-metrics-{idx}"),
                    metrics_text,
                    palette,
                )),
            )
        } else {
            (
                name_div
                    .truncate()
                    .child(SharedString::from(item.name.clone())),
                metrics_div.child(SharedString::from(metrics_text)),
            )
        };

        table = table.child(
            div()
                .w_full()
                .min_h(px(18.0))
                .flex()
                .items_center()
                .gap(space::SM)
                .child(name_el)
                .child(metrics_el),
        );
    }

    table
}

#[allow(clippy::too_many_arguments)]
fn render_inline_commands_list<V: 'static>(
    call_id: &str,
    blk_idx: usize,
    items: &[CommandItem],
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let mut col = div().w_full().flex().flex_col().gap(space::XS);
    for (idx, cmd) in items.iter().enumerate() {
        let copy_id = SharedString::from(format!("norm-cmd-copy-{call_id}-{blk_idx}-{idx}"));
        let box_id = SharedString::from(format!("norm-cmd-box-{call_id}-{blk_idx}-{idx}"));
        let copied = is_copied_fn(copy_id.as_ref());
        let cmd_text = cmd.command.clone();
        let cid_click = copy_id.clone();
        let mark_cb = on_mark_copied.clone();

        col = col.child(
            div()
                .id(box_id)
                .min_h(height::FIELD)
                .pl(space::MD)
                .pr(space::XS)
                .py(space::XS)
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(if copied {
                    palette.status_success
                } else {
                    palette.border_subtle
                })
                .bg(palette.bg_surface)
                .hover(|s| s.border_color(palette.border_strong))
                .flex()
                .items_center()
                .justify_between()
                .gap(space::SM)
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .flex_1()
                        .min_w_0()
                        .cursor_text()
                        .font_family(mono_family.clone())
                        .text_color(palette.text_primary)
                        .child(super::selectable_tool_text(
                            format!("norm-cmd-text-{call_id}-{blk_idx}-{idx}"),
                            cmd.command.clone(),
                            palette,
                        )),
                )
                .child(
                    div()
                        .id(copy_id.clone())
                        .test_support()
                        .a11y_button(copy_id, "复制命令")
                        .w(height::CONTROL)
                        .h(height::CONTROL)
                        .flex_shrink_0()
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(palette.bg_item_hover))
                        .on_click(cx.listener(move |view, _, w, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd_text.clone()));
                            mark_cb(view, cid_click.clone(), w, cx);
                        }))
                        .child(motion::animated_copy_icon(
                            SharedString::from(format!("normal-cmd-{call_id}-{idx}")),
                            copied,
                            px(14.0),
                            if copied {
                                palette.status_success
                            } else {
                                palette.text_secondary
                            },
                            window,
                            cx,
                        )),
                ),
        );
    }
    col
}

fn render_inline_commands_list_inert(
    items: &[CommandItem],
    mono_family: SharedString,
    palette: &DesktopPalette,
) -> impl IntoElement {
    let mut col = div().w_full().flex().flex_col().gap(space::XS);
    for cmd in items {
        col = col.child(
            div()
                .h(height::FIELD)
                .pl(space::MD)
                .pr(space::XS)
                .rounded(radius::CONTROL)
                .border_1()
                .border_color(palette.border_subtle)
                .bg(palette.bg_surface)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::SM)
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono_family.clone())
                        .text_color(palette.text_primary)
                        .child(SharedString::from(cmd.command.clone())),
                )
                .child(
                    div()
                        .w(height::CONTROL)
                        .h(height::CONTROL)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Copy)
                                .size(px(14.0))
                                .text_color(palette.text_secondary),
                        ),
                ),
        );
    }
    col
}

#[cfg(test)]
mod tests {
    use super::fit_tool_image_preview_size;

    #[test]
    fn tool_image_preview_adapts_aspect_and_caps_at_five_body_lines() {
        // Square app icon (`256×256`) fits cleanly within `120px` (5 body lines).
        assert_eq!(
            fit_tool_image_preview_size(Some((256, 256))),
            (120.0, 120.0)
        );
        // Wide banner (`2000×447`) caps width at `420px` and scales height proportionally.
        assert_eq!(
            fit_tool_image_preview_size(Some((2000, 447))),
            (420.0, 94.0)
        );
        // Tall portrait (`600×1800`) caps height at `120px` and scales width proportionally.
        assert_eq!(
            fit_tool_image_preview_size(Some((600, 1800))),
            (40.0, 120.0)
        );
        // Small native image (`80×60`) stays at natural size without upscaling.
        assert_eq!(fit_tool_image_preview_size(Some((80, 60))), (80.0, 60.0));
        // Unknown or degenerate dimensions fall back to a `120×120` square cap.
        assert_eq!(fit_tool_image_preview_size(None), (120.0, 120.0));
        assert_eq!(fit_tool_image_preview_size(Some((0, 100))), (120.0, 120.0));
    }
}
