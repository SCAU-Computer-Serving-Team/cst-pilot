use std::rc::Rc;

use cst_capture::{CaptureSettings, HotkeySpec, HotkeyStatus};
use gpui::{FocusHandle, KeyDownEvent};
use gpui_kit::base::ElementExt as _;
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdRailPlacement, render_gliding_dynamic_indicator,
};
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, radius, render_kbd_zcgs3, scale, space,
};

pub type ShortcutsKeyDownFn = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;
pub type HotkeyRecordFn = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;
pub type HotkeyResetFn = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutsTarget {
    ResetDefaults,
    RegionHotkey,
    QuickHotkey,
}

impl ShortcutsTarget {
    pub fn track_key(self) -> &'static str {
        match self {
            Self::ResetDefaults => "shortcuts-reset",
            Self::RegionHotkey => "shortcuts-region",
            Self::QuickHotkey => "shortcuts-quick",
        }
    }
}

pub fn shortcuts_is_custom(settings: &CaptureSettings) -> bool {
    settings.region_hotkey != "F1"
        || !matches!(
            HotkeySpec::parse(&settings.quick_hotkey),
            Ok(HotkeySpec::DualCtrl)
        )
}

pub fn shortcuts_targets(settings: &CaptureSettings) -> Vec<ShortcutsTarget> {
    let mut out = Vec::with_capacity(3);
    if shortcuts_is_custom(settings) {
        out.push(ShortcutsTarget::ResetDefaults);
    }
    out.push(ShortcutsTarget::RegionHotkey);
    out.push(ShortcutsTarget::QuickHotkey);
    out
}

pub struct ShortcutsCaptureProps<'a> {
    pub settings: &'a CaptureSettings,
    pub status: &'a HotkeyStatus,
    pub recording_field: Option<&'static str>,
    pub on_toggle_record: HotkeyRecordFn,
    pub on_reset_defaults: HotkeyResetFn,
    pub tracker: KbdDynamicBoundsTracker,
    pub active_target: Option<ShortcutsTarget>,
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

#[allow(clippy::too_many_arguments)]
pub fn render_shortcuts_tab(
    capture: ShortcutsCaptureProps<'_>,
    voice_hotkey_label: &str,
    mono_family: SharedString,
    palette: &DesktopPalette,
    focus_handle: &FocusHandle,
    kbd_focused: bool,
    kbd_style: cst_client::KeyboardFocusStyleDto,
    on_key_down: ShortcutsKeyDownFn,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let global_shortcuts = [
        ("Ctrl + P", "打开命令面板与常见导航操作"),
        ("Ctrl + O", "快速打开指定会话与近期导出"),
        ("Ctrl + N", "新建对话并返回欢迎主页"),
        ("Ctrl + B", "展开或收起左侧会话导航栏"),
        ("Ctrl + ,", "打开设置页面"),
        ("Ctrl + J", "聚焦当前页面或弹窗的输入框"),
    ];

    let chat_shortcuts = [
        ("Enter", "发送当前消息（中文输入法候选态下仅选词）"),
        ("Shift + Enter", "在聊天输入框中换行"),
        (
            voice_hotkey_label,
            "语音输入转写（仅窗口聚焦且当前页面存在输入框时触发）",
        ),
        ("Alt + M", "打开模型与思考强度选择器"),
        ("行首 /", "唤出斜杠命令与诊断技能补全面板"),
        ("@", "检索当前会话工作目录文件并附加引用"),
        ("Tab", "补全打开时接受候选项；补全关闭时移出输入焦点"),
        ("↑ ↓ ← →", "方向键浏览列表与按钮；输入框首末行跳至起止"),
        ("Ctrl + V", "粘贴剪贴板截图或文本"),
        ("Esc", "逐级关闭浮层与补全、停止当前生成或退出输入态"),
    ];

    let pref_shortcuts = [("Alt + ↑ / ↓", "上下移动已启用模型或排队消息顺序")];

    let tracker = capture.tracker.clone();
    tracker.clear();
    let active_spec = kbd_focused
        .then_some(capture.active_target)
        .flatten()
        .map(|target| KbdDynamicSpec::control(target.track_key(), KbdRailPlacement::LeftOutside));

    let capture_section =
        render_capture_shortcuts_group(capture, kbd_focused, mono_family.clone(), palette);

    div()
        .id("settings-shortcuts-tab")
        .test_support()
        .a11y_region("settings-shortcuts-tab", "快捷键列表")
        .relative()
        .track_focus(focus_handle)
        .on_key_down(move |ev, w, cx| (on_key_down)(ev, w, cx))
        .w_full()
        .flex()
        .flex_col()
        .gap(px(32.0))
        .child(capture_section)
        .child(shortcut_group_list(
            "全局与窗口",
            &global_shortcuts,
            mono_family.clone(),
            palette,
        ))
        .child(shortcut_group_list(
            "对话与输入",
            &chat_shortcuts,
            mono_family.clone(),
            palette,
        ))
        .child(shortcut_group_list(
            "列表与排序",
            &pref_shortcuts,
            mono_family,
            palette,
        ))
        .child(render_gliding_dynamic_indicator(
            "settings-shortcuts-kbd-ind",
            kbd_style,
            active_spec,
            tracker,
            palette,
            window,
            cx,
        ))
}

fn render_capture_shortcuts_group(
    props: ShortcutsCaptureProps<'_>,
    kbd_focused: bool,
    _mono_family: SharedString,
    palette: &DesktopPalette,
) -> impl IntoElement {
    let on_reset = props.on_reset_defaults;
    let is_custom = shortcuts_is_custom(props.settings);
    let tracker = props.tracker;
    let status_note = props.status.unavailable_reason.clone().or_else(|| {
        (!props.status.elevated)
            .then(|| "当前以普通权限降级运行，仅支持捕获非管理员窗口".to_owned())
    });

    let rows: [(
        &'static str,
        &'static str,
        &str,
        Option<&str>,
        ShortcutsTarget,
    ); 2] = [
        (
            "regionHotkey",
            "全局框选截图与轻量标注（复制至剪贴板）",
            &props.settings.region_hotkey,
            props.status.region_conflict.as_deref(),
            ShortcutsTarget::RegionHotkey,
        ),
        (
            "quickHotkey",
            "全局快速截图并收集环境信息，写入输入框或悬浮窗",
            &props.settings.quick_hotkey,
            props.status.quick_conflict.as_deref(),
            ShortcutsTarget::QuickHotkey,
        ),
    ];

    let mut table = div().w_full().flex().flex_col();
    for (field, desc, current_key, conflict, target) in rows {
        let recording = props.recording_field == Some(field);
        let on_record = Rc::clone(&props.on_toggle_record);
        let tr = tracker.clone();
        let display_key = if recording {
            "按下组合键…（Esc 取消）".to_owned()
        } else {
            format_hotkey_display(current_key)
        };
        let row_id = SharedString::from(format!("shortcut-capture-{field}"));

        let mut left = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                apply_scale(div(), scale::BODY)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label(desc)),
            );
        if let Some(msg) = conflict {
            left = left.child(
                apply_scale(div(), scale::CAPTION)
                    .text_color(palette.status_danger)
                    .child(SharedString::from(msg.to_owned())),
            );
        } else if !props.settings.enabled {
            left = left.child(
                apply_scale(div(), scale::CAPTION)
                    .text_color(palette.text_muted)
                    .child(cjk_inline_label("全局热键已在截图设置中关闭")),
            );
        }

        let mut badge = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id(row_id)
            .test_support()
            .a11y_button(
                if field == "regionHotkey" {
                    "shortcut-record-region"
                } else {
                    "shortcut-record-quick"
                },
                if recording {
                    "取消快捷键录制"
                } else {
                    "点击修改快捷键"
                },
            )
            .flex_shrink_0()
            .h(px(28.0))
            .px(px(10.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if recording {
                palette.accent_solid
            } else {
                palette.border_subtle
            })
            .bg(if recording {
                palette.bg_item_active
            } else {
                palette.bg_surface
            })
            .flex()
            .items_center()
            .justify_center()
            .text_color(if recording {
                palette.accent_solid
            } else {
                palette.text_primary
            })
            .on_click(move |_, w, cx| {
                on_record(field, w, cx);
            })
            .child(SharedString::from(display_key));
        if !kbd_focused {
            badge = badge.hover(|s| {
                s.border_color(palette.border_strong)
                    .bg(palette.bg_item_hover)
            });
        }
        let badge = badge.on_prepaint(move |bounds, _, _| tr.set(target.track_key(), bounds));

        table = table.child(
            div()
                .w_full()
                .min_h(px(52.0))
                .py(px(8.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::LG)
                .child(left)
                .child(badge),
        );
    }

    let mut header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(space::MD)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::SM)
                .child(
                    apply_scale(div(), scale::BODY_SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("全局截图")),
                )
                .child(
                    apply_scale(div(), scale::CAPTION)
                        .text_color(palette.text_muted)
                        .child(cjk_inline_label("点击右侧按键可重新录制")),
                ),
        );
    if is_custom {
        let tr_reset = tracker.clone();
        let mut reset_btn = apply_scale(div(), scale::CAPTION_MEDIUM)
            .id("shortcuts-capture-reset-btn")
            .test_support()
            .a11y_button("shortcuts-capture-reset-btn", "恢复默认截图快捷键")
            .h(px(26.0))
            .px(px(10.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_surface)
            .text_color(palette.text_secondary)
            .flex()
            .items_center()
            .on_click(move |_, w, cx| {
                on_reset(w, cx);
            })
            .child(cjk_inline_label("恢复默认"));
        if !kbd_focused {
            reset_btn = reset_btn.hover(|s| {
                s.border_color(palette.border_strong)
                    .bg(palette.bg_item_hover)
                    .text_color(palette.text_primary)
            });
        }
        header = header.child(reset_btn.on_prepaint(move |bounds, _, _| {
            tr_reset.set(ShortcutsTarget::ResetDefaults.track_key(), bounds);
        }));
    }

    div()
        .flex()
        .flex_col()
        .gap(space::SM)
        .child(header)
        .children(status_note.map(|note| {
            apply_scale(div(), scale::CAPTION)
                .text_color(palette.status_warning)
                .child(SharedString::from(note))
        }))
        .child(table)
}

fn shortcut_group_list(
    group_title: &'static str,
    rows: &[(&str, &'static str)],
    mono_family: SharedString,
    palette: &DesktopPalette,
) -> impl IntoElement {
    let mut table = div().w_full().flex().flex_col();

    for (keys, desc) in rows {
        let row = div()
            .w_full()
            .h(px(48.0))
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::LG)
            .child(
                apply_scale(div(), scale::BODY)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_primary)
                    .child(cjk_inline_label(*desc)),
            )
            .child(render_kbd_zcgs3(
                (*keys).to_owned(),
                mono_family.clone(),
                palette,
            ));
        table = table.child(row);
    }

    div()
        .flex()
        .flex_col()
        .gap(space::SM)
        .child(
            apply_scale(div(), scale::BODY_SEMIBOLD)
                .text_color(palette.text_primary)
                .child(cjk_inline_label(group_title)),
        )
        .child(table)
}
