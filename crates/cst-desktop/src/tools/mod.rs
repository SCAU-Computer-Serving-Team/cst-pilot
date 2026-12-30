pub mod bitlocker_card;
pub mod codemode_card;
pub mod normal_card;
pub mod runbook_card;
mod secret_input;
pub mod sys_overview;
pub mod web_search_bar;

use std::rc::Rc;
use std::time::Instant;

use cst_client::tool_presenter::{FieldRow, SpecialToolView};
use cst_client::{ClientHandle, KeyboardFocusStyleDto};
use gpui::{FocusHandle, KeyDownEvent, Modifiers};
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::Icon;
use gpui_kit::{
    App, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::theme::kbd_focus::{KbdDynamicBoundsTracker, KbdScrollTarget};
use crate::theme::{DesktopPalette, apply_scale, cjk_inline_label, height, motion, scale, space};
use crate::tools::bitlocker_card::{
    BitLockerCardProps, PendingBitLockerPrompt, SecretInput, render_bitlocker_card,
};
use crate::tools::runbook_card::{
    CancelRunbookRunFn, ExportRunbookFn, OpenRunbookFn, RunRunbookStepFn, RunbookCardCallbacks,
    RunbookCardProps, RunbookStepUi, ToggleRunbookConfirmFn, ToggleRunbookOutputFn,
    render_runbook_card,
};
use crate::tools::sys_overview::{SysOverviewProps, render_sys_overview_card};
use crate::tools::web_search_bar::{WebSearchBarProps, render_web_search_bar};
use crate::workbench::markdown_view::{
    render_copyable_text_block, render_copyable_text_block_inert,
};

pub type ToggleKeyFn = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type ToggleDetailsFn = Rc<dyn Fn(&mut Window, &mut App)>;
pub type HoverWarningFn = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;

pub struct SpecialToolDispatchProps<'a> {
    pub session_id: &'a str,
    pub entry_id: &'a str,
    pub call_id: &'a str,
    pub view: &'a SpecialToolView,
    pub pending_bitlocker: Option<PendingBitLockerPrompt>,
    pub secret_input: Option<Entity<SecretInput>>,
    pub runbook_steps: &'a [RunbookStepUi<'a>],
    pub codemode_images: &'a [Option<std::sync::Arc<gpui::Image>>],
    pub details_expanded: bool,
    pub warning_hovered: bool,
    pub transparency_enabled: bool,
    pub scale_factor: f32,
    pub running_light_allowed: bool,
    pub started_at: Option<Instant>,
    pub animate_enter: bool,
    pub export_mode: bool,
    pub kbd_focus_style: KeyboardFocusStyleDto,
    pub scroll_handle: Option<KbdScrollTarget>,
}

/// Unified dispatcher for the 4 standalone special persistent components
/// (`sys(overview)`, `bitlocker(unlock/decrypt)`, `runbook`, `web_search`).
#[allow(clippy::too_many_arguments)]
pub fn render_special_tool_component<V: 'static>(
    props: SpecialToolDispatchProps<'_>,
    client: ClientHandle,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle_details: ToggleDetailsFn,
    on_hover_warning: HoverWarningFn,
    on_open_runbook: OpenRunbookFn,
    on_export_runbook: ExportRunbookFn,
    on_run_runbook_step: RunRunbookStepFn,
    on_cancel_runbook_run: CancelRunbookRunFn,
    on_toggle_runbook_confirm: ToggleRunbookConfirmFn,
    on_toggle_runbook_output: ToggleRunbookOutputFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    on_error_notice: impl Fn(String, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let enter_key = format!("{}:{}:{}", props.session_id, props.entry_id, props.call_id);
    let animate_enter = props.animate_enter;
    let card_el = match props.view {
        SpecialToolView::SysOverview {
            status,
            title,
            summary,
            raw,
            fields,
            errors,
            machine,
            cpu,
            cores,
            memory,
            capacity,
            uptime,
            ..
        } => render_sys_overview_card(
            SysOverviewProps {
                call_id: props.call_id,
                status: *status,
                title,
                summary,
                raw,
                machine,
                uptime,
                cpu_pct: *cpu,
                cores: *cores,
                memory_pct: *memory,
                capacity,
                fields,
                errors,
                details_expanded: props.details_expanded,
                running_light_allowed: props.running_light_allowed,
            },
            mono_family,
            palette,
            is_copied_fn,
            on_toggle_details,
            on_mark_copied,
            window,
            cx,
        ),
        SpecialToolView::Runbook {
            status,
            title,
            summary,
            raw,
            fields,
            commands,
            level,
            delivery,
            machine_matched,
            exec_available,
            exec_disabled,
            elevated,
            legacy_engine,
            errors,
            deprecated,
            deprecated_reason,
            ..
        } => {
            let resolved_elevated = (*elevated).or_else(|| client.snapshot().elevated);
            let shell_client = client.clone();
            let shell_err = on_error_notice.clone();
            let shell_view = cx.entity().downgrade();
            let on_open_pwsh_shell = Rc::new(move |_: &mut Window, app: &mut App| {
                let c = shell_client.clone();
                let err_cb = shell_err.clone();
                let weak = shell_view.clone();
                app.spawn(async move |async_cx| {
                    if let Err(err) = c.open_pwsh_shell().await {
                        let msg = err.to_string();
                        let _ = weak.update(async_cx, |_, cx| {
                            err_cb(msg, cx);
                        });
                    }
                })
                .detach();
            });
            render_runbook_card(
                RunbookCardProps {
                    call_id: props.call_id,
                    entry_id: props.entry_id,
                    status: *status,
                    title,
                    summary,
                    raw,
                    fields,
                    commands,
                    step_states: props.runbook_steps,
                    level,
                    machine_matched: *machine_matched,
                    exec_available: *exec_available,
                    exec_disabled: *exec_disabled,
                    elevated: resolved_elevated,
                    legacy_engine: *legacy_engine,
                    delivery: delivery.as_ref(),
                    errors,
                    details_expanded: props.details_expanded,
                    running_light_allowed: props.running_light_allowed,
                    export_mode: props.export_mode,
                    kbd_focus_style: props.kbd_focus_style,
                    scroll_handle: props.scroll_handle,
                    deprecated: *deprecated,
                    deprecated_reason: deprecated_reason.as_deref(),
                },
                mono_family,
                palette,
                is_copied_fn,
                RunbookCardCallbacks {
                    on_toggle_details,
                    on_open_runbook,
                    on_export_runbook,
                    on_open_pwsh_shell,
                    on_run_step: on_run_runbook_step,
                    on_cancel_run: on_cancel_runbook_run,
                    on_toggle_confirm: on_toggle_runbook_confirm,
                    on_toggle_output: on_toggle_runbook_output,
                },
                on_mark_copied,
                window,
                cx,
            )
        }
        SpecialToolView::WebSearch {
            status,
            title,
            summary,
            queries,
            successful,
            fields,
            errors,
            ..
        } => render_web_search_bar(
            WebSearchBarProps {
                call_id: props.call_id,
                status: *status,
                title,
                summary,
                queries,
                successful: *successful,
                fields,
                errors,
                expanded: props.details_expanded,
                warning_hovered: props.warning_hovered,
                running_light_allowed: props.running_light_allowed,
                started_at: props.started_at,
            },
            palette,
            props.transparency_enabled,
            props.scale_factor,
            on_toggle_details,
            on_hover_warning,
            window,
            cx,
        ),
        SpecialToolView::BitLocker {
            status,
            title,
            summary,
            raw,
            fields,
            errors,
            scope,
            volumes,
            ..
        } => render_bitlocker_card(
            BitLockerCardProps {
                session_id: props.session_id,
                call_id: props.call_id,
                status: *status,
                title,
                summary,
                raw,
                scope,
                volumes,
                fields,
                errors,
                pending: props.pending_bitlocker,
                secret_input: props.secret_input,
                details_expanded: props.details_expanded,
                running_light_allowed: props.running_light_allowed,
            },
            client,
            mono_family,
            palette,
            is_copied_fn,
            on_toggle_details,
            on_mark_copied,
            on_error_notice,
            window,
            cx,
        ),
        SpecialToolView::Codemode {
            status,
            title,
            summary,
            raw,
            code,
            line_count,
            calls,
            errors,
            elapsed_ms,
            streaming_code,
            ..
        } => {
            let expanded_nested: std::collections::BTreeSet<(String, String)> = if props.export_mode
            {
                calls
                    .iter()
                    .map(|c| (props.call_id.to_owned(), c.id.clone()))
                    .collect()
            } else {
                std::collections::BTreeSet::new()
            };
            codemode_card::render_codemode_card(
                codemode_card::CodemodeCardProps {
                    group_key: props.call_id,
                    call_id: props.call_id,
                    status: *status,
                    title,
                    summary,
                    raw,
                    code,
                    line_count: *line_count,
                    calls,
                    errors,
                    elapsed_ms: *elapsed_ms,
                    streaming_code: *streaming_code,
                    images: props.codemode_images,
                    script_index: 0,
                    script_total: 1,
                    source_expanded: props.details_expanded,
                    expanded_nested: &expanded_nested,
                    running_light_allowed: props.running_light_allowed,
                    slide_opacity: 1.0,
                    slide_dx: px(0.0),
                },
                mono_family,
                palette,
                is_copied_fn,
                on_toggle_details,
                Rc::new(|_, _, _| {}),
                Rc::new(|_, _, _| {}),
                Rc::new(|_, _, _, _| {}),
                on_mark_copied,
                window,
                cx,
            )
        }
    };
    motion::animate_card_enter(enter_key, card_el, animate_enter, window, cx)
}

pub fn render_empty_tool_placeholder() -> impl IntoElement {
    div()
}

/// Builds a window-selectable plain text run themed with the active desktop palette so users can
/// drag-select and copy (`Ctrl+C`) any text inside tool cards.
pub(crate) fn selectable_tool_text(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    palette: &DesktopPalette,
) -> gpui_kit::base::SelectableText {
    gpui_kit::base::SelectableText::new(id.into(), text)
        .selection_color(palette.accent_solid.opacity(0.32))
}

/// Renders a semantic-icon-only notice/error row matching `.pen` (`14px` icon in semantic color +
/// `12/16px` `text_secondary` text).
pub(crate) fn render_tool_notice_line(
    icon: IconName,
    icon_color: gpui_kit::Hsla,
    text: impl Into<SharedString>,
    palette: &DesktopPalette,
) -> gpui_kit::Div {
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(space::INLINE)
        .child(
            div()
                .pt(px(2.0))
                .flex_shrink_0()
                .child(Icon::new(icon).size(px(14.0)).text_color(icon_color)),
        )
        .child(
            apply_scale(div(), scale::CAPTION)
                .flex_1()
                .min_w_0()
                .text_color(palette.text_secondary)
                .child(text.into()),
        )
}

/// Interactive variant of [`render_tool_notice_line`] whose notice text supports mouse drag
/// selection and `Ctrl+C` copy.
pub(crate) fn render_selectable_tool_notice_line(
    text_id: impl Into<SharedString>,
    icon: IconName,
    icon_color: gpui_kit::Hsla,
    text: impl Into<SharedString>,
    palette: &DesktopPalette,
) -> gpui_kit::Div {
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(space::INLINE)
        .child(
            div()
                .pt(px(2.0))
                .flex_shrink_0()
                .child(Icon::new(icon).size(px(14.0)).text_color(icon_color)),
        )
        .child(
            apply_scale(div(), scale::CAPTION)
                .flex_1()
                .min_w_0()
                .cursor_text()
                .text_color(palette.text_secondary)
                .child(selectable_tool_text(text_id, text, palette)),
        )
}

/// Estimates display width of a `12px` (`$font-caption`) field label in logical pixels.
fn estimate_caption_label_px(label: &str) -> f32 {
    label
        .chars()
        .map(|c| if c.is_ascii() { 6.0 } else { 12.2 })
        .sum()
}

/// Computes aligned label column width matching `cst-pilot-desktop.pen`:
/// `72px` for `<= 3` CJK chars (`E9dWo9`), `84px` for `4` CJK chars (`VM8ko`/`VwO1J`),
/// and bounded up to `112px` (`100px` for `C:\pagefile.sys` in `cvs70 > BMZLr`).
pub(crate) fn aligned_label_col_px<'a>(rows: impl IntoIterator<Item = &'a FieldRow>) -> f32 {
    let max_w = rows
        .into_iter()
        .map(|r| estimate_caption_label_px(r.label.trim()))
        .fold(0.0_f32, f32::max);
    if max_w <= 38.0 {
        72.0
    } else if max_w <= 54.0 {
        84.0
    } else {
        (max_w + 10.0).ceil().clamp(84.0, 112.0)
    }
}

pub(crate) type DetailsToggleCallback = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct DetailsToggleKbd {
    pub focus: FocusHandle,
    pub tracker: KbdDynamicBoundsTracker,
    pub bounds_key: SharedString,
    pub on_kbd_activate: DetailsToggleCallback,
    pub on_mouse_click: DetailsToggleCallback,
}

/// Shared bottom `"详情"` toggle + fixed-label-aligned expanded body (`BMZLr` / `ctR8B`) for special tool cards.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_special_details_section<V: 'static>(
    toggle_id: SharedString,
    a11y_label: &'static str,
    expanded: bool,
    call_capsule: Option<&str>,
    fields: &[FieldRow],
    errors: &[String],
    error_is_danger: bool,
    raw_block_id: SharedString,
    raw: &str,
    left_footer: Option<gpui_kit::AnyElement>,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle: ToggleDetailsFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Option<gpui_kit::Div> {
    render_special_details_section_with_kbd(
        toggle_id,
        a11y_label,
        expanded,
        call_capsule,
        fields,
        errors,
        error_is_danger,
        raw_block_id,
        raw,
        left_footer,
        None,
        mono_family,
        palette,
        is_copied_fn,
        on_toggle,
        on_mark_copied,
        window,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_special_details_section_with_kbd<V: 'static>(
    toggle_id: SharedString,
    a11y_label: &'static str,
    expanded: bool,
    call_capsule: Option<&str>,
    fields: &[FieldRow],
    errors: &[String],
    error_is_danger: bool,
    raw_block_id: SharedString,
    raw: &str,
    left_footer: Option<gpui_kit::AnyElement>,
    details_kbd: Option<DetailsToggleKbd>,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle: ToggleDetailsFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Option<gpui_kit::Div> {
    let has_raw = !raw.trim().is_empty();
    let fields = fields
        .iter()
        .filter(|row| !row.label.trim().is_empty() && !row.value.trim().is_empty());
    let has_details =
        call_capsule.is_some() || fields.clone().next().is_some() || !errors.is_empty() || has_raw;
    if left_footer.is_none() && !has_details {
        return None;
    }

    let mut wrapper = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(space::COMPONENT)
        .child(div().w_full().h(px(1.0)).bg(palette.border_subtle));

    let mut bar = div()
        .w_full()
        .h(height::INLINE)
        .flex()
        .items_center()
        .gap(space::COMPONENT);
    if let Some(left) = left_footer {
        bar = bar.justify_between().child(left);
    } else {
        bar = bar.justify_end();
    }

    let collapse_id = SharedString::from(format!("special-details-{toggle_id}"));
    if has_details {
        let chev_id = toggle_id.clone();
        let on_toggle_click = Rc::clone(&on_toggle);
        let on_toggle_key = Rc::clone(&on_toggle);
        let mut details_btn = apply_scale(div(), scale::CAPTION)
            .id(toggle_id.clone())
            .test_support()
            .a11y_toggle_button(toggle_id, a11y_label, expanded)
            .h(height::INLINE)
            .flex()
            .items_center()
            .gap(space::TIGHT)
            .flex_shrink_0()
            .text_color(palette.text_secondary)
            .hover(|s| s.text_color(palette.text_primary));
        if let Some(kbd) = details_kbd {
            let tr = kbd.tracker;
            let key = kbd.bounds_key;
            let on_kbd = kbd.on_kbd_activate;
            let on_mouse = kbd.on_mouse_click;
            details_btn = details_btn
                .track_focus(&kbd.focus)
                .tab_index(0)
                .on_prepaint(move |bounds, _, _| tr.set(key.clone(), bounds))
                .on_click(move |_, w, cx| {
                    (on_mouse)(w, cx);
                    (on_toggle_click)(w, cx);
                })
                .on_key_down(move |ev: &KeyDownEvent, w, cx| {
                    if ev.keystroke.modifiers == Modifiers::default()
                        && !ev.is_held
                        && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        (on_kbd)(w, cx);
                        (on_toggle_key)(w, cx);
                    }
                });
        } else {
            details_btn = details_btn.on_click(move |_, w, cx| (on_toggle_click)(w, cx));
        }
        bar = bar.child(details_btn.child(cjk_inline_label("详情")).child(
            motion::animated_chevron(
                chev_id,
                expanded,
                false,
                px(12.0),
                palette.text_secondary,
                window,
                cx,
            ),
        ));
    }

    wrapper = wrapper.child(bar);

    if has_details
        && let Some(animated_details) = motion::animated_collapse_with_exit(
            collapse_id,
            expanded,
            window,
            cx,
            |interactive, window, cx| {
                let mut detail_col = div().w_full().flex().flex_col().gap(space::COMPONENT);
                if let Some(cap) = call_capsule {
                    let cap_div = apply_scale(div(), scale::CAPTION)
                        .font_family(mono_family.clone())
                        .text_color(palette.text_secondary);
                    detail_col = detail_col.child(if interactive {
                        cap_div.cursor_text().child(selectable_tool_text(
                            format!("{raw_block_id}-capsule"),
                            cap.to_owned(),
                            palette,
                        ))
                    } else {
                        cap_div.child(SharedString::from(cap.to_owned()))
                    });
                }

                if fields.clone().next().is_some() {
                    let label_w = aligned_label_col_px(fields.clone());
                    let tabular = motion::tabular_nums_features();
                    let mut rows_col = div().w_full().flex().flex_col().gap(space::TIGHT);
                    for (row_idx, row) in fields.enumerate() {
                        let label_div = apply_scale(div(), scale::CAPTION)
                            .w(px(label_w))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary);
                        let value_div = apply_scale(div(), scale::CAPTION)
                            .flex_1()
                            .min_w_0()
                            .pb(space::MICRO)
                            .font_features(tabular.clone())
                            .text_color(palette.text_primary);
                        rows_col = rows_col.child(
                            div()
                                .w_full()
                                .min_h(px(20.0))
                                .flex()
                                .items_start()
                                .gap(space::COMPONENT)
                                .child(if interactive {
                                    label_div.cursor_text().child(selectable_tool_text(
                                        format!("{raw_block_id}-field-k-{row_idx}"),
                                        row.label.clone(),
                                        palette,
                                    ))
                                } else {
                                    label_div.child(cjk_inline_label(row.label.clone()))
                                })
                                .child(if interactive {
                                    value_div.cursor_text().child(selectable_tool_text(
                                        format!("{raw_block_id}-field-v-{row_idx}"),
                                        row.value.clone(),
                                        palette,
                                    ))
                                } else {
                                    value_div.child(SharedString::from(row.value.clone()))
                                }),
                        );
                    }
                    detail_col = detail_col.child(rows_col);
                }

                for (err_idx, err) in errors.iter().enumerate() {
                    let (err_icon, err_color) = if error_is_danger {
                        (IconName::CircleAlert, palette.status_danger)
                    } else {
                        (IconName::TriangleAlert, palette.status_warning)
                    };
                    detail_col = detail_col.child(if interactive {
                        render_selectable_tool_notice_line(
                            format!("{raw_block_id}-err-{err_idx}"),
                            err_icon,
                            err_color,
                            err.clone(),
                            palette,
                        )
                    } else {
                        render_tool_notice_line(err_icon, err_color, err.clone(), palette)
                    });
                }

                if has_raw {
                    if interactive {
                        let copied = is_copied_fn(raw_block_id.as_ref());
                        detail_col = detail_col.child(render_copyable_text_block(
                            raw_block_id,
                            raw.to_owned(),
                            true,
                            mono_family,
                            copied,
                            palette,
                            on_mark_copied,
                            window,
                            cx,
                        ));
                    } else {
                        detail_col = detail_col.child(render_copyable_text_block_inert(
                            raw.to_owned(),
                            true,
                            mono_family,
                            palette,
                        ));
                    }
                }

                detail_col.into_any_element()
            },
        )
    {
        wrapper = wrapper.child(animated_details);
    }

    Some(wrapper)
}
