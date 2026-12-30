use std::cell::Cell;
use std::rc::Rc;

use cst_client::{
    AutoNamingModelRefDto, AutoNamingSettingsDto, DefaultViewDto, DesktopSettingsDto,
    KeyboardFocusStyleDto, ModelChoiceDto, ThemeModeDto, UpdateChannelDto, UpdatePhaseDto,
    UpdateStateDto,
};
use gpui::{FocusHandle, KeyDownEvent, MouseMoveEvent, ScrollHandle};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px, relative,
};

use crate::accessibility::A11yElementExt as _;
use crate::background::{FrostedGlassSpec, render_frosted_surface};
use crate::settings::update_dialog::{compute_update_progress_ratio, format_megabytes};
use crate::theme::kbd_focus::{
    KbdDynamicBoundsTracker, KbdDynamicSpec, KbdRailPlacement, render_gliding_dynamic_indicator,
    render_kbd_style_icon,
};
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, layout,
    motion, radius, scale, space,
};

pub type SelectThemeFn = Rc<dyn Fn(ThemeModeDto, &mut Window, &mut App)>;
pub type SelectKbdFocusStyleFn = Rc<dyn Fn(KeyboardFocusStyleDto, &mut Window, &mut App)>;
pub type SelectDefaultViewFn = Rc<dyn Fn(DefaultViewDto, &mut Window, &mut App)>;
pub type SelectUpdateChannelFn = Rc<dyn Fn(UpdateChannelDto, &mut Window, &mut App)>;
pub type ToggleAutoNamingDropdownFn = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub type SelectAutoNamingModelFn = Rc<dyn Fn(Option<AutoNamingModelRefDto>, &mut Window, &mut App)>;
pub type UpdateCardActionFn = Rc<dyn Fn(&mut Window, &mut App)>;
pub type GeneralKeyDownFn = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;
pub type GeneralMouseMoveFn = Rc<dyn Fn(&MouseMoveEvent, &mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneralControlRow {
    Theme,
    KeyboardFocusStyle,
    DefaultView,
    AutoNamingModel,
    RuntimeLogs,
    CopyLogsPath,
    UpdateChannel,
    SoftwareUpdate,
}

/// Table-driven focusable control order for the `常规` settings tab (`q8TgB`).
pub fn general_focusable_rows(
    update_actionable: bool,
    update_channel_actionable: bool,
    has_logs_fallback: bool,
) -> Vec<GeneralControlRow> {
    let mut rows = vec![
        GeneralControlRow::Theme,
        GeneralControlRow::KeyboardFocusStyle,
        GeneralControlRow::DefaultView,
        GeneralControlRow::AutoNamingModel,
        GeneralControlRow::RuntimeLogs,
    ];
    if has_logs_fallback {
        rows.push(GeneralControlRow::CopyLogsPath);
    }
    if update_channel_actionable {
        rows.push(GeneralControlRow::UpdateChannel);
    }
    if update_actionable {
        rows.push(GeneralControlRow::SoftwareUpdate);
    }
    rows
}

pub fn is_update_channel_actionable(update_state: Option<&UpdateStateDto>) -> bool {
    let phase = update_state
        .map(|u| u.status.phase)
        .unwrap_or(UpdatePhaseDto::Idle);
    !matches!(
        phase,
        UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired
    )
}

pub fn is_update_row_actionable(update_state: Option<&UpdateStateDto>) -> bool {
    let phase = update_state
        .map(|u| u.status.phase)
        .unwrap_or(UpdatePhaseDto::Idle);
    let manual_upgrade_required = phase == UpdatePhaseDto::Failed
        && update_state.and_then(|u| u.status.error_kind.as_deref())
            == Some("manual_upgrade_required");
    !matches!(
        phase,
        UpdatePhaseDto::Unavailable
            | UpdatePhaseDto::Checking
            | UpdatePhaseDto::Launching
            | UpdatePhaseDto::ExitRequired
    ) && !manual_upgrade_required
}

pub fn general_row_track_key(
    row: GeneralControlRow,
    desktop_settings: &DesktopSettingsDto,
) -> (&'static str, KbdRailPlacement) {
    match row {
        GeneralControlRow::Theme => {
            let key = match desktop_settings.theme {
                ThemeModeDto::System => "gen-theme-system",
                ThemeModeDto::Light => "gen-theme-light",
                ThemeModeDto::Dark => "gen-theme-dark",
            };
            (key, KbdRailPlacement::BottomCenter)
        }
        GeneralControlRow::KeyboardFocusStyle => {
            let key = match desktop_settings.keyboard_focus_style {
                KeyboardFocusStyleDto::Brackets => "gen-kbd-brackets",
                KeyboardFocusStyleDto::Rail => "gen-kbd-rail",
            };
            (key, KbdRailPlacement::BottomCenter)
        }
        GeneralControlRow::DefaultView => {
            let key = match desktop_settings.default_view {
                DefaultViewDto::Gui => "gen-view-gui",
                DefaultViewDto::Tui => "gen-view-tui",
            };
            (key, KbdRailPlacement::BottomCenter)
        }
        GeneralControlRow::AutoNamingModel => {
            ("gen-auto-naming-model", KbdRailPlacement::BottomCenter)
        }
        GeneralControlRow::RuntimeLogs => ("gen-open-logs", KbdRailPlacement::LeftOutside),
        GeneralControlRow::CopyLogsPath => ("gen-copy-logs", KbdRailPlacement::LeftOutside),
        GeneralControlRow::UpdateChannel => {
            let key = match desktop_settings.update_channel {
                UpdateChannelDto::Stable => "gen-update-channel-stable",
                UpdateChannelDto::Beta => "gen-update-channel-beta",
            };
            (key, KbdRailPlacement::BottomCenter)
        }
        GeneralControlRow::SoftwareUpdate => ("gen-update", KbdRailPlacement::LeftOutside),
    }
}

pub struct AutoNamingControlProps<'a> {
    pub settings: &'a AutoNamingSettingsDto,
    pub loaded: bool,
    pub loading: bool,
    pub load_error: Option<&'a str>,
    pub available_models: &'a [ModelChoiceDto],
    pub fallback_default_name: SharedString,
    pub dropdown_open: bool,
    pub menu_idx: usize,
    pub menu_kbd_active: bool,
    pub menu_tracker: KbdDynamicBoundsTracker,
    pub menu_scroll: ScrollHandle,
    pub menu_smooth_scroll: SmoothWheelController,
    pub on_toggle_dropdown: ToggleAutoNamingDropdownFn,
    pub on_select_model: SelectAutoNamingModelFn,
    pub on_menu_mouse_move: GeneralMouseMoveFn,
}

/// Formats `(primary, secondary)` labels for the `自动命名模型` frameless trigger (`JSaDC`).
pub fn format_auto_naming_trigger_labels(
    settings: &AutoNamingSettingsDto,
    available_models: &[ModelChoiceDto],
    fallback_default_name: &str,
) -> (String, String) {
    match &settings.model {
        None => {
            let eff_name = if !settings.effective_model.name.trim().is_empty() {
                settings.effective_model.name.trim().to_owned()
            } else if !fallback_default_name.trim().is_empty() {
                fallback_default_name.trim().to_owned()
            } else {
                "未配置".to_owned()
            };
            let secondary = if !settings.effective_model.name.trim().is_empty()
                && !settings.effective_model.available
            {
                format!("{eff_name} · 不可用")
            } else {
                eff_name
            };
            ("跟随默认".to_owned(), secondary)
        }
        Some(model_ref) => {
            if let Some(found) = available_models
                .iter()
                .find(|m| m.provider == model_ref.provider && m.id == model_ref.model_id)
            {
                let name = if found.name.trim().is_empty() {
                    found.id.clone()
                } else {
                    found.name.clone()
                };
                let prov = found
                    .provider_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(found.provider.as_str())
                    .to_owned();
                (name, prov)
            } else {
                let eff_matches = settings.effective_model.provider == model_ref.provider
                    && settings.effective_model.model_id == model_ref.model_id;
                let name = if eff_matches && !settings.effective_model.name.trim().is_empty() {
                    settings.effective_model.name.trim().to_owned()
                } else {
                    model_ref.model_id.clone()
                };
                let prov =
                    if eff_matches && !settings.effective_model.provider_name.trim().is_empty() {
                        settings.effective_model.provider_name.trim().to_owned()
                    } else {
                        model_ref.provider.clone()
                    };
                let secondary = if eff_matches && settings.effective_model.available {
                    prov
                } else if !prov.is_empty() {
                    format!("{prov} · 不可用")
                } else {
                    "当前不可用".to_owned()
                };
                (name, secondary)
            }
        }
    }
}

pub struct GeneralTabKbdProps {
    pub focus_handle: FocusHandle,
    pub kbd_active: bool,
    pub row_idx: usize,
    pub tracker: KbdDynamicBoundsTracker,
    pub on_key_down: GeneralKeyDownFn,
    pub on_mouse_move: GeneralMouseMoveFn,
}

/// Renders the `常规` settings tab (`cst-pilot-desktop.pen` 「03 · 设置」 `q8TgB`):
/// Frameless full-width hairline rows (`52px`) with light-chip option groups (`28px` / `4px` radius,
/// `$bg-surface` + `$border-subtle` active) including `默认启动视图` (`erY7S`), `自动命名模型` (`JSaDC`),
/// `运行日志` (`lgRw8`), and `40px` separated `软件更新 当前 vX.Y.Z` hairline status row with `120×4px` progress track.
#[allow(clippy::too_many_arguments)]
pub fn render_general_tab(
    desktop_settings: &DesktopSettingsDto,
    current_version: &str,
    update_state: Option<&UpdateStateDto>,
    logs_fallback_path: Option<&str>,
    auto_naming: AutoNamingControlProps<'_>,
    mono_family: SharedString,
    palette: &DesktopPalette,
    kbd: GeneralTabKbdProps,
    window: &mut Window,
    cx: &mut App,
    on_select_theme: SelectThemeFn,
    on_select_kbd_focus_style: SelectKbdFocusStyleFn,
    on_select_default_view: SelectDefaultViewFn,
    on_select_update_channel: SelectUpdateChannelFn,
    on_open_logs_folder: UpdateCardActionFn,
    on_copy_logs_path: UpdateCardActionFn,
    on_check_or_open_update: UpdateCardActionFn,
    on_cancel_update: UpdateCardActionFn,
) -> impl IntoElement {
    kbd.tracker.clear();

    let phase = update_state
        .map(|u| u.status.phase)
        .unwrap_or(UpdatePhaseDto::Idle);
    let raw_ver = update_state
        .map(|u| u.current_version.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(current_version);
    let ver_badge = if raw_ver.starts_with('v') || raw_ver.starts_with('V') {
        format!("当前 {raw_ver}")
    } else {
        format!("当前 v{raw_ver}")
    };

    let progress_ratio = compute_update_progress_ratio(update_state);
    let in_flight = matches!(phase, UpdatePhaseDto::Checking | UpdatePhaseDto::Preparing);
    let restarting = matches!(
        phase,
        UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired
    );
    let unavailable = phase == UpdatePhaseDto::Unavailable;
    let error_kind = update_state.and_then(|u| u.status.error_kind.as_deref());
    let manual_upgrade_required =
        phase == UpdatePhaseDto::Failed && error_kind == Some("manual_upgrade_required");

    let (status_title, status_detail): (SharedString, SharedString) = match phase {
        UpdatePhaseDto::Unavailable => {
            let detail = update_state
                .map(|u| u.status.message.trim())
                .filter(|s| !s.is_empty())
                .map(|msg| match msg {
                    "此宿主已关闭升级检查。" => "宿主已禁用",
                    "当前构建未启用在线更新。" => "构建已禁用",
                    other => other,
                })
                .unwrap_or("构建已禁用");
            ("未启用更新".into(), detail.to_owned().into())
        }
        UpdatePhaseDto::Checking => ("检查更新中".into(), "核验清单".into()),
        UpdatePhaseDto::Current => {
            let detail = update_state
                .map(|u| u.status.message.trim())
                .filter(|s| !s.is_empty() && *s != "当前已是最新版本。" && *s != "当前已是最新版本")
                .map(|msg| match msg {
                    "暂未发布在线更新" => "暂无在线更新",
                    other => other,
                })
                .unwrap_or("");
            ("已是最新版本".into(), detail.to_owned().into())
        }
        UpdatePhaseDto::Available => {
            let target = update_state
                .and_then(|u| u.status.version.as_deref())
                .filter(|s| !s.is_empty())
                .map(|v| {
                    if v.starts_with('v') || v.starts_with('V') {
                        v.to_owned()
                    } else {
                        format!("v{v}")
                    }
                })
                .unwrap_or_else(|| "可升级".to_owned());
            ("发现新版本".into(), target.into())
        }
        UpdatePhaseDto::Preparing => {
            let target_ver = update_state
                .and_then(|u| u.status.version.as_deref())
                .filter(|s| !s.is_empty())
                .map(|v| {
                    if v.starts_with('v') || v.starts_with('V') {
                        v.to_owned()
                    } else {
                        format!("v{v}")
                    }
                });
            let title = match target_ver.as_deref() {
                Some(v) => format!("正在下载 {v}"),
                None => "正在下载".to_owned(),
            };
            let dl = update_state.and_then(|u| u.status.downloaded_bytes);
            let tot = update_state.and_then(|u| u.status.archive_bytes);
            let detail = match (dl, tot, progress_ratio) {
                (Some(d), Some(t), Some(ratio)) => format!(
                    "{}% · {} / {}",
                    (ratio * 100.0).round() as u32,
                    format_megabytes(d),
                    format_megabytes(t)
                ),
                (Some(d), Some(t), None) => {
                    format!("{} / {}", format_megabytes(d), format_megabytes(t))
                }
                (_, Some(t), _) => format!("总计 {}", format_megabytes(t)),
                _ => "正在验签".to_owned(),
            };
            (title.into(), detail.into())
        }
        UpdatePhaseDto::Ready => ("更新包已就绪".into(), "重启完成升级".into()),
        UpdatePhaseDto::Launching | UpdatePhaseDto::ExitRequired => {
            ("正在重启".into(), "即将自动重启".into())
        }
        UpdatePhaseDto::Failed => {
            let (title, detail) = match error_kind {
                Some("manual_upgrade_required") => ("需重新下载", "需手动更新"),
                Some("download_failed") => ("下载更新失败", "请稍后重试"),
                _ => ("更新检查失败", "请稍后重试"),
            };
            (title.into(), detail.into())
        }
        UpdatePhaseDto::Idle => ("在线更新".into(), "手动检查更新".into()),
    };

    let tr_update_btn = kbd.tracker.clone();
    let kbd_active_for_update = kbd.kbd_active;
    let right_update_controls = if in_flight {
        let mut group = div()
            .flex()
            .items_center()
            .gap(space::SECTION)
            .flex_shrink_0();
        if let Some(ratio) = progress_ratio {
            let anim_ratio =
                motion::animated_progress_ratio("settings-update-bar", ratio, window, cx);
            group = group.child(
                div()
                    .w(px(120.0))
                    .h(px(4.0))
                    .rounded(radius::FULL)
                    .bg(palette.bg_track_recess)
                    .overflow_hidden()
                    .child(
                        div()
                            .id("settings-update-progress-fill-kednb")
                            .test_support()
                            .h_full()
                            .w(relative(anim_ratio))
                            .rounded(radius::FULL)
                            .bg(palette.accent_solid),
                    ),
            );
        }
        if phase == UpdatePhaseDto::Preparing {
            group
                .child(
                    apply_scale(div(), scale::UI)
                        .id("settings-update-cancel-btn-ohwrt")
                        .test_support()
                        .a11y_button("settings-update-cancel-btn", "取消更新")
                        .h(height::COMPACT)
                        .px(px(10.0))
                        .mr(px(-10.0))
                        .rounded(radius::CONTROL)
                        .text_color(palette.text_secondary)
                        .flex()
                        .items_center()
                        .hover(move |s| {
                            if kbd_active_for_update {
                                s
                            } else {
                                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
                            }
                        })
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_click(move |_, w, cx| (on_cancel_update)(w, cx))
                        .on_prepaint(move |bounds, _, _| tr_update_btn.set("gen-update", bounds))
                        .child(cjk_inline_label("取消")),
                )
                .into_any_element()
        } else {
            group
                .child(
                    apply_scale(div(), scale::UI)
                        .id("settings-update-checking-label")
                        .test_support()
                        .text_color(palette.text_muted)
                        .child(cjk_inline_label("检查中")),
                )
                .into_any_element()
        }
    } else if unavailable || restarting || manual_upgrade_required {
        let readonly_label = if unavailable {
            "未启用"
        } else if restarting {
            "重启中"
        } else {
            "手动换包"
        };
        apply_scale(div(), scale::UI)
            .id("settings-update-disabled-btn")
            .test_support()
            .text_color(palette.text_muted)
            .child(cjk_inline_label(readonly_label))
            .into_any_element()
    } else {
        let btn_label = match phase {
            UpdatePhaseDto::Available => "查看更新",
            UpdatePhaseDto::Ready => "重启更新",
            UpdatePhaseDto::Failed => "重试",
            _ => "检查更新",
        };
        apply_scale(div(), scale::UI_MEDIUM)
            .id("settings-update-action-btn")
            .test_support()
            .a11y_button("settings-update-action-btn", btn_label)
            .h(height::COMPACT)
            .px(px(10.0))
            .mr(px(-10.0))
            .rounded(radius::CONTROL)
            .text_color(palette.text_primary)
            .flex()
            .items_center()
            .hover(move |s| {
                if kbd_active_for_update {
                    s
                } else {
                    s.bg(palette.bg_item_hover)
                }
            })
            .active(|s| s.bg(palette.bg_active_press))
            .on_click(move |_, w, cx| (on_check_or_open_update)(w, cx))
            .on_prepaint(move |bounds, _, _| tr_update_btn.set("gen-update", bounds))
            .child(cjk_inline_label(btn_label))
            .into_any_element()
    };

    let update_row = div()
        .id("settings-update-card-c9or7k")
        .test_support()
        .a11y_region("settings-update-card", "软件更新")
        .w_full()
        .h(px(52.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::SECTION)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_end()
                .gap(space::COMPONENT)
                .child(
                    apply_scale(div(), scale::BODY)
                        .text_color(palette.text_primary)
                        .child(status_title),
                )
                .children((!status_detail.is_empty()).then(|| {
                    apply_scale(div(), scale::UI)
                        .pb(px(1.0))
                        .min_w_0()
                        .truncate()
                        .text_color(if phase == UpdatePhaseDto::Failed {
                            palette.status_danger
                        } else {
                            palette.text_muted
                        })
                        .child(status_detail)
                })),
        )
        .child(right_update_controls);

    let t_sys = Rc::clone(&on_select_theme);
    let t_light = Rc::clone(&on_select_theme);
    let t_dark = Rc::clone(&on_select_theme);
    let k_brackets = Rc::clone(&on_select_kbd_focus_style);
    let k_rail = Rc::clone(&on_select_kbd_focus_style);
    let v_gui = Rc::clone(&on_select_default_view);
    let v_tui = Rc::clone(&on_select_default_view);
    let ch_stable = Rc::clone(&on_select_update_channel);
    let ch_beta = Rc::clone(&on_select_update_channel);
    let brackets_active = desktop_settings.keyboard_focus_style == KeyboardFocusStyleDto::Brackets;
    let rail_active = desktop_settings.keyboard_focus_style == KeyboardFocusStyleDto::Rail;
    let gui_default_active = desktop_settings.default_view == DefaultViewDto::Gui;
    let tui_default_active = desktop_settings.default_view == DefaultViewDto::Tui;
    let channel_stable_active = desktop_settings.update_channel == UpdateChannelDto::Stable;
    let channel_beta_active = desktop_settings.update_channel == UpdateChannelDto::Beta;
    let channel_actionable = is_update_channel_actionable(update_state);

    let focusable_rows = general_focusable_rows(
        is_update_row_actionable(update_state),
        channel_actionable,
        logs_fallback_path.is_some(),
    );
    let active_kbd_spec = if kbd.kbd_active && !auto_naming.dropdown_open {
        focusable_rows
            .get(kbd.row_idx)
            .or_else(|| focusable_rows.last())
            .map(|&row| {
                let (key, placement) = general_row_track_key(row, desktop_settings);
                KbdDynamicSpec::control(key, placement)
            })
    } else {
        None
    };

    let auto_naming_row = render_auto_naming_row(
        &auto_naming,
        desktop_settings.keyboard_focus_style,
        kbd.kbd_active,
        &kbd.tracker,
        palette,
        window,
        cx,
    );

    let tr_open_logs = kbd.tracker.clone();
    let kbd_active_for_logs = kbd.kbd_active;
    let logs_row = div()
        .id("settings-logs-row-lgrw8")
        .test_support()
        .a11y_region("settings-logs-row", "运行日志")
        .w_full()
        .h(px(52.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .child(
            apply_scale(div(), scale::BODY)
                .text_color(palette.text_primary)
                .child(cjk_inline_label("运行日志")),
        )
        .child(
            apply_scale(div(), scale::UI_MEDIUM)
                .id("settings-open-logs-btn")
                .test_support()
                .a11y_button("settings-open-logs-btn", "打开日志文件夹")
                .h(height::COMPACT)
                .px(px(10.0))
                .mr(px(-10.0))
                .rounded(radius::CONTROL)
                .text_color(palette.text_primary)
                .flex()
                .items_center()
                .hover(move |s| {
                    if kbd_active_for_logs {
                        s
                    } else {
                        s.bg(palette.bg_item_hover)
                    }
                })
                .active(|s| s.bg(palette.bg_active_press))
                .on_click(move |_, w, cx| (on_open_logs_folder)(w, cx))
                .on_prepaint(move |bounds, _, _| tr_open_logs.set("gen-open-logs", bounds))
                .child(cjk_inline_label("打开日志文件夹")),
        );

    let fallback_path_row = logs_fallback_path.map(|path_str| {
        let path_text = SharedString::from(path_str.to_owned());
        let kbd_active_for_copy = kbd.kbd_active;
        let tr_copy_logs = kbd.tracker.clone();
        div()
            .id("settings-logs-fallback-path")
            .test_support()
            .w_full()
            .py(space::INLINE)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::COMPONENT)
            .child(
                apply_scale(div(), scale::CAPTION)
                    .font_family(mono_family)
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text_secondary)
                    .child(path_text),
            )
            .child(
                apply_scale(div(), scale::UI)
                    .id("settings-copy-logs-path-btn")
                    .test_support()
                    .a11y_button("settings-copy-logs-path-btn", "复制路径")
                    .h(height::COMPACT)
                    .px(px(10.0))
                    .mr(px(-10.0))
                    .rounded(radius::CONTROL)
                    .text_color(palette.text_primary)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .hover(move |s| {
                        if kbd_active_for_copy {
                            s
                        } else {
                            s.bg(palette.bg_item_hover)
                        }
                    })
                    .active(|s| s.bg(palette.bg_active_press))
                    .on_click(move |_, w, cx| (on_copy_logs_path)(w, cx))
                    .on_prepaint(move |bounds, _, _| tr_copy_logs.set("gen-copy-logs", bounds))
                    .child(cjk_inline_label("复制路径")),
            )
    });

    let update_channel_row = div()
        .id("settings-update-channel-row-l7phkh")
        .test_support()
        .a11y_region("settings-update-channel-row", "更新通道")
        .w_full()
        .h(px(52.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .child(
            apply_scale(div(), scale::BODY)
                .text_color(palette.text_primary)
                .child(cjk_inline_label("更新通道")),
        )
        .child(render_gliding_chip_group(
            "settings-update-channel-group",
            "更新通道选择",
            if channel_beta_active { 1 } else { 0 },
            palette,
            window,
            cx,
            |measured, window, cx| {
                vec![
                    light_chip_text(
                        "settings-update-channel-stable",
                        "gen-update-channel-stable",
                        "正式版",
                        channel_stable_active,
                        !measured && channel_stable_active,
                        !channel_actionable,
                        kbd.kbd_active,
                        palette,
                        kbd.tracker.clone(),
                        window,
                        cx,
                        move |w, cx| {
                            if channel_actionable {
                                (ch_stable)(UpdateChannelDto::Stable, w, cx);
                            }
                        },
                    )
                    .into_any_element(),
                    light_chip_text(
                        "settings-update-channel-beta",
                        "gen-update-channel-beta",
                        "测试版",
                        channel_beta_active,
                        !measured && channel_beta_active,
                        !channel_actionable,
                        kbd.kbd_active,
                        palette,
                        kbd.tracker.clone(),
                        window,
                        cx,
                        move |w, cx| {
                            if channel_actionable {
                                (ch_beta)(UpdateChannelDto::Beta, w, cx);
                            }
                        },
                    )
                    .into_any_element(),
                ]
            },
        ));

    let on_key = kbd.on_key_down;
    let on_move = kbd.on_mouse_move;

    div()
        .id("settings-general-tab-q8tgb")
        .test_support()
        .a11y_region("settings-general-tab", "常规设置")
        .relative()
        .track_focus(&kbd.focus_handle)
        .tab_index(0)
        .on_key_down(move |ev, w, cx| (on_key)(ev, w, cx))
        .on_mouse_move(move |ev, w, cx| (on_move)(ev, w, cx))
        .w_full()
        .flex()
        .flex_col()
        // Frameless 52px hairline rows (no redundant H1 or `外观` subheading)
        .child(
            div()
                .w_full()
                .h(layout::SETTINGS_ROW_SINGLE)
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    apply_scale(div(), scale::BODY)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("界面主题")),
                )
                .child(render_gliding_chip_group(
                    "settings-theme-group",
                    "界面主题选择",
                    match desktop_settings.theme {
                        ThemeModeDto::System => 0,
                        ThemeModeDto::Light => 1,
                        ThemeModeDto::Dark => 2,
                    },
                    palette,
                    window,
                    cx,
                    |measured, window, cx| {
                        vec![
                            light_chip_icon(
                                "settings-theme-system",
                                "gen-theme-system",
                                IconName::Monitor,
                                "跟随系统",
                                desktop_settings.theme == ThemeModeDto::System,
                                !measured && desktop_settings.theme == ThemeModeDto::System,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (t_sys)(ThemeModeDto::System, w, cx),
                            )
                            .into_any_element(),
                            light_chip_icon(
                                "settings-theme-light",
                                "gen-theme-light",
                                IconName::Sun,
                                "浅色",
                                desktop_settings.theme == ThemeModeDto::Light,
                                !measured && desktop_settings.theme == ThemeModeDto::Light,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (t_light)(ThemeModeDto::Light, w, cx),
                            )
                            .into_any_element(),
                            light_chip_icon(
                                "settings-theme-dark",
                                "gen-theme-dark",
                                IconName::Moon,
                                "深色",
                                desktop_settings.theme == ThemeModeDto::Dark,
                                !measured && desktop_settings.theme == ThemeModeDto::Dark,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (t_dark)(ThemeModeDto::Dark, w, cx),
                            )
                            .into_any_element(),
                        ]
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .h(layout::SETTINGS_ROW_SINGLE)
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    apply_scale(div(), scale::BODY)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("方向键选中样式")),
                )
                .child(render_gliding_chip_group(
                    "settings-kbd-focus-group",
                    "方向键选中样式选择",
                    if rail_active { 1 } else { 0 },
                    palette,
                    window,
                    cx,
                    |measured, window, cx| {
                        let brackets_t = motion::animated_state_progress(
                            "settings-kbd-focus-brackets-fg",
                            brackets_active,
                            window,
                            cx,
                        );
                        let rail_t = motion::animated_state_progress(
                            "settings-kbd-focus-rail-fg",
                            rail_active,
                            window,
                            cx,
                        );
                        vec![
                            light_chip_custom(
                                "settings-kbd-focus-brackets",
                                "gen-kbd-brackets",
                                render_kbd_style_icon(
                                    KeyboardFocusStyleDto::Brackets,
                                    motion::lerp_hsla(
                                        palette.text_secondary,
                                        palette.text_primary,
                                        brackets_t,
                                    ),
                                ),
                                "四角",
                                brackets_active,
                                !measured && brackets_active,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (k_brackets)(KeyboardFocusStyleDto::Brackets, w, cx),
                            )
                            .into_any_element(),
                            light_chip_custom(
                                "settings-kbd-focus-rail",
                                "gen-kbd-rail",
                                render_kbd_style_icon(
                                    KeyboardFocusStyleDto::Rail,
                                    motion::lerp_hsla(
                                        palette.text_secondary,
                                        palette.text_primary,
                                        rail_t,
                                    ),
                                ),
                                "游标",
                                rail_active,
                                !measured && rail_active,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (k_rail)(KeyboardFocusStyleDto::Rail, w, cx),
                            )
                            .into_any_element(),
                        ]
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .h(layout::SETTINGS_ROW_SINGLE)
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    apply_scale(div(), scale::BODY)
                        .text_color(palette.text_primary)
                        .child(cjk_inline_label("默认启动视图")),
                )
                .child(render_gliding_chip_group(
                    "settings-default-view-group",
                    "默认启动视图选择",
                    if tui_default_active { 1 } else { 0 },
                    palette,
                    window,
                    cx,
                    |measured, window, cx| {
                        vec![
                            light_chip_icon(
                                "settings-default-view-gui",
                                "gen-view-gui",
                                IconName::Monitor,
                                "图形",
                                gui_default_active,
                                !measured && gui_default_active,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (v_gui)(DefaultViewDto::Gui, w, cx),
                            )
                            .into_any_element(),
                            light_chip_icon(
                                "settings-default-view-tui",
                                "gen-view-tui",
                                IconName::SquareTerminal,
                                "终端",
                                tui_default_active,
                                !measured && tui_default_active,
                                kbd.kbd_active,
                                palette,
                                kbd.tracker.clone(),
                                window,
                                cx,
                                move |w, cx| (v_tui)(DefaultViewDto::Tui, w, cx),
                            )
                            .into_any_element(),
                        ]
                    },
                )),
        )
        .child(auto_naming_row)
        .child(logs_row)
        .children(fallback_path_row)
        .child(
            div()
                .mt(layout::SETTINGS_GROUP_GAP)
                .flex()
                .flex_col()
                .gap(space::INLINE)
                .child(
                    div()
                        .h(px(28.0))
                        .flex()
                        .items_end()
                        .gap(space::INLINE)
                        .child(
                            apply_scale(div(), scale::BODY_SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("软件更新"),
                        )
                        .child(
                            apply_scale(div(), scale::UI)
                                .pb(px(1.0))
                                .text_color(palette.text_muted)
                                .child(SharedString::from(ver_badge)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(update_channel_row)
                        .child(update_row),
                ),
        )
        .child(render_gliding_dynamic_indicator(
            "settings-general",
            desktop_settings.keyboard_focus_style,
            active_kbd_spec,
            kbd.tracker,
            palette,
            window,
            cx,
        ))
}

fn render_gliding_chip_group(
    group_id: &'static str,
    aria_label: &'static str,
    active_idx: usize,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
    build_items: impl FnOnce(bool, &mut Window, &mut App) -> Vec<AnyElement>,
) -> impl IntoElement {
    #[derive(Clone, Default)]
    struct ChipBounds {
        rects: Rc<[Cell<(f32, f32)>; 3]>,
        count: Rc<Cell<usize>>,
    }
    let bounds_key = gpui_kit::ElementId::NamedChild(
        std::sync::Arc::new(gpui_kit::ElementId::View(window.current_view())),
        SharedString::from(format!("{group_id}-bounds")),
    );
    let bounds_state = window.use_keyed_state(bounds_key, cx, |_, _| ChipBounds::default());
    let rects = bounds_state.read(cx).rects.clone();
    let count_cell = bounds_state.read(cx).count.clone();
    let stored_count = count_cell.get();
    let measured = stored_count > 0 && (0..stored_count.min(3)).all(|i| rects[i].get().1 > 0.0);
    let target_rect = rects[active_idx.min(2)].get();
    let scale_factor = window.scale_factor();

    let items = build_items(measured, window, cx);
    let item_count = items.len().min(3);
    let rects_capture = rects;
    let count_capture = count_cell;

    let mut container = div()
        .on_children_prepainted(move |bounds, window, _| {
            // Child 0 is always the absolute thumb slot; children 1.. are the chips.
            let chips = bounds.get(1..).unwrap_or(&[]);
            if chips.len() < item_count {
                return;
            }
            let first_x = f32::from(chips[0].origin.x);
            let mut changed = count_capture.replace(item_count) != item_count;
            for (i, b) in chips.iter().take(item_count).enumerate() {
                let next = (f32::from(b.origin.x) - first_x, f32::from(b.size.width));
                changed |= rects_capture[i].replace(next) != next;
            }
            if changed {
                window.request_animation_frame();
            }
        })
        .id(group_id)
        .role(gpui_kit::Role::TabList)
        .accessibility_id(group_id)
        .aria_label(aria_label)
        .relative()
        .flex()
        .items_center()
        .gap(space::TIGHT);

    if measured {
        let thumb_x = motion::snap_device_px(
            transition(
                SharedString::from(format!("{group_id}-thumb-x")),
                target_rect.0,
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            scale_factor,
        );
        let thumb_w = motion::snap_device_px(
            transition(
                SharedString::from(format!("{group_id}-thumb-w")),
                target_rect.1,
                Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                window,
                cx,
            ),
            scale_factor,
        );
        let thumb = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(thumb_x))
            .w(px(thumb_w))
            .rounded(radius::CONTROL)
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border_subtle);
        container = container.child(thumb);
    } else {
        container = container.child(div().absolute());
    }

    container.children(items).test_support().into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn light_chip_icon(
    id: &'static str,
    track_key: &'static str,
    icon: IconName,
    label: &'static str,
    active: bool,
    paint_static_bg: bool,
    kbd_active: bool,
    palette: &DesktopPalette,
    tracker: KbdDynamicBoundsTracker,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let active_t = motion::animated_state_progress(format!("{id}-icon"), active, window, cx);
    let icon_color = motion::lerp_hsla(palette.text_secondary, palette.text_primary, active_t);
    let icon_el = Icon::new(icon)
        .size(px(14.0))
        .text_color(icon_color)
        .into_any_element();
    light_chip_custom(
        id,
        track_key,
        icon_el,
        label,
        active,
        paint_static_bg,
        kbd_active,
        palette,
        tracker,
        window,
        cx,
        on_click,
    )
}

#[allow(clippy::too_many_arguments)]
fn light_chip_custom(
    id: &'static str,
    track_key: &'static str,
    icon_el: AnyElement,
    label: &'static str,
    active: bool,
    paint_static_bg: bool,
    kbd_active: bool,
    palette: &DesktopPalette,
    tracker: KbdDynamicBoundsTracker,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let active_t = motion::animated_state_progress(format!("{id}-fg"), active, window, cx);
    let fg = motion::lerp_hsla(palette.text_secondary, palette.text_primary, active_t);
    let mut base = apply_scale(div(), if active { scale::UI_MEDIUM } else { scale::UI })
        .relative()
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .bg(gpui_kit::transparent_black())
        .text_color(fg);
    if paint_static_bg {
        base = base
            .bg(palette.bg_surface)
            .border_color(palette.border_subtle);
    }

    base.id(id)
        .test_support()
        .a11y_tab(id, label, active)
        .h(height::COMPACT)
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .flex()
        .items_center()
        .gap(space::DETAIL)
        .hover(move |s| {
            if active || kbd_active {
                s
            } else {
                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
            }
        })
        .active(move |s| {
            if active {
                s
            } else {
                s.bg(palette.bg_active_press)
            }
        })
        .on_click(move |_, w, cx| on_click(w, cx))
        .on_prepaint(move |bounds, _, _| tracker.set(track_key, bounds))
        .child(icon_el)
        .child(cjk_inline_label(label))
}

#[allow(clippy::too_many_arguments)]
fn light_chip_text(
    id: &'static str,
    track_key: &'static str,
    label: &'static str,
    active: bool,
    paint_static_bg: bool,
    disabled: bool,
    kbd_active: bool,
    palette: &DesktopPalette,
    tracker: KbdDynamicBoundsTracker,
    window: &mut Window,
    cx: &mut App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let active_t = motion::animated_state_progress(format!("{id}-fg"), active, window, cx);
    let fg = if disabled {
        palette.text_muted
    } else {
        motion::lerp_hsla(palette.text_secondary, palette.text_primary, active_t)
    };
    let mut base = apply_scale(div(), if active { scale::UI_MEDIUM } else { scale::UI })
        .relative()
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .bg(gpui_kit::transparent_black())
        .text_color(fg);
    if paint_static_bg {
        base = base
            .bg(palette.bg_surface)
            .border_color(palette.border_subtle);
    }

    base.id(id)
        .test_support()
        .a11y_tab(id, label, active)
        .h(height::COMPACT)
        .px(px(10.0))
        .rounded(radius::CONTROL)
        .flex()
        .items_center()
        .hover(move |s| {
            if disabled || active || kbd_active {
                s
            } else {
                s.bg(palette.bg_item_hover).text_color(palette.text_primary)
            }
        })
        .active(move |s| {
            if disabled || active {
                s
            } else {
                s.bg(palette.bg_active_press)
            }
        })
        .on_click(move |_, w, cx| {
            if !disabled {
                on_click(w, cx);
            }
        })
        .on_prepaint(move |bounds, _, _| tracker.set(track_key, bounds))
        .child(cjk_inline_label(label))
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3000}'..='\u{303F}').contains(&c))
}

fn inline_label_aligned(text: String) -> AnyElement {
    if contains_cjk(&text) {
        cjk_inline_label(text).into_any_element()
    } else {
        SharedString::from(text).into_any_element()
    }
}

/// Renders the `52px` hairline `自动命名模型` row (`cst-pilot-desktop.pen` `q8TgB > lFQiH > JSaDC`)
/// and its deferred frosted-glass model picker dropdown.
fn render_auto_naming_row(
    props: &AutoNamingControlProps<'_>,
    kbd_style: KeyboardFocusStyleDto,
    kbd_active: bool,
    row_tracker: &KbdDynamicBoundsTracker,
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let has_load_error = props.load_error.is_some();
    let dropdown_open = props.dropdown_open && props.loaded && !has_load_error;
    let pop_p = motion::surface_presence(
        "gen-auto-naming-pop-p",
        dropdown_open,
        motion::POPOVER_OPEN,
        window,
        cx,
    );
    let (primary_label, secondary_label) = if has_load_error {
        ("读取失败".to_owned(), "点击重试".to_owned())
    } else if !props.loaded {
        (
            if props.loading {
                "加载中…".to_owned()
            } else {
                "未加载".to_owned()
            },
            String::new(),
        )
    } else {
        format_auto_naming_trigger_labels(
            props.settings,
            props.available_models,
            props.fallback_default_name.as_ref(),
        )
    };
    let aria_label = if secondary_label.is_empty() {
        format!("自动命名模型：{primary_label}")
    } else {
        format!("自动命名模型：{primary_label} {secondary_label}")
    };
    let chev = (!has_load_error && props.loaded).then(|| {
        motion::animated_chevron(
            "gen-auto-naming-chev",
            dropdown_open,
            true,
            px(14.0),
            palette.text_muted,
            window,
            cx,
        )
    });
    let tr_trigger = row_tracker.clone();
    let on_toggle = Rc::clone(&props.on_toggle_dropdown);

    let trigger = div()
        .id("settings-auto-naming-model-trigger")
        .test_support()
        .a11y_toggle_button(
            "settings-auto-naming-model-trigger",
            aria_label,
            dropdown_open,
        )
        .h(height::COMPACT)
        .px(px(10.0))
        .mr(px(-10.0))
        .rounded(radius::CONTROL)
        .bg(if dropdown_open {
            palette.bg_item_active
        } else {
            gpui_kit::transparent_black()
        })
        .flex()
        .items_center()
        .gap(space::INLINE)
        .hover(move |s| {
            if kbd_active {
                s
            } else {
                s.bg(palette.bg_item_hover)
            }
        })
        .active(|s| s.bg(palette.bg_active_press))
        .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |ev: &gpui::ClickEvent, w, cx| {
            let from_kbd = matches!(ev, gpui::ClickEvent::Keyboard(_));
            (on_toggle)(from_kbd, w, cx);
            cx.stop_propagation();
        })
        .on_prepaint(move |bounds, _, _| tr_trigger.set("gen-auto-naming-model", bounds))
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::DETAIL)
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .text_color(if has_load_error {
                            palette.status_danger
                        } else if !props.loaded {
                            palette.text_secondary
                        } else {
                            palette.text_primary
                        })
                        .child(inline_label_aligned(primary_label)),
                )
                .children((!secondary_label.is_empty()).then(|| {
                    apply_scale(div(), scale::UI)
                        .text_color(if has_load_error {
                            palette.accent_ink
                        } else {
                            palette.text_secondary
                        })
                        .child(inline_label_aligned(secondary_label))
                })),
        )
        .children(chev);

    let dropdown_opt = (dropdown_open || pop_p > 0.001).then(|| {
        props.menu_tracker.clear();
        let menu_kbd = dropdown_open && props.menu_kbd_active;
        let total_items = 1 + props.available_models.len();
        let active_menu_spec = menu_kbd.then(|| {
            let idx = props.menu_idx.min(total_items.saturating_sub(1));
            KbdDynamicSpec::row(format!("an-opt-{idx}"))
        });

        let follow_selected = props.settings.model.is_none();
        let default_sub = if !props.fallback_default_name.trim().is_empty() {
            props.fallback_default_name.trim().to_owned()
        } else if props.settings.following_default
            && !props.settings.effective_model.name.trim().is_empty()
        {
            props.settings.effective_model.name.trim().to_owned()
        } else {
            "未配置".to_owned()
        };

        let mut list = div()
            .id(if dropdown_open {
                "settings-auto-naming-scroll"
            } else {
                "settings-auto-naming-scroll-exit"
            })
            .w_full()
            .max_h(px(280.0))
            .when(dropdown_open, |el| {
                el.overflow_y_scroll().track_scroll(&props.menu_scroll)
            })
            .when(!dropdown_open, |el| el.overflow_hidden())
            .flex()
            .flex_col()
            .gap(space::MICRO);

        // Option 0: 跟随默认
        {
            let on_sel = Rc::clone(&props.on_select_model);
            let tr = props.menu_tracker.clone();
            let row = apply_scale(div(), scale::UI)
                .id(if dropdown_open {
                    "settings-auto-naming-opt-0"
                } else {
                    "settings-auto-naming-opt-0-exit"
                })
                .w_full()
                .h(height::CONTROL)
                .flex_shrink_0()
                .px(px(10.0))
                .rounded(radius::CONTROL)
                .bg(if follow_selected {
                    palette.bg_item_active
                } else {
                    gpui_kit::transparent_black()
                })
                .text_color(palette.text_primary)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::INLINE)
                .child(cjk_inline_label("跟随默认"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::DETAIL)
                        .flex_shrink_0()
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .max_w(px(150.0))
                                .truncate()
                                .text_color(palette.text_muted)
                                .child(inline_label_aligned(default_sub.clone())),
                        )
                        .children(follow_selected.then(|| {
                            Icon::new(IconName::Check)
                                .size(icon::SM)
                                .text_color(palette.accent_ink)
                        })),
                );
            list = list.child(if dropdown_open {
                row.test_support()
                    .a11y_listitem(
                        "settings-auto-naming-opt-0",
                        format!("跟随默认 · {default_sub}"),
                        follow_selected,
                    )
                    .hover(move |s| {
                        if menu_kbd {
                            s
                        } else {
                            s.bg(palette.bg_item_hover)
                        }
                    })
                    .active(|s| s.bg(palette.bg_active_press))
                    .on_prepaint(move |bounds, _, _| tr.set("an-opt-0", bounds))
                    .on_click(move |_, w, cx| {
                        (on_sel)(None, w, cx);
                        cx.stop_propagation();
                    })
                    .into_any_element()
            } else {
                row.into_any_element()
            });
        }

        // Divider between "跟随默认" and explicit models
        list = list.child(
            div()
                .w_full()
                .flex_shrink_0()
                .px(space::TIGHT)
                .py(space::MICRO)
                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle)),
        );

        if props.available_models.is_empty() {
            list = list.child(
                apply_scale(div(), scale::CAPTION)
                    .px(px(10.0))
                    .py(space::INLINE)
                    .text_color(palette.text_muted)
                    .child(cjk_inline_label(
                        "暂无已配置可用模型，请先在「提供商」中配置",
                    )),
            );
        } else {
            for (i, model) in props.available_models.iter().enumerate() {
                let opt_idx = i + 1;
                let target = AutoNamingModelRefDto {
                    provider: model.provider.clone(),
                    model_id: model.id.clone(),
                };
                let is_selected = props.settings.model.as_ref() == Some(&target);
                let display_name = if model.name.trim().is_empty() {
                    model.id.clone()
                } else {
                    model.name.clone()
                };
                let provider_label = model
                    .provider_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model.provider.as_str())
                    .to_owned();
                let opt_id = SharedString::from(if dropdown_open {
                    format!("settings-auto-naming-opt-{opt_idx}")
                } else {
                    format!("settings-auto-naming-opt-{opt_idx}-exit")
                });
                let track_key = SharedString::from(format!("an-opt-{opt_idx}"));
                let opt_aria = SharedString::from(format!("{display_name} · {provider_label}"));
                let on_sel = Rc::clone(&props.on_select_model);
                let tr = props.menu_tracker.clone();

                let row = apply_scale(div(), scale::UI)
                    .id(opt_id.clone())
                    .w_full()
                    .h(height::CONTROL)
                    .flex_shrink_0()
                    .px(px(10.0))
                    .rounded(radius::CONTROL)
                    .bg(if is_selected {
                        palette.bg_item_active
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .text_color(palette.text_primary)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::INLINE)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(inline_label_aligned(display_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::DETAIL)
                            .flex_shrink_0()
                            .child(
                                apply_scale(div(), scale::CAPTION)
                                    .text_color(palette.text_muted)
                                    .child(inline_label_aligned(provider_label)),
                            )
                            .children(is_selected.then(|| {
                                Icon::new(IconName::Check)
                                    .size(icon::SM)
                                    .text_color(palette.accent_ink)
                            })),
                    );

                list = list.child(if dropdown_open {
                    row.test_support()
                        .a11y_listitem(opt_id, opt_aria, is_selected)
                        .hover(move |s| {
                            if menu_kbd {
                                s
                            } else {
                                s.bg(palette.bg_item_hover)
                            }
                        })
                        .active(|s| s.bg(palette.bg_active_press))
                        .on_prepaint(move |bounds, _, _| tr.set(track_key.clone(), bounds))
                        .on_click(move |_, w, cx| {
                            (on_sel)(Some(target.clone()), w, cx);
                            cx.stop_propagation();
                        })
                        .into_any_element()
                } else {
                    row.into_any_element()
                });
            }
        }

        let scroll_body = if dropdown_open {
            smooth_wheel_scroll(
                &props.menu_scroll,
                &props.menu_smooth_scroll,
                cx.reduce_motion(),
                list,
            )
            .into_any_element()
        } else {
            list.into_any_element()
        };

        let on_menu_move = Rc::clone(&props.on_menu_mouse_move);
        let transparency_enabled = DesktopThemeGlobal::current(cx).transparency_enabled;
        let mut pop_card = render_frosted_surface(
            if dropdown_open {
                "settings-auto-naming-popover"
            } else {
                "settings-auto-naming-popover-exit"
            },
            FrostedGlassSpec::popover(palette).with_opacity(pop_p),
            palette.bg_glass,
            transparency_enabled,
            window.scale_factor(),
        )
        .w(px(320.0))
        .p(space::TIGHT)
        .rounded(radius::ROW)
        .border_1()
        .border_color(palette.border_hairline);

        if dropdown_open {
            pop_card = pop_card
                .a11y_dialog("settings-auto-naming-popover", "选择自动命名模型")
                .occlude()
                .capture_any_mouse_down(crate::shell::keep_popover_open_on_mouse_down)
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(move |ev, w, cx| (on_menu_move)(ev, w, cx))
                .child(scroll_body)
                .child(render_gliding_dynamic_indicator(
                    "gen-auto-naming-pop",
                    kbd_style,
                    active_menu_spec,
                    props.menu_tracker.clone(),
                    palette,
                    window,
                    cx,
                ));
        } else {
            pop_card = pop_card.child(scroll_body);
        }

        let animated =
            motion::apply_popover_motion(pop_card, pop_p, -6.0, window.scale_factor(), Vec::new());
        let pop_el = if dropdown_open {
            animated.test_support().into_any_element()
        } else {
            animated.into_any_element()
        };

        gpui::deferred(
            div()
                .absolute()
                .top(px(46.0))
                .right(px(-10.0))
                .child(pop_el),
        )
        .with_priority(20)
    });

    div()
        .id("settings-auto-naming-row-jsadc")
        .test_support()
        .a11y_region("settings-auto-naming-row", "自动命名模型")
        .relative()
        .w_full()
        .h(px(52.0))
        .border_b_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap(space::SECTION)
        .child(
            apply_scale(div(), scale::BODY)
                .text_color(palette.text_primary)
                .child(cjk_inline_label("自动命名模型")),
        )
        .child(trigger)
        .children(dropdown_opt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cst_client::AutoNamingEffectiveModelDto;

    fn sample_model(provider: &str, provider_name: &str, id: &str, name: &str) -> ModelChoiceDto {
        ModelChoiceDto {
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
            provider_name: Some(provider_name.to_owned()),
            reasoning: false,
            credential_ready: true,
            catalog_present: true,
            input: Vec::new(),
            thinking_levels: Vec::new(),
            thinking_level: None,
            context_window: None,
            max_tokens: None,
        }
    }

    #[test]
    fn general_focusable_rows_places_auto_naming_between_default_view_and_runtime_logs() {
        let base = general_focusable_rows(false, false, false);
        assert_eq!(
            base,
            vec![
                GeneralControlRow::Theme,
                GeneralControlRow::KeyboardFocusStyle,
                GeneralControlRow::DefaultView,
                GeneralControlRow::AutoNamingModel,
                GeneralControlRow::RuntimeLogs,
            ]
        );

        let full = general_focusable_rows(true, true, true);
        assert_eq!(
            full,
            vec![
                GeneralControlRow::Theme,
                GeneralControlRow::KeyboardFocusStyle,
                GeneralControlRow::DefaultView,
                GeneralControlRow::AutoNamingModel,
                GeneralControlRow::RuntimeLogs,
                GeneralControlRow::CopyLogsPath,
                GeneralControlRow::UpdateChannel,
                GeneralControlRow::SoftwareUpdate,
            ]
        );
    }

    #[test]
    fn auto_naming_trigger_labels_format_follow_default_and_explicit_states() {
        let models = vec![sample_model(
            "deepseek",
            "DeepSeek",
            "deepseek-chat",
            "DeepSeek V4.1 Flash",
        )];

        let follow = AutoNamingSettingsDto {
            model: None,
            following_default: true,
            effective_model: AutoNamingEffectiveModelDto {
                provider: "deepseek".into(),
                model_id: "deepseek-chat".into(),
                name: "DeepSeek V4.1 Flash".into(),
                provider_name: "DeepSeek".into(),
                available: true,
            },
        };
        assert_eq!(
            format_auto_naming_trigger_labels(&follow, &models, ""),
            ("跟随默认".into(), "DeepSeek V4.1 Flash".into())
        );

        let follow_fallback = AutoNamingSettingsDto::default();
        assert_eq!(
            format_auto_naming_trigger_labels(&follow_fallback, &models, "Qwen 3"),
            ("跟随默认".into(), "Qwen 3".into())
        );

        let explicit_ready = AutoNamingSettingsDto {
            model: Some(AutoNamingModelRefDto {
                provider: "deepseek".into(),
                model_id: "deepseek-chat".into(),
            }),
            following_default: false,
            effective_model: AutoNamingEffectiveModelDto::default(),
        };
        assert_eq!(
            format_auto_naming_trigger_labels(&explicit_ready, &models, ""),
            ("DeepSeek V4.1 Flash".into(), "DeepSeek".into())
        );

        let explicit_missing = AutoNamingSettingsDto {
            model: Some(AutoNamingModelRefDto {
                provider: "openai".into(),
                model_id: "gpt-4o-mini".into(),
            }),
            following_default: false,
            effective_model: AutoNamingEffectiveModelDto {
                provider: "openai".into(),
                model_id: "gpt-4o-mini".into(),
                name: "GPT-4o mini".into(),
                provider_name: "OpenAI".into(),
                available: false,
            },
        };
        assert_eq!(
            format_auto_naming_trigger_labels(&explicit_missing, &models, ""),
            ("GPT-4o mini".into(), "OpenAI · 不可用".into())
        );
    }
}
