use std::rc::Rc;

use gpui::{FocusHandle, KeyDownEvent};
use gpui_kit::{
    App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, TestSupportExt,
    Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, render_kbd_zcgs3, scale, space,
};

pub type ShortcutsKeyDownFn = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

/// Renders the read-only 3-group, 15-row Shortcuts reference (`cst-pilot-desktop.pen` 「03 · 设置」 `zQxOv > mersH`).
pub fn render_shortcuts_tab(
    mono_family: SharedString,
    palette: &DesktopPalette,
    focus_handle: &FocusHandle,
    on_key_down: ShortcutsKeyDownFn,
) -> impl IntoElement {
    let global_shortcuts = [
        ("Ctrl + P", "打开命令面板与常见导航"),
        ("Ctrl + O", "打开指定会话与近期导出"),
        ("Ctrl + B", "展开或收起侧边栏"),
        ("Ctrl + N", "新建对话"),
        ("Ctrl + ,", "打开设置"),
        ("Ctrl + J", "聚焦当前页面或弹窗的输入框"),
    ];

    let chat_shortcuts = [
        ("Alt + M", "打开模型与思考强度选择器"),
        ("/", "打开命令与技能补全"),
        ("@", "打开工作目录文件补全"),
        ("Tab", "插入选中补全项"),
        ("↑ ↓", "在补全面板或菜单中移动焦点"),
        ("Enter", "确认选项；发送消息"),
        ("Shift + Enter", "在输入框中换行"),
        ("Esc", "关闭当前浮层；停止当前生成"),
    ];

    let pref_shortcuts = [("Alt + ↑ / ↓", "在模型偏好中调整模型顺序")];

    div()
        .id("settings-shortcuts-tab")
        .test_support()
        .a11y_region("settings-shortcuts-tab", "快捷键列表")
        .relative()
        .track_focus(focus_handle)
        .on_key_down(move |ev, w, cx| (on_key_down)(ev, w, cx))
        .w_full()
        .pt(px(24.0))
        .flex()
        .flex_col()
        .gap(px(32.0))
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
            "模型偏好",
            &pref_shortcuts,
            mono_family,
            palette,
        ))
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
            div()
                .w_full()
                .h(px(28.0))
                .flex()
                .items_center()
                .child(
                    apply_scale(div(), scale::BODY_SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label(group_title)),
                ),
        )
        .child(table)
}
