use std::time::{SystemTime, UNIX_EPOCH};

use cst_client::ClientHandle;
pub use cst_client::bitlocker::PendingBitLockerPrompt;
use cst_client::bitlocker::{BitLockerRequestKind, pending_bitlocker_requests};
use cst_client::tool_presenter::{FieldRow, SpecialStatus, SpecialVolumeView};
use gpui::{ClipboardItem, CursorStyle};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::{
    Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};
use serde_json::Value;

use crate::accessibility::A11yElementExt as _;
use crate::theme::{
    DesktopPalette, apply_scale, cjk_inline_label, height, icon, motion, radius, scale, space,
};
use crate::tools::{
    render_selectable_tool_notice_line, render_special_details_section, selectable_tool_text,
};
use gpui::relative;

pub use super::secret_input::{MAX_RECOVERY_PASSWORD_BYTES, SecretInput, SecretInputEvent};

/// Finds a pending interaction for exactly this tool call (verifying `entry_id` when available).
pub fn find_pending_bitlocker_request(
    bitlocker_snapshot: Option<&Value>,
    tool_call_id: &str,
    entry_id: Option<&str>,
    has_result: bool,
) -> Option<PendingBitLockerPrompt> {
    if has_result {
        return None;
    }
    pending_bitlocker_requests(bitlocker_snapshot).find(|request| {
        request.tool_call_id == tool_call_id
            && match (request.entry_id.as_deref(), entry_id) {
                (Some(req_entry), Some(cur_entry))
                    if !req_entry.trim().is_empty() && !cur_entry.trim().is_empty() =>
                {
                    req_entry == cur_entry
                }
                _ => true,
            }
    })
}

pub struct BitLockerCardProps<'a> {
    pub session_id: &'a str,
    pub call_id: &'a str,
    pub status: SpecialStatus,
    pub title: &'a str,
    pub summary: &'a str,
    pub raw: &'a str,
    pub scope: &'a str,
    pub volumes: &'a [SpecialVolumeView],
    pub fields: &'a [FieldRow],
    pub errors: &'a [String],
    pub pending: Option<PendingBitLockerPrompt>,
    pub secret_input: Option<Entity<SecretInput>>,
    pub details_expanded: bool,
    pub running_light_allowed: bool,
}

#[derive(Default)]
struct BitLockerCountdownState {
    scheduled_for_request: Option<String>,
    tick_task: Option<gpui::Task<()>>,
}

#[derive(Default)]
struct BitLockerActionGuard {
    in_flight_request: Option<String>,
}

/// Renders the standalone BitLocker Controlled Interaction & Result Card (`bitlocker` `unlock / decrypt`,
/// `cst-pilot-desktop.pen` `ABn8j`).
#[allow(clippy::too_many_arguments)]
pub fn render_bitlocker_card<V: 'static>(
    props: BitLockerCardProps<'_>,
    client: ClientHandle,
    mono_family: SharedString,
    palette: &DesktopPalette,
    is_copied_fn: &dyn Fn(&str) -> bool,
    on_toggle_details: crate::tools::ToggleDetailsFn,
    on_mark_copied: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + Clone + 'static,
    on_error_notice: impl Fn(String, &mut Context<V>) + Clone + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) -> gpui_kit::AnyElement {
    let now = now_epoch_ms();
    let pending_expired = props
        .pending
        .as_ref()
        .is_some_and(|p| p.expires_at_ms > 0 && now >= p.expires_at_ms);

    let countdown_state = window.use_keyed_state(
        SharedString::from(format!("bitlocker-countdown-{}", props.call_id)),
        cx,
        |_, _| BitLockerCountdownState::default(),
    );
    let action_guard = window.use_keyed_state(
        SharedString::from(format!("bitlocker-action-guard-{}", props.call_id)),
        cx,
        |_, _| BitLockerActionGuard::default(),
    );

    if pending_expired && let Some(ref si) = props.secret_input {
        si.update(cx, |s, cx| {
            if !s.is_empty() || !s.is_disabled() {
                s.clear(cx);
                s.set_disabled(true, cx);
            }
            let focus = s.focus_handle(cx);
            if focus.is_focused(window) {
                window.defer(cx, move |window, cx| {
                    if focus.is_focused(window) {
                        window.blur(cx);
                    }
                });
            }
        });
    }

    // Wake once per second on second boundaries while active 180s countdown is running;
    // freezes at 0 FPS once resolved or expired instead of polling every VSync frame.
    let countdown_display = props.pending.as_ref().and_then(|p| {
        if p.expires_at_ms == 0 {
            return None;
        }
        if p.expires_at_ms > now {
            let expires_at_ms = p.expires_at_ms;
            let req_id = p.request_id.clone();
            countdown_state.update(cx, |st, cx| {
                if st.scheduled_for_request.as_deref() != Some(req_id.as_str())
                    || st.tick_task.is_none()
                {
                    st.scheduled_for_request = Some(req_id);
                    st.tick_task = Some(cx.spawn_in(window, async move |weak, cx| {
                        loop {
                            let now_ms = now_epoch_ms();
                            if now_ms >= expires_at_ms {
                                break;
                            }
                            let rem_ms = expires_at_ms.saturating_sub(now_ms);
                            let wait_ms = ((rem_ms - 1) % 1000) + 1;
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(wait_ms.max(50)))
                                .await;
                            let alive = weak
                                .update_in(cx, |_, window, _| {
                                    if window.is_visible() {
                                        window.refresh();
                                    }
                                })
                                .is_ok();
                            if !alive {
                                break;
                            }
                        }
                        let _ = weak.update_in(cx, |st, window, _| {
                            st.tick_task = None;
                            window.refresh();
                        });
                    }));
                }
            });
            let rem = p.expires_at_ms.saturating_sub(now).div_ceil(1000);
            let mins = rem / 60;
            let secs = rem % 60;
            let color = if rem <= 30 {
                palette.status_warning
            } else {
                palette.text_secondary
            };
            Some((format!("剩余 {mins:02}:{secs:02}"), color))
        } else {
            countdown_state.update(cx, |st, _| {
                st.tick_task = None;
            });
            Some(("请求已过期".to_owned(), palette.text_secondary))
        }
    });
    if props.pending.is_none() {
        countdown_state.update(cx, |st, _| {
            st.scheduled_for_request = None;
            st.tick_task = None;
        });
        action_guard.update(cx, |g, _| {
            g.in_flight_request = None;
        });
    }

    let has_pending_ui = props.pending.is_some();
    let is_decrypt = props.scope == "decrypt"
        || props
            .pending
            .as_ref()
            .is_some_and(|p| p.kind == BitLockerRequestKind::Decrypt);

    let is_unknown = !has_pending_ui
        && (props.status == SpecialStatus::Unknown
            || (props.status == SpecialStatus::Success && props.volumes.is_empty()));

    let (status_label, status_color, status_text_color, status_icon) = if has_pending_ui {
        if pending_expired {
            (
                "已过期",
                palette.status_warning,
                palette.status_warning,
                IconName::Clock3,
            )
        } else if props
            .pending
            .as_ref()
            .is_some_and(|p| p.kind == BitLockerRequestKind::Password)
        {
            (
                "等待输入",
                palette.text_secondary,
                palette.text_secondary,
                IconName::Clock3,
            )
        } else {
            (
                "等待确认",
                palette.text_secondary,
                palette.text_secondary,
                IconName::Clock3,
            )
        }
    } else if is_unknown {
        (
            "结果未确认",
            palette.status_warning,
            palette.status_warning,
            IconName::CircleAlert,
        )
    } else {
        match props.status {
            SpecialStatus::Pending | SpecialStatus::Running => (
                "处理中",
                palette.text_secondary,
                palette.text_secondary,
                IconName::LoaderCircle,
            ),
            SpecialStatus::Success => {
                if props.volumes.iter().any(|v| v.conversion_code == Some(3)) {
                    (
                        "解密中",
                        palette.accent_ink,
                        palette.text_secondary,
                        IconName::LoaderCircle,
                    )
                } else if props.volumes.iter().any(|v| v.conversion_code == Some(2)) {
                    (
                        "加密中",
                        palette.accent_ink,
                        palette.text_secondary,
                        IconName::LoaderCircle,
                    )
                } else {
                    (
                        "已完成",
                        palette.status_success,
                        palette.text_secondary,
                        IconName::CircleCheck,
                    )
                }
            }
            SpecialStatus::Degraded => (
                "部分完成",
                palette.status_warning,
                palette.text_secondary,
                IconName::CircleAlert,
            ),
            SpecialStatus::Cancelled => (
                "已取消",
                palette.text_muted,
                palette.text_secondary,
                IconName::Clock3,
            ),
            SpecialStatus::Interrupted => (
                "已中断",
                palette.status_warning,
                palette.text_secondary,
                IconName::CircleAlert,
            ),
            SpecialStatus::Error => (
                "执行失败",
                palette.status_danger,
                palette.text_secondary,
                IconName::CircleX,
            ),
            SpecialStatus::Unknown => (
                "结果未确认",
                palette.status_warning,
                palette.status_warning,
                IconName::CircleAlert,
            ),
        }
    };

    let right_status = div()
        .flex()
        .items_center()
        .gap(space::TIGHT)
        .flex_shrink_0()
        .child(if status_icon == IconName::LoaderCircle {
            motion::animated_spinner(
                format!("bitlocker-spin-{}", props.call_id),
                px(12.0),
                status_color,
                props.running_light_allowed,
                window,
                cx,
            )
        } else {
            Icon::new(status_icon)
                .size(px(12.0))
                .text_color(status_color)
                .into_any_element()
        })
        .child(
            div()
                .id(SharedString::from(format!(
                    "bitlocker-status-label-{}",
                    props.call_id
                )))
                .test_support()
                .child(motion::animated_status_label(
                    format!("bitlocker-status-anim-{}", props.call_id),
                    status_label,
                    false,
                    cx.background_executor().now(),
                    status_text_color,
                    palette.text_primary,
                    scale::CAPTION,
                    window,
                    cx,
                )),
        );

    let header_title = if !props.title.trim().is_empty() {
        props.title.to_owned()
    } else if is_decrypt {
        "关闭 BitLocker".to_owned()
    } else if let Some(ref p) = props.pending
        && !p.drive.is_empty()
    {
        format!("解锁 {}", p.drive)
    } else {
        "BitLocker 卷操作".to_owned()
    };
    let header_icon = if is_decrypt {
        IconName::Shield
    } else {
        IconName::LockKeyhole
    };

    let mut card = div()
        .id(SharedString::from(format!(
            "special-bitlocker-card-{}",
            props.call_id
        )))
        .test_support()
        .a11y_region(
            SharedString::from(format!("bitlocker-card-{}", props.call_id)),
            header_title.clone(),
        )
        .w_full()
        .p(space::SECTION)
        .rounded(radius::SPECIAL)
        .border_1()
        .border_color(palette.border_subtle)
        .bg(palette.bg_special)
        .flex()
        .flex_col()
        .gap(space::SECTION)
        .child(
            div()
                .h(height::COMPACT)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::COMPONENT)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::INLINE)
                        .min_w_0()
                        .child(
                            Icon::new(header_icon)
                                .size(icon::LG)
                                .text_color(palette.text_primary),
                        )
                        .child(
                            apply_scale(div(), scale::BODY_MEDIUM)
                                .truncate()
                                .text_color(palette.text_primary)
                                .child(cjk_inline_label(header_title)),
                        ),
                )
                .child(right_status),
        );

    // 1. Active Pending Interaction (`password` / `parameter` / `decrypt`)
    if let Some(pending) = props.pending {
        if !pending.prompt.trim().is_empty() {
            card = card.child(
                apply_scale(div(), scale::UI)
                    .text_color(if is_decrypt {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .child(SharedString::from(pending.prompt.clone())),
            );
        }

        let countdown_el = countdown_display.map(|(txt, col)| {
            apply_scale(div(), scale::CAPTION)
                .font_features(motion::tabular_nums_features())
                .text_color(col)
                .flex_shrink_0()
                .child(SharedString::from(txt))
        });

        if pending.kind == BitLockerRequestKind::Password
            && let Some(secret_entity) = props.secret_input
        {
            // Optional `24px` Recovery Key ID row (`yD9G3`)
            if let Some(key_id) = pending.recovery_key_id {
                let key_id_copy = key_id.clone();
                card = card.child(
                    div()
                        .w_full()
                        .h(height::INLINE)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::COMPONENT)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::COMPONENT)
                                .min_w_0()
                                .child(
                                    apply_scale(div(), scale::CAPTION)
                                        .flex_shrink_0()
                                        .text_color(palette.text_secondary)
                                        .child("密钥 ID"),
                                )
                                .child(
                                    apply_scale(div(), scale::CAPTION)
                                        .truncate()
                                        .font_family(mono_family.clone())
                                        .text_color(palette.text_primary)
                                        .child(SharedString::from(key_id)),
                                ),
                        )
                        .child({
                            let copy_key_btn_id = SharedString::from(format!(
                                "bitlocker-copy-key-id-{}",
                                props.call_id
                            ));
                            let copied = is_copied_fn(copy_key_btn_id.as_ref());
                            let mark_cb = on_mark_copied.clone();
                            let cid_click = copy_key_btn_id.clone();
                            let motion_id = copy_key_btn_id.clone();
                            div()
                                .id(copy_key_btn_id.clone())
                                .test_support()
                                .a11y_button(copy_key_btn_id, "复制密钥 ID")
                                .w(height::INLINE)
                                .h(height::INLINE)
                                .flex_shrink_0()
                                .rounded(radius::CONTROL)
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(palette.bg_item_hover))
                                .on_click(cx.listener(move |view, _, w, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        key_id_copy.clone(),
                                    ));
                                    mark_cb(view, cid_click.clone(), w, cx);
                                }))
                                .child(motion::animated_copy_icon(
                                    motion_id,
                                    copied,
                                    px(14.0),
                                    if copied {
                                        palette.status_success
                                    } else {
                                        palette.text_secondary
                                    },
                                    window,
                                    cx,
                                ))
                        }),
                );
            }

            let si_submit = secret_entity.clone();
            let si_cancel = secret_entity.clone();

            card = card
                .child(secret_entity)
                // `32px` Action bar (`h1sNW`): left `[次按钮 (px: 12px, border_strong, "取消")] + [主按钮 (px: 16px, accent_solid, "解锁")]` | right `剩余 MM:SS`
                .child(
                    div()
                        .w_full()
                        .h(height::CONTROL)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::COMPONENT)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::INLINE)
                                .opacity(if pending_expired { 0.45 } else { 1.0 })
                                .child(
                                    apply_scale(div(), scale::UI)
                                        .id(SharedString::from(format!(
                                            "bitlocker-cancel-btn-{}",
                                            props.call_id
                                        )))
                                        .test_support()
                                        .a11y_button(
                                            SharedString::from(format!(
                                                "bitlocker-cancel-btn-{}",
                                                props.call_id
                                            )),
                                            "取消",
                                        )
                                        .h(height::CONTROL)
                                        .px(space::COMPONENT)
                                        .rounded(radius::CONTROL)
                                        .border_1()
                                        .border_color(palette.border_strong)
                                        .bg(palette.bg_workspace)
                                        .text_color(palette.text_primary)
                                        .flex()
                                        .items_center()
                                        .hover(move |s| {
                                            if pending_expired {
                                                s
                                            } else {
                                                s.bg(palette.bg_surface)
                                            }
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            if pending_expired {
                                                return;
                                            }
                                            si_cancel.update(cx, |_, cx| {
                                                cx.emit(SecretInputEvent::CancelRequested);
                                            });
                                        }))
                                        .child(cjk_inline_label("取消")),
                                )
                                .child(
                                    apply_scale(div(), scale::UI_MEDIUM)
                                        .id(SharedString::from(format!(
                                            "bitlocker-unlock-submit-btn-{}",
                                            props.call_id
                                        )))
                                        .test_support()
                                        .a11y_button(
                                            SharedString::from(format!(
                                                "bitlocker-submit-btn-{}",
                                                props.call_id
                                            )),
                                            "解锁",
                                        )
                                        .h(height::CONTROL)
                                        .px(space::SECTION)
                                        .rounded(radius::CONTROL)
                                        .bg(palette.accent_solid)
                                        .text_color(palette.text_on_accent)
                                        .flex()
                                        .items_center()
                                        .hover(move |s| {
                                            if pending_expired {
                                                s
                                            } else {
                                                s.bg(palette.accent_hover)
                                            }
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            if pending_expired {
                                                return;
                                            }
                                            si_submit.update(cx, |_, cx| {
                                                cx.emit(SecretInputEvent::SubmitRequested);
                                            });
                                        }))
                                        .child(cjk_inline_label("解锁")),
                                ),
                        )
                        .children(countdown_el),
                )
                // External recovery key lookup link (`x2GW4`)
                .child(
                    div().w_full().flex().items_center().child(
                        apply_scale(div(), scale::CAPTION)
                            .id(SharedString::from(format!(
                                "bitlocker-recovery-link-{}",
                                props.call_id
                            )))
                            .test_support()
                            .a11y_link(
                                SharedString::from(format!(
                                    "bitlocker-recovery-link-{}",
                                    props.call_id
                                )),
                                "查找恢复密钥",
                            )
                            .h(px(20.0))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .text_color(palette.text_secondary)
                            .hover(|s| s.text_color(palette.accent_ink))
                            .on_click(|_, _, _| {
                                crate::shell::open_url_in_trusted_browser(
                                    "https://aka.ms/myrecoverykey",
                                );
                            })
                            .child(cjk_inline_label("查找恢复密钥"))
                            .child(
                                Icon::new(IconName::ExternalLink)
                                    .size(px(12.0))
                                    .text_color(palette.text_secondary),
                            ),
                    ),
                );
        } else if pending.kind != BitLockerRequestKind::Password {
            // `parameter` (AI-prefilled local confirmation) or `decrypt` (turn off encryption confirmation)
            let target_volumes: Vec<SpecialVolumeView> = if props.volumes.is_empty() {
                pending
                    .targets
                    .iter()
                    .map(|target| target.to_volume_view())
                    .collect()
            } else {
                Vec::new()
            };
            let effective_volumes = if !props.volumes.is_empty() {
                props.volumes
            } else {
                target_volumes.as_slice()
            };

            if is_decrypt {
                if pending.prompt.trim().is_empty() {
                    card = card.child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_primary)
                            .child("将解除加密保护，完成后移除保护器。"),
                    );
                }
            } else if pending.prompt.trim().is_empty() {
                card = card.child(
                    apply_scale(div(), scale::CAPTION)
                        .text_color(palette.text_primary)
                        .child("将使用工具参数中的恢复密码。凭据可能已进入模型上下文并发送给提供商，原用户消息也可能留在本地草稿或收件箱。确认后只解锁，不关闭加密。"),
                );
            }
            if !effective_volumes.is_empty() {
                card = card.child(render_volume_rows(
                    props.call_id,
                    effective_volumes,
                    palette,
                    window,
                    cx,
                ));
            }
            if is_decrypt {
                card = card.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(space::TIGHT)
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .text_color(palette.text_secondary)
                                .child("仅处理清单内目标。"),
                        )
                        .child(
                            apply_scale(div(), scale::CAPTION)
                                .text_color(palette.text_secondary)
                                .child("部分失败不自动回滚。"),
                        ),
                );
            }

            let sid_cancel = props.session_id.to_owned();
            let rid_cancel = pending.request_id.clone();
            let client_cancel = client.clone();
            let err_cancel_cb = on_error_notice.clone();
            let guard_cancel = action_guard.clone();

            let sid_confirm = props.session_id.to_owned();
            let rid_confirm = pending.request_id.clone();
            let client_confirm = client;
            let err_confirm_cb = on_error_notice;
            let guard_confirm = action_guard;
            let action_busy = guard_confirm.read(cx).in_flight_request.as_deref()
                == Some(pending.request_id.as_str());
            let action_disabled = pending_expired || action_busy;

            card = card.child(
                div()
                    .w_full()
                    .h(height::CONTROL)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::COMPONENT)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::INLINE)
                            .child(
                                apply_scale(div(), scale::UI)
                                    .id(SharedString::from(format!(
                                        "bitlocker-cancel-btn-{}",
                                        props.call_id
                                    )))
                                    .test_support()
                                    .a11y_button(
                                        SharedString::from(format!(
                                            "bitlocker-cancel-btn-{}",
                                            props.call_id
                                        )),
                                        "取消",
                                    )
                                    .h(height::CONTROL)
                                    .px(space::COMPONENT)
                                    .rounded(radius::CONTROL)
                                    .border_1()
                                    .border_color(palette.border_strong)
                                    .bg(palette.bg_workspace)
                                    .text_color(palette.text_primary)
                                    .opacity(if action_disabled { 0.45 } else { 1.0 })
                                    .flex()
                                    .items_center()
                                    .hover(move |s| {
                                        if action_disabled {
                                            s
                                        } else {
                                            s.bg(palette.bg_surface)
                                        }
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        if pending_expired {
                                            return;
                                        }
                                        let already_busy = guard_cancel.update(cx, |g, _| {
                                            if g.in_flight_request.as_deref()
                                                == Some(rid_cancel.as_str())
                                            {
                                                true
                                            } else {
                                                g.in_flight_request = Some(rid_cancel.clone());
                                                false
                                            }
                                        });
                                        if already_busy {
                                            return;
                                        }
                                        cx.notify();
                                        let c = client_cancel.clone();
                                        let s_id = sid_cancel.clone();
                                        let r_id = rid_cancel.clone();
                                        let e_cb = err_cancel_cb.clone();
                                        let guard = guard_cancel.clone();
                                        cx.spawn(async move |weak, cx| {
                                            if let Err(err) =
                                                c.cancel_bitlocker_request(s_id, r_id.clone()).await
                                            {
                                                let _ = weak.update(cx, |_, cx| {
                                                    guard.update(cx, |g, _| {
                                                        if g.in_flight_request.as_deref()
                                                            == Some(r_id.as_str())
                                                        {
                                                            g.in_flight_request = None;
                                                        }
                                                    });
                                                    e_cb(err.to_string(), cx);
                                                    cx.notify();
                                                });
                                            }
                                        })
                                        .detach();
                                    }))
                                    .child(cjk_inline_label("取消")),
                            )
                            .child(
                                apply_scale(div(), scale::UI_MEDIUM)
                                    .id(SharedString::from(format!(
                                        "bitlocker-confirm-btn-{}",
                                        props.call_id
                                    )))
                                    .test_support()
                                    .a11y_button(
                                        SharedString::from(format!(
                                            "bitlocker-confirm-btn-{}",
                                            props.call_id
                                        )),
                                        if is_decrypt {
                                            "确认关闭加密"
                                        } else {
                                            "确认解锁"
                                        },
                                    )
                                    .h(height::CONTROL)
                                    .px(space::SECTION)
                                    .rounded(radius::CONTROL)
                                    .bg(if is_decrypt {
                                        palette.status_danger_solid
                                    } else {
                                        palette.accent_solid
                                    })
                                    .text_color(palette.text_on_accent)
                                    .opacity(if action_disabled { 0.45 } else { 1.0 })
                                    .flex()
                                    .items_center()
                                    .hover(move |s| {
                                        if action_disabled {
                                            s
                                        } else if is_decrypt {
                                            s.bg(palette.status_danger_hover)
                                        } else {
                                            s.bg(palette.accent_hover)
                                        }
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        if pending_expired {
                                            return;
                                        }
                                        let already_busy = guard_confirm.update(cx, |g, _| {
                                            if g.in_flight_request.as_deref()
                                                == Some(rid_confirm.as_str())
                                            {
                                                true
                                            } else {
                                                g.in_flight_request = Some(rid_confirm.clone());
                                                false
                                            }
                                        });
                                        if already_busy {
                                            return;
                                        }
                                        cx.notify();
                                        let c = client_confirm.clone();
                                        let s_id = sid_confirm.clone();
                                        let r_id = rid_confirm.clone();
                                        let e_cb = err_confirm_cb.clone();
                                        let guard = guard_confirm.clone();
                                        cx.spawn(async move |weak, cx| {
                                            if let Err(err) = c
                                                .respond_bitlocker_confirm(s_id, r_id.clone(), true)
                                                .await
                                            {
                                                let _ = weak.update(cx, |_, cx| {
                                                    guard.update(cx, |g, _| {
                                                        if g.in_flight_request.as_deref()
                                                            == Some(r_id.as_str())
                                                        {
                                                            g.in_flight_request = None;
                                                        }
                                                    });
                                                    e_cb(err.to_string(), cx);
                                                    cx.notify();
                                                });
                                            }
                                        })
                                        .detach();
                                    }))
                                    .child(cjk_inline_label(if is_decrypt {
                                        "确认关闭加密"
                                    } else {
                                        "确认解锁"
                                    })),
                            ),
                    )
                    .children(countdown_el),
            );
        }

        let mut pending_fields: Vec<FieldRow> = props.fields.to_vec();
        for target in &pending.targets {
            let drive_lbl = if target.drive.trim().is_empty() {
                "无盘符"
            } else {
                target.drive.as_str()
            };
            let value = if target.volume_id.trim().is_empty() {
                drive_lbl.to_owned()
            } else {
                format!("{drive_lbl} · {}", target.volume_id)
            };
            pending_fields.push(FieldRow {
                label: "固定目标".to_owned(),
                value,
            });
        }
        let pending_capsule = if is_decrypt {
            "bitlocker(scope: \"decrypt\")".to_owned()
        } else if !pending.drive.trim().is_empty() {
            format!("bitlocker(scope: \"unlock\", drive: {:?})", pending.drive)
        } else {
            "bitlocker(scope: \"unlock\")".to_owned()
        };
        if let Some(details_section) = render_special_details_section(
            SharedString::from(format!("bitlocker-detail-toggle-{}", props.call_id)),
            "BitLocker 详情",
            props.details_expanded,
            Some(pending_capsule.as_str()),
            &pending_fields,
            props.errors,
            false,
            SharedString::from(format!("bitlocker-raw-{}", props.call_id)),
            props.raw,
            None,
            mono_family,
            palette,
            is_copied_fn,
            on_toggle_details,
            on_mark_copied,
            window,
            cx,
        ) {
            card = card.child(details_section);
        }

        return card.into_any_element();
    }

    // 2. Settled or Unknown-Review Result Template
    let trimmed_summary = props.summary.trim();
    if !trimmed_summary.is_empty() && trimmed_summary != status_label {
        card = card.child(
            apply_scale(div(), scale::CAPTION)
                .cursor_text()
                .text_color(palette.text_secondary)
                .child(selectable_tool_text(
                    format!("bitlocker-summary-{}", props.call_id),
                    trimmed_summary.to_owned(),
                    palette,
                )),
        );
    }

    if !props.volumes.is_empty() {
        card = card.child(render_volume_rows(
            props.call_id,
            props.volumes,
            palette,
            window,
            cx,
        ));
    } else if is_unknown && props.errors.is_empty() {
        card = card.child(render_selectable_tool_notice_line(
            format!("bitlocker-unknown-notice-{}", props.call_id),
            IconName::CircleAlert,
            palette.status_warning,
            "操作中断且未采集到目标卷确认状态，请核对磁盘当前锁定与加密情况。",
            palette,
        ));
    }

    if let Some(first_err) = props.errors.first() {
        let (err_icon, err_color) = (IconName::CircleAlert, palette.status_warning);
        card = card.child(
            render_selectable_tool_notice_line(
                format!("bitlocker-first-error-text-{}", props.call_id),
                err_icon,
                err_color,
                first_err.clone(),
                palette,
            )
            .id(SharedString::from(format!(
                "bitlocker-first-error-{}",
                props.call_id
            )))
            .test_support(),
        );
    }

    let extra_errors = props.errors.get(1..).unwrap_or_default();
    if let Some(details_section) = render_special_details_section(
        SharedString::from(format!("bitlocker-detail-toggle-{}", props.call_id)),
        "BitLocker 详情",
        props.details_expanded,
        None,
        props.fields,
        extra_errors,
        !is_unknown,
        SharedString::from(format!("bitlocker-raw-{}", props.call_id)),
        props.raw,
        None,
        mono_family,
        palette,
        is_copied_fn,
        on_toggle_details,
        on_mark_copied,
        window,
        cx,
    ) {
        card = card.child(details_section);
    }

    card.into_any_element()
}

/// Frameless flat volume rows (`LbF1q` / `PApm9` / `Wk1TN` — `60px` drive column + right status & 4px progress bar).
fn render_volume_rows(
    call_id: &str,
    volumes: &[SpecialVolumeView],
    palette: &DesktopPalette,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> impl IntoElement {
    let mut list = div().w_full().flex().flex_col();

    for (idx, vol) in volumes.iter().enumerate() {
        let mut metrics_row = div()
            .min_h(height::INLINE)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(space::COMPONENT)
            .child(
                apply_scale(div(), scale::UI)
                    .cursor_text()
                    .text_color(palette.text_primary)
                    .child(selectable_tool_text(
                        format!("bitlocker-vol-conv-{call_id}-{idx}"),
                        vol.conversion.clone(),
                        palette,
                    )),
            )
            .child(
                apply_scale(div(), scale::CAPTION)
                    .cursor_text()
                    .text_color(palette.text_secondary)
                    .child(selectable_tool_text(
                        format!("bitlocker-vol-lock-{call_id}-{idx}"),
                        vol.lock.clone(),
                        palette,
                    )),
            );

        if !vol.reason.trim().is_empty() {
            metrics_row = metrics_row.child(
                apply_scale(div(), scale::CAPTION)
                    .cursor_text()
                    .text_color(palette.text_secondary)
                    .child(selectable_tool_text(
                        format!("bitlocker-vol-reason-{call_id}-{idx}"),
                        vol.reason.clone(),
                        palette,
                    )),
            );
        }

        if let Some(pct) = vol.percentage {
            metrics_row = metrics_row.child(
                apply_scale(div(), scale::CAPTION)
                    .font_features(motion::tabular_nums_features())
                    .cursor_text()
                    .text_color(palette.text_secondary)
                    .child(selectable_tool_text(
                        format!("bitlocker-vol-pct-{call_id}-{idx}"),
                        format!("加密比例 {pct:.0}%"),
                        palette,
                    )),
            );
        }

        let progress_pct = vol.percentage.filter(|&pct| {
            matches!(vol.conversion_code, Some(2..=5))
                || (pct > 0.0 && pct < 100.0 && vol.conversion_code != Some(0))
        });

        let mut right_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::INLINE)
            .child(metrics_row);

        if let Some(pct) = progress_pct {
            let ratio = motion::animated_progress_ratio(
                format!("bitlocker-vol-bar-{call_id}-{idx}"),
                (pct / 100.0).clamp(0.0, 1.0) as f32,
                window,
                cx,
            );
            right_col = right_col.child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded(radius::FULL)
                    .bg(palette.border_subtle)
                    .overflow_hidden()
                    .child(
                        div()
                            .w(relative(ratio))
                            .h_full()
                            .rounded(radius::FULL)
                            .bg(palette.text_secondary),
                    ),
            );
        }

        let mut row = div()
            .w_full()
            .py(space::INLINE)
            .flex()
            .items_start()
            .gap(space::SECTION)
            .child(
                apply_scale(div(), scale::UI_MEDIUM)
                    .w(px(60.0))
                    .flex_shrink_0()
                    .cursor_text()
                    .text_color(palette.text_primary)
                    .child(selectable_tool_text(
                        format!("bitlocker-vol-drive-{call_id}-{idx}"),
                        vol.drive.clone(),
                        palette,
                    )),
            )
            .child(right_col);

        if idx > 0 {
            row = row.border_t_1().border_color(palette.border_subtle);
        }
        list = list.child(row);
    }

    list
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
