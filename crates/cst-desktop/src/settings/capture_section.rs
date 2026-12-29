use std::cell::RefCell;
use std::rc::Rc;

use cst_capture::{CaptureSettings, HotkeySpec, HotkeyStatus, QuickCaptureScope};
use cst_client::KeyboardFocusStyleDto;
use cst_image::{CompressionPreset, ImageFormat};
use gpui::{AnyElement, Bounds, Pixels};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::Icon;
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt, Window, div, px,
};
use serde_json::{Value, json};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdRailPlacement, render_gliding_dynamic_indicator,
};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, motion, radius, scale, space,
};

pub type CapturePatchFn = Rc<dyn Fn(Value, &mut Window, &mut App)>;
pub type CaptureRecordToggleFn = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;
pub type CaptureFormatMenuFn = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub type CaptureRetryFn = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct CaptureSectionKbdProps {
    pub tracker: KbdDynamicBoundsTracker,
    pub kbd_active: bool,
    pub format_menu_kbd_active: bool,
    pub format_menu_idx: usize,
    pub format_menu_tracker: KbdDynamicBoundsTracker,
    pub kbd_style: KeyboardFocusStyleDto,
}

fn format_hotkey_display(raw: &str) -> String {
    if matches!(HotkeySpec::parse(raw), Ok(HotkeySpec::DualCtrl)) {
        return "左 Ctrl + 右 Ctrl".to_owned();
    }
    raw.split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" + ")
}

fn format_label(fmt: ImageFormat) -> &'static str {
    match fmt {
        ImageFormat::Png => "PNG",
        ImageFormat::Webp => "WebP",
        ImageFormat::Jpeg => "JPEG",
    }
}

/// Renders the two hairline settings groups strictly matching `cst-pilot-desktop.pen` (`q4RVG` / `xvgAZ` / `kgnET`):
/// - 截图与热键（Switch 开关、点击录键胶囊 + 恢复默认、凹槽滑动分段选择器）
/// - 图像压缩（三态滑动分段 + 格式下拉菜单 + 平滑高度展开/收起 + Switch 导出同步压缩）
#[allow(clippy::too_many_arguments)]
pub fn render_capture_and_compression_sections(
    settings: &CaptureSettings,
    status: &HotkeyStatus,
    config_error: Option<&str>,
    load_error: Option<&str>,
    recording_field: Option<&'static str>,
    format_menu_open: bool,
    kbd: &CaptureSectionKbdProps,
    palette: &DesktopPalette,
    on_patch: CapturePatchFn,
    on_retry_load: CaptureRetryFn,
    on_toggle_record: CaptureRecordToggleFn,
    on_set_format_menu_open: CaptureFormatMenuFn,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let mono_family = SharedString::from(crate::theme::typography::MONO_FONT_FAMILY);
    let mut root = div().w_full().flex().flex_col();

    // ─── Group 1: 截图与热键 ─────────────────────────────────────────
    let mut g1 = div()
        .w_full()
        .flex()
        .flex_col()
        .child(section_heading("截图与热键", palette));

    if let Some(err_msg) = load_error {
        let cb_retry = Rc::clone(&on_retry_load);
        let tr_retry = kbd.tracker.clone();
        let mut retry_btn = apply_scale(div(), scale::UI_MEDIUM)
            .id("capture-retry-load-btn")
            .test_support()
            .a11y_button("capture-retry-load-btn", "重新读取截图设置")
            .h(px(28.0))
            .px(px(12.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.bg_surface)
            .text_color(palette.text_primary)
            .flex()
            .items_center()
            .on_prepaint(move |bounds, _, _| {
                tr_retry.set("capture-retry-load-btn", bounds);
            })
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, w, cx| {
                cb_retry(w, cx);
            })
            .child(cjk_inline_label("重试"));
        if !kbd.kbd_active {
            retry_btn = retry_btn.hover(|s| s.bg(palette.bg_item_hover));
        }
        g1 = g1.child(render_setting_row(
            "capture-row-load-error",
            "无法读取截图与压缩配置",
            Some((err_msg, true, true)),
            palette,
            retry_btn,
        ));
    }

    if let Some(err_msg) = config_error {
        let cb_reset = Rc::clone(&on_patch);
        let tr_corrupt = kbd.tracker.clone();
        let mut corrupt_btn = apply_scale(div(), scale::UI_MEDIUM)
            .id("capture-reset-corrupt-btn")
            .test_support()
            .a11y_button("capture-reset-corrupt-btn", "恢复默认配置")
            .h(px(28.0))
            .px(px(12.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.bg_surface)
            .text_color(palette.text_primary)
            .flex()
            .items_center()
            .on_prepaint(move |bounds, _, _| {
                tr_corrupt.set("capture-reset-corrupt-btn", bounds);
            })
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, w, cx| {
                cb_reset(json!({ "reset": true }), w, cx);
            })
            .child(cjk_inline_label("恢复默认"));
        if !kbd.kbd_active {
            corrupt_btn = corrupt_btn.hover(|s| s.bg(palette.bg_item_hover));
        }
        g1 = g1.child(render_setting_row(
            "capture-row-config-corrupt",
            "配置文件已损坏",
            Some((err_msg, true, true)),
            palette,
            corrupt_btn,
        ));
    }

    // Row 1: 全局截图快捷键 (Switch)
    let mut enable_desc = String::from("启动时生效，退出后自动释放");
    let mut enable_warn = false;
    if let Some(ref reason) = status.unavailable_reason {
        enable_desc = reason.clone();
        enable_warn = true;
    } else if !status.elevated {
        enable_desc = "当前以普通权限降级运行，仅支持捕获非管理员窗口".to_owned();
        enable_warn = true;
    }
    let cb_enable = Rc::clone(&on_patch);
    g1 = g1.child(render_setting_row(
        "capture-row-enabled",
        "全局截图快捷键",
        Some((&enable_desc, enable_warn, enable_warn)),
        palette,
        render_switch(
            "capture-enabled",
            "全局截图快捷键",
            settings.enabled,
            kbd.tracker.clone(),
            palette,
            move |next, w, cx| cb_enable(json!({ "enabled": next }), w, cx),
            window,
            cx,
        ),
    ));

    // Row 2: 框选截图 (Recordable kbd pill + 恢复默认, `xvgAZ`)
    let region_conflict_line = status.region_conflict.as_deref().map(|msg| {
        if msg.contains("更换") {
            msg.to_owned()
        } else {
            format!("{msg}，点击右侧更换")
        }
    });
    let region_sub: Option<(&str, bool, bool)> =
        region_conflict_line.as_deref().map(|s| (s, true, true));
    let region_is_custom = !settings.region_hotkey.trim().eq_ignore_ascii_case("F1");
    let cb_rec_region = Rc::clone(&on_toggle_record);
    let cb_reset_region = Rc::clone(&on_patch);
    g1 = g1.child(render_setting_row(
        "capture-row-region-hotkey",
        "框选截图",
        region_sub,
        palette,
        render_hotkey_recorder_control(
            "capture-region-hk",
            "框选截图热键",
            &settings.region_hotkey,
            recording_field == Some("regionHotkey"),
            region_is_custom,
            kbd.kbd_active,
            mono_family.clone(),
            kbd.tracker.clone(),
            palette,
            move |w, cx| cb_rec_region("regionHotkey", w, cx),
            move |w, cx| cb_reset_region(json!({ "regionHotkey": "F1" }), w, cx),
        ),
    ));

    // Row 3: 快速截图并收集环境 (Recordable kbd pill, `gGQ6C`)
    let quick_sub: (&str, bool, bool) = if let Some(msg) = status.quick_conflict.as_deref() {
        (msg, true, true)
    } else {
        ("直接截屏并粘贴到输入框，不打断当前操作", false, false)
    };
    let quick_is_custom = !matches!(
        HotkeySpec::parse(&settings.quick_hotkey),
        Ok(HotkeySpec::DualCtrl)
    );
    let cb_rec_quick = Rc::clone(&on_toggle_record);
    let cb_reset_quick = Rc::clone(&on_patch);
    g1 = g1.child(render_setting_row(
        "capture-row-quick-hotkey",
        "快速截图并收集环境",
        Some(quick_sub),
        palette,
        render_hotkey_recorder_control(
            "capture-quick-hk",
            "快速截图热键",
            &settings.quick_hotkey,
            recording_field == Some("quickHotkey"),
            quick_is_custom,
            kbd.kbd_active,
            mono_family.clone(),
            kbd.tracker.clone(),
            palette,
            move |w, cx| cb_rec_quick("quickHotkey", w, cx),
            move |w, cx| cb_reset_quick(json!({ "quickHotkey": "LCtrl+RCtrl" }), w, cx),
        ),
    ));

    // Row 4: 快速截图范围 (Recessed sliding Segmented Control)
    g1 = g1.child(render_setting_row(
        "capture-row-quick-scope",
        "快速截图范围",
        None,
        palette,
        render_segmented_control(
            "capture-quick-scope",
            &[
                ("cursorMonitor", "鼠标所在屏"),
                ("foregroundWindow", "当前窗口"),
            ],
            settings.quick_scope.as_str(),
            kbd.kbd_active,
            kbd.tracker.clone(),
            palette,
            Rc::clone(&on_patch),
            |v| json!({ "quickScope": v }),
            window,
            cx,
        ),
    ));

    // Row 5: 快速截图系统通知 (Switch)
    let cb_notify = Rc::clone(&on_patch);
    g1 = g1.child(render_setting_row(
        "capture-row-quick-notify",
        "快速截图系统通知",
        Some((
            "双 Ctrl 截图成功后弹出 Windows 通知，点击可切回应用",
            false,
            false,
        )),
        palette,
        render_switch(
            "capture-quick-notify",
            "快速截图系统通知",
            settings.quick_notify,
            kbd.tracker.clone(),
            palette,
            move |next, w, cx| cb_notify(json!({ "quickNotify": next }), w, cx),
            window,
            cx,
        ),
    ));

    // Row 6: 截图包含鼠标指针 (Switch)
    let cb_cursor = Rc::clone(&on_patch);
    g1 = g1.child(render_setting_row(
        "capture-row-cursor",
        "截图包含鼠标指针",
        None,
        palette,
        render_switch(
            "capture-include-cursor",
            "截图包含鼠标指针",
            settings.include_cursor,
            kbd.tracker.clone(),
            palette,
            move |next, w, cx| cb_cursor(json!({ "includeCursor": next }), w, cx),
            window,
            cx,
        ),
    ));

    // Row 6: 点击按钮截图时隐藏窗口 (Switch, desktop-only)
    let cb_hide = Rc::clone(&on_patch);
    g1 = g1.child(render_setting_row(
        "capture-row-hide-window",
        "点击按钮截图时隐藏窗口",
        None,
        palette,
        render_switch(
            "capture-hide-window",
            "点击按钮截图时隐藏窗口",
            settings.hide_window_on_button,
            kbd.tracker.clone(),
            palette,
            move |next, w, cx| cb_hide(json!({ "hideWindowOnButton": next }), w, cx),
            window,
            cx,
        ),
    ));

    root = root.child(g1);

    // ─── Group 2: 图像压缩 ──────────────────────────────────────────
    let comp = &settings.compression;
    let mut g2 = div()
        .w_full()
        .pt(px(40.0))
        .flex()
        .flex_col()
        .child(section_heading("图像压缩", palette));

    // Row 1: 图像质量 (Recessed sliding Segmented Control: 低 / 中 / 高 / 无损)
    let on_patch_preset = Rc::clone(&on_patch);
    let close_menu_on_lossless = Rc::clone(&on_set_format_menu_open);
    let preset_patch_cb: CapturePatchFn = Rc::new(move |val, w, cx| {
        if val
            .get("compression")
            .and_then(|c| c.get("preset"))
            .and_then(Value::as_str)
            == Some("lossless")
        {
            close_menu_on_lossless(false, w, cx);
        }
        on_patch_preset(val, w, cx);
    });
    g2 = g2.child(render_setting_row(
        "capture-row-preset",
        "图像质量",
        None,
        palette,
        render_segmented_control(
            "capture-preset",
            &[
                ("low", "低"),
                ("medium", "中"),
                ("high", "高"),
                ("lossless", "无损"),
            ],
            match comp.preset {
                CompressionPreset::Low => "low",
                CompressionPreset::Medium => "medium",
                CompressionPreset::High => "high",
                CompressionPreset::Lossless => "lossless",
            },
            kbd.kbd_active,
            kbd.tracker.clone(),
            palette,
            preset_patch_cb,
            |v| json!({ "compression": { "preset": v } }),
            window,
            cx,
        ),
    ));

    // Rows 2–3: 图片格式 + 最大边长（无损时自动隐藏，带可打断出入场高度与透明度动效）
    let show_lossy_options = comp.preset != CompressionPreset::Lossless;
    let comp_format = comp.format;
    let max_edge_str = match comp.max_edge_px {
        1280 => "1280",
        1920 => "1920",
        _ => "2560",
    };
    let on_patch_lossy = Rc::clone(&on_patch);
    let on_menu_lossy = Rc::clone(&on_set_format_menu_open);
    let pal_lossy = *palette;
    let tr_lossy = kbd.tracker.clone();
    let lossy_kbd_active = kbd.kbd_active;
    let tr_fmt_menu = kbd.format_menu_tracker.clone();
    let fmt_kbd_active = kbd.format_menu_kbd_active;
    let fmt_menu_idx = kbd.format_menu_idx;
    let fmt_kbd_style = kbd.kbd_style;
    if let Some(lossy_rows) = motion::animated_collapse_with_exit(
        "capture-lossy-options-collapse",
        show_lossy_options,
        window,
        cx,
        move |interactive, window, cx| {
            let fmt_row = render_setting_row(
                "capture-row-format",
                "图片格式",
                None,
                &pal_lossy,
                render_format_dropdown(
                    comp_format,
                    interactive && format_menu_open,
                    lossy_kbd_active,
                    tr_lossy.clone(),
                    fmt_kbd_active,
                    fmt_menu_idx,
                    tr_fmt_menu.clone(),
                    fmt_kbd_style,
                    &pal_lossy,
                    Rc::clone(&on_patch_lossy),
                    on_menu_lossy,
                    window,
                    cx,
                )
                .into_any_element(),
            )
            .into_any_element();
            let edge_row = render_setting_row(
                "capture-row-max-edge",
                "最大边长",
                None,
                &pal_lossy,
                render_segmented_control(
                    "capture-max-edge",
                    &[
                        ("2560", "2K (2560)"),
                        ("1920", "1920 px"),
                        ("1280", "1280 px"),
                    ],
                    max_edge_str,
                    lossy_kbd_active,
                    tr_lossy.clone(),
                    &pal_lossy,
                    on_patch_lossy,
                    |v| {
                        let n: u32 = v.parse().unwrap_or(2560);
                        json!({ "compression": { "maxEdgePx": n } })
                    },
                    window,
                    cx,
                ),
            );
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(fmt_row)
                .child(edge_row)
                .into_any_element()
        },
    ) {
        g2 = g2.child(lossy_rows);
    }

    // Row 4: 会话导出同步压缩 (Switch)
    let cb_export = Rc::clone(&on_patch);
    g2 = g2.child(render_setting_row(
        "capture-row-export-compress",
        "会话导出同步压缩",
        Some(("开启后，导出会话图片默认采用此处图像质量", false, false)),
        palette,
        render_switch(
            "capture-export-compress",
            "会话导出同步压缩",
            settings.export_compress_enabled,
            kbd.tracker.clone(),
            palette,
            move |next, w, cx| cb_export(json!({ "exportCompressEnabled": next }), w, cx),
            window,
            cx,
        ),
    ));

    root = root.child(g2);

    // Ensure scope variant helper stays referenced for exhaustiveness clarity
    let _ = QuickCaptureScope::CursorMonitor;

    root
}

fn section_heading(title: &'static str, palette: &DesktopPalette) -> impl IntoElement {
    apply_scale(div(), scale::BODY_SEMIBOLD)
        .w_full()
        .pb(space::SM)
        .text_color(palette.text_primary)
        .child(cjk_inline_label(title))
}

fn render_setting_row(
    id: &'static str,
    title: &'static str,
    desc: Option<(&str, bool, bool)>,
    palette: &DesktopPalette,
    right: impl IntoElement,
) -> impl IntoElement {
    let mut left = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            apply_scale(div(), scale::UI)
                .text_color(palette.text_primary)
                .child(cjk_inline_label(title)),
        );
    if let Some((d, is_warn, show_icon)) = desc {
        let mut sub = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_color(if is_warn {
                palette.status_warning
            } else {
                palette.text_secondary
            });
        if show_icon {
            sub = sub.child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(12.0))
                    .text_color(palette.status_warning),
            );
        }
        sub = sub.child(
            apply_scale(div(), scale::CAPTION)
                .text_color(if is_warn {
                    palette.status_warning
                } else {
                    palette.text_secondary
                })
                .child(SharedString::from(d.to_owned())),
        );
        left = left.child(sub);
    }

    div()
        .id(id)
        .w_full()
        .min_h(px(54.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::LG)
        .child(left)
        .child(div().flex_shrink_0().child(right))
}

/// Apple-fluid pill Switch (`cst-pilot-desktop.pen` `DYuTj` / `JR7pn`: `36×20`, `2px` pad, `16×16` white knob,
/// interruptible `240ms ease_in_out` thumb slide + smooth track fill interpolation).
#[allow(clippy::too_many_arguments)]
fn render_switch(
    id: &'static str,
    label: &'static str,
    checked: bool,
    tracker: KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let t = transition(
        SharedString::from(format!("switch-t-{id}")),
        if checked { 1.0_f32 } else { 0.0_f32 },
        Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
        window,
        cx,
    )
    .clamp(0.0, 1.0);
    let track_bg = motion::lerp_hsla(palette.bg_track_recess, palette.accent_solid, t);
    let track_border = motion::lerp_hsla(palette.border_subtle, palette.accent_solid, t);
    let knob_x = motion::snap_device_px(16.0 * t, window.scale_factor());

    div()
        .id(id)
        .test_support()
        .a11y_checkbox(id, label, checked)
        .relative()
        .w(px(36.0))
        .h(px(20.0))
        .p(px(1.0))
        .rounded(radius::FULL)
        .bg(track_bg)
        .border_1()
        .border_color(track_border)
        .flex()
        .items_center()
        .on_prepaint(move |bounds, _, _| {
            tracker.set(id, bounds);
        })
        .on_click(move |_, w, cx| {
            on_toggle(!checked, w, cx);
        })
        .child(
            div()
                .relative()
                .left(px(knob_x))
                .w(px(16.0))
                .h(px(16.0))
                .rounded(radius::FULL)
                .bg(palette.text_on_accent)
                .shadow(palette.craft_lift_shadows()),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_hotkey_recorder_control(
    id_prefix: &'static str,
    a11y_label: &'static str,
    current_hotkey: &str,
    recording: bool,
    show_reset: bool,
    kbd_active: bool,
    _mono_family: SharedString,
    tracker: KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    on_toggle_record: impl Fn(&mut Window, &mut App) + 'static,
    on_reset: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let display = if recording {
        "按下组合键…（Esc 取消）".to_owned()
    } else {
        format_hotkey_display(current_hotkey)
    };
    let rec_id = SharedString::from(format!("{id_prefix}-record"));
    let tr_rec = tracker.clone();
    let rec_key = rec_id.clone();
    let mut rec_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
        .id(rec_id.clone())
        .test_support()
        .a11y_button(
            rec_id,
            if recording {
                "取消快捷键录制"
            } else {
                a11y_label
            },
        )
        .h(px(28.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(if recording {
            palette.accent_ink
        } else {
            palette.border_subtle
        })
        .bg(if recording {
            palette.accent_subtle
        } else {
            palette.bg_surface
        })
        .text_color(if recording {
            palette.accent_ink
        } else {
            palette.text_primary
        })
        .flex()
        .items_center()
        .on_prepaint(move |bounds, _, _| {
            tr_rec.set(rec_key.clone(), bounds);
        })
        .active(|s| s.bg(palette.bg_active_press))
        .on_click(move |_, w, cx| on_toggle_record(w, cx))
        .child(SharedString::from(display));
    if !kbd_active {
        rec_btn = rec_btn.hover(|s| {
            s.border_color(palette.border_strong)
                .bg(palette.bg_item_hover)
        });
    }
    let mut row = div().flex().items_center().gap(px(8.0)).child(rec_btn);

    if show_reset {
        let reset_id = SharedString::from(format!("{id_prefix}-reset"));
        let reset_key = reset_id.clone();
        let mut reset_btn = apply_scale(div(), scale::CAPTION)
            .id(reset_id.clone())
            .test_support()
            .a11y_button(reset_id, "恢复默认快捷键")
            .h(px(28.0))
            .px(px(6.0))
            .rounded(radius::CONTROL)
            .text_color(palette.text_secondary)
            .flex()
            .items_center()
            .on_prepaint(move |bounds, _, _| {
                tracker.set(reset_key.clone(), bounds);
            })
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, w, cx| on_reset(w, cx))
            .child(cjk_inline_label("恢复默认"));
        if !kbd_active {
            reset_btn =
                reset_btn.hover(|s| s.bg(palette.bg_item_hover).text_color(palette.text_primary));
        }
        row = row.child(reset_btn);
    }
    row
}

#[derive(Clone, Default)]
struct SegBoundsCache {
    container_left: f32,
    items: Vec<(f32, f32)>,
}

/// Recessed Segmented Control with Apple-style interruptible sliding pill (`240ms ease_in_out`,
/// `cst-pilot-desktop.pen` `xvgAZ` & `design/storybook.html` `segPill`).
#[allow(clippy::too_many_arguments)]
fn render_segmented_control(
    prefix: &'static str,
    options: &[(&str, &str)],
    current: &str,
    kbd_active: bool,
    tracker: KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    on_patch: CapturePatchFn,
    build_patch: impl Fn(&str) -> Value + Copy + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let selected_idx = options.iter().position(|(v, _)| *v == current).unwrap_or(0);
    let cache = window.use_keyed_state(
        SharedString::from(format!("seg-bounds-{prefix}")),
        cx,
        |_, _| {
            Rc::new(RefCell::new(SegBoundsCache {
                container_left: 0.0,
                items: vec![(0.0, 0.0); options.len()],
            }))
        },
    );
    let cache_rc = cache.read(cx).clone();
    let snap = cache_rc.borrow().clone();
    let (raw_left, raw_w) = snap.items.get(selected_idx).copied().unwrap_or((0.0, 0.0));
    let has_measured = raw_w > 1.0;

    let pill_x = if has_measured {
        motion::snap_device_px(
            transition(
                SharedString::from(format!("seg-pill-x-{prefix}")),
                (raw_left - snap.container_left).max(0.0),
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            window.scale_factor(),
        )
    } else {
        0.0
    };
    let pill_w = if has_measured {
        motion::snap_device_px(
            transition(
                SharedString::from(format!("seg-pill-w-{prefix}")),
                raw_w,
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            window.scale_factor(),
        )
    } else {
        0.0
    };

    let cache_container = Rc::clone(&cache_rc);
    let mut track = div()
        .id(SharedString::from(format!("seg-track-{prefix}")))
        .relative()
        .p(px(2.0))
        .rounded(px(6.0))
        .bg(palette.bg_track_recess)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .gap(px(2.0))
        .on_prepaint(move |bounds: Bounds<Pixels>, window, _| {
            let left = f32::from(bounds.origin.x);
            let mut c = cache_container.borrow_mut();
            if (c.container_left - left).abs() > 0.5 {
                c.container_left = left;
                window.refresh();
            }
        });

    if has_measured && pill_w > 1.0 {
        track = track.child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(pill_x))
                .w(px(pill_w))
                .h(px(24.0))
                .rounded(radius::CONTROL)
                .bg(palette.bg_elevated)
                .border_1()
                .border_color(palette.border_subtle)
                .shadow(palette.craft_lift_shadows()),
        );
    }

    for (idx, &(val, label)) in options.iter().enumerate() {
        let selected = idx == selected_idx;
        let cb = Rc::clone(&on_patch);
        let val_owned = val.to_owned();
        let btn_id = SharedString::from(format!("{prefix}-{val}"));
        let label_owned = label.to_owned();
        let cache_item = Rc::clone(&cache_rc);
        let tr_item = tracker.clone();
        let key_item = btn_id.clone();
        let mut btn = apply_scale(
            div(),
            if selected {
                scale::CAPTION_MEDIUM
            } else {
                scale::CAPTION
            },
        )
        .id(btn_id.clone())
        .test_support()
        .a11y_button(btn_id, label_owned)
        .relative()
        .h(px(24.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .bg(if selected && !has_measured {
            palette.bg_elevated
        } else {
            gpui::transparent_black()
        })
        .text_color(if selected {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .flex()
        .items_center()
        .on_prepaint(move |bounds: Bounds<Pixels>, window, _| {
            tr_item.set(key_item.clone(), bounds);
            let left = f32::from(bounds.origin.x);
            let width = f32::from(bounds.size.width);
            let mut c = cache_item.borrow_mut();
            let changed = c
                .items
                .get(idx)
                .is_none_or(|&(l, w)| (l - left).abs() > 0.5 || (w - width).abs() > 0.5);
            if changed {
                if idx >= c.items.len() {
                    c.items.resize(idx + 1, (0.0, 0.0));
                }
                c.items[idx] = (left, width);
                window.refresh();
            }
        })
        .on_click(move |_, w, cx| {
            if !selected {
                cb(build_patch(&val_owned), w, cx);
            }
        })
        .child(cjk_inline_label(label));
        if !kbd_active && !selected {
            let hover_fg = palette.text_primary;
            btn = btn.hover(move |s| s.text_color(hover_fg));
        }
        track = track.child(btn);
    }
    track.into_any_element()
}

/// Image format dropdown (`cst-pilot-desktop.pen` `xvgAZ` / `TPqR3`: `PNG ⌄` + animated chevron + popover menu).
#[allow(clippy::too_many_arguments)]
fn render_format_dropdown(
    current: ImageFormat,
    is_open: bool,
    kbd_active: bool,
    tracker: KbdDynamicBoundsTracker,
    menu_kbd_active: bool,
    menu_idx: usize,
    menu_tracker: KbdDynamicBoundsTracker,
    kbd_style: KeyboardFocusStyleDto,
    palette: &DesktopPalette,
    on_patch: CapturePatchFn,
    on_set_open: CaptureFormatMenuFn,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    menu_tracker.clear();
    let pop_p = motion::surface_presence(
        "capture-format-popover-p",
        is_open,
        motion::POPOVER_OPEN,
        window,
        cx,
    );

    let toggle_open = Rc::clone(&on_set_open);
    let chev = motion::animated_chevron(
        "capture-format-chev",
        is_open,
        true,
        px(12.0),
        palette.text_secondary,
        window,
        cx,
    );

    let mut trigger = apply_scale(div(), scale::CAPTION_MEDIUM)
        .id("capture-format-trigger")
        .test_support()
        .a11y_button(
            "capture-format-trigger",
            format!("图片格式：{}", format_label(current)),
        )
        .h(px(28.0))
        .min_w(px(76.0))
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(if is_open {
            palette.border_focus
        } else {
            palette.border_subtle
        })
        .bg(palette.bg_workspace)
        .text_color(palette.text_primary)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .on_prepaint(move |bounds, _, _| {
            tracker.set("capture-format-trigger", bounds);
        })
        .active(|s| s.bg(palette.bg_active_press))
        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            toggle_open(!is_open, w, cx);
        })
        .child(cjk_inline_label(format_label(current)))
        .child(chev);
    if !kbd_active {
        trigger = trigger.hover(|s| s.bg(palette.bg_item_hover));
    }

    let mut wrap = div().relative().child(trigger);

    if pop_p > 0.01 {
        let transparency_enabled = DesktopThemeGlobal::current(cx).transparency_enabled;
        let mut menu = render_frosted_surface(
            "capture-format-menu",
            FrostedGlassSpec::popover(palette).with_opacity(pop_p),
            palette.bg_glass,
            transparency_enabled,
            window.scale_factor(),
        )
        .occlude()
        .w(px(156.0))
        .p(px(4.0))
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .flex_col()
        .gap(px(2.0))
        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());

        const FORMAT_ITEMS: [(&str, ImageFormat, &str); 3] = [
            ("png", ImageFormat::Png, "PNG"),
            ("webp", ImageFormat::Webp, "WebP"),
            ("jpeg", ImageFormat::Jpeg, "JPEG"),
        ];
        for (idx, (val, fmt, label)) in FORMAT_ITEMS.iter().enumerate() {
            let selected = current == *fmt;
            let cb = Rc::clone(&on_patch);
            let close_cb = Rc::clone(&on_set_open);
            let item_id = SharedString::from(format!("capture-format-{val}"));
            let tr_opt = menu_tracker.clone();
            let key_opt = item_id.clone();
            let mut row = apply_scale(div(), scale::CAPTION)
                .id(item_id.clone())
                .test_support()
                .a11y_button(item_id, *label)
                .h(px(28.0))
                .px(px(8.0))
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .justify_between()
                .text_color(palette.text_primary)
                .bg(if selected {
                    palette.bg_item_active
                } else {
                    gpui::transparent_black()
                })
                .on_prepaint(move |bounds, _, _| {
                    tr_opt.set(key_opt.clone(), bounds);
                })
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    close_cb(false, w, cx);
                    if !selected {
                        cb(json!({ "compression": { "format": *val } }), w, cx);
                    }
                })
                .child(cjk_inline_label(*label));

            if !menu_kbd_active {
                row = row.hover(|s| s.bg(palette.bg_item_hover));
            }

            if selected {
                row = row.child(
                    Icon::new(IconName::Check)
                        .size(px(13.0))
                        .text_color(palette.accent_ink),
                );
            }
            menu = menu.child(row);
            let _ = idx;
        }

        let menu_spec = (is_open && menu_kbd_active).then(|| {
            let clamped = menu_idx.min(FORMAT_ITEMS.len() - 1);
            KbdDynamicSpec::control(
                format!("capture-format-{}", FORMAT_ITEMS[clamped].0),
                KbdRailPlacement::LeftInside,
            )
            .with_radius(6.0)
        });
        menu = menu.child(render_gliding_dynamic_indicator(
            "capture-format-menu-kbd",
            kbd_style,
            menu_spec,
            menu_tracker,
            palette,
            window,
            cx,
        ));

        let pop_el = motion::apply_popover_motion(
            menu,
            pop_p,
            -6.0,
            window.scale_factor(),
            Vec::new(),
        );
        wrap = wrap.child(
            gpui::deferred(div().absolute().top(px(32.0)).right_0().child(pop_el))
                .with_priority(20),
        );
    }

    wrap
}
