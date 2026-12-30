use cst_client::{ChannelModeDto, TitleGenerationFailedEventDto};

pub(crate) const AI_RENAME_BATCH_CONCURRENCY: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TitleFailureItem {
    #[allow(dead_code)]
    pub session_id: String,
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleFailureKind {
    Automatic,
    ManualSingle,
    ManualBatch { succeeded: usize },
}

fn sanitize_failure_text(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim().replace('！', "。");
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed
    }
}

fn normalize_session_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "新对话".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats a concise single-line top notice (`X2gAh` / `h1BufF`) for single, batch, or
/// automatic title-generation failures following `DESIGN.md` (no Chinese exclamation marks).
pub(crate) fn format_title_failure_notice(
    kind: TitleFailureKind,
    items: &[TitleFailureItem],
) -> Option<String> {
    let first = items.first()?;
    let fallback = match kind {
        TitleFailureKind::Automatic => "自动生成会话标题失败，请稍后重试。",
        TitleFailureKind::ManualSingle | TitleFailureKind::ManualBatch { .. } => {
            "生成会话标题失败，请稍后重试。"
        }
    };
    let title = normalize_session_title(&first.title);
    let reason = sanitize_failure_text(&first.reason, fallback);
    let failed = items.len();
    match kind {
        TitleFailureKind::Automatic => {
            if failed == 1 {
                Some(format!("自动命名失败（{title}）：{reason}"))
            } else {
                Some(format!("{failed} 个会话自动命名失败：{reason}"))
            }
        }
        TitleFailureKind::ManualSingle => {
            if failed == 1 {
                Some(format!("AI 重命名失败（{title}）：{reason}"))
            } else {
                Some(format!("{failed} 个会话 AI 重命名失败：{reason}"))
            }
        }
        TitleFailureKind::ManualBatch { succeeded } => {
            if failed == 1 && succeeded == 0 {
                Some(format!("AI 重命名失败（{title}）：{reason}"))
            } else if succeeded > 0 && failed == 1 {
                Some(format!(
                    "已完成 {succeeded} 个会话，1 个失败（{title}）：{reason}"
                ))
            } else if succeeded > 0 {
                Some(format!(
                    "已完成 {succeeded} 个会话，{failed} 个 AI 重命名失败：{reason}"
                ))
            } else {
                Some(format!("{failed} 个会话 AI 重命名失败：{reason}"))
            }
        }
    }
}

/// Advances the consumed sequence cursor for background `title_generation_failed` SSE events.
/// While `ChannelModeDto::WebActive` is active, advances the cursor silently so returning to
/// desktop never replays stale errors handled on the web client.
pub(crate) fn consume_pending_title_failures(
    channel_mode: ChannelModeDto,
    last_seq: &mut u64,
    revision: u64,
    events: &[TitleGenerationFailedEventDto],
) -> Vec<TitleGenerationFailedEventDto> {
    if revision == *last_seq {
        return Vec::new();
    }
    let prev_seq = *last_seq;
    *last_seq = revision;
    if channel_mode == ChannelModeDto::WebActive {
        return Vec::new();
    }
    events
        .iter()
        .filter(|ev| ev.seq > prev_seq && ev.automatic)
        .cloned()
        .collect()
}

/// Formats a concise single-line top notice for background automatic title-generation failures
/// so background errors never interrupt typing with a fullscreen modal.
pub(crate) fn format_automatic_title_failure_notice(
    events: &[TitleGenerationFailedEventDto],
) -> Option<String> {
    let items: Vec<TitleFailureItem> = events
        .iter()
        .map(|ev| TitleFailureItem {
            session_id: ev.session_id.clone(),
            title: ev.title.clone(),
            reason: ev.reason.clone(),
        })
        .collect();
    format_title_failure_notice(TitleFailureKind::Automatic, &items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_title_failure_notice_formats_without_exclamations() {
        let single = TitleGenerationFailedEventDto {
            seq: 1,
            session_id: "s-1".into(),
            title: "".into(),
            reason: format!("请求超时{}", '\u{FF01}'),
            automatic: true,
        };
        let notice = format_automatic_title_failure_notice(std::slice::from_ref(&single)).unwrap();
        assert_eq!(notice, "自动命名失败（新对话）：请求超时。");
        assert!(!notice.contains('！'));

        let multi = format_automatic_title_failure_notice(&[
            single,
            TitleGenerationFailedEventDto {
                seq: 2,
                session_id: "s-2".into(),
                title: "排查日志".into(),
                reason: "限流".into(),
                automatic: true,
            },
        ])
        .unwrap();
        assert_eq!(multi, "2 个会话自动命名失败：请求超时。");
    }

    #[test]
    fn format_title_failure_notice_covers_all_five_scenarios() {
        assert_eq!(
            format_title_failure_notice(TitleFailureKind::ManualSingle, &[]),
            None
        );

        // 1. ManualSingle (and ManualBatch with failed == 1, succeeded == 0)
        let single_item = vec![TitleFailureItem {
            session_id: "s-1".into(),
            title: "排查校园网代理".into(),
            reason: format!("模型未返回有效标题，请稍后重试{}", '\u{FF01}'),
        }];
        let manual_single =
            format_title_failure_notice(TitleFailureKind::ManualSingle, &single_item).unwrap();
        assert_eq!(
            manual_single,
            "AI 重命名失败（排查校园网代理）：模型未返回有效标题，请稍后重试。"
        );
        assert!(!manual_single.contains('\u{FF01}'));

        let batch_single_zero = format_title_failure_notice(
            TitleFailureKind::ManualBatch { succeeded: 0 },
            &single_item,
        )
        .unwrap();
        assert_eq!(batch_single_zero, manual_single);

        // 2. ManualBatch { succeeded > 0 } && failed == 1
        let batch_partial_one = format_title_failure_notice(
            TitleFailureKind::ManualBatch { succeeded: 3 },
            &[TitleFailureItem {
                session_id: "s-2".into(),
                title: "".into(),
                reason: "请求超时".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            batch_partial_one,
            "已完成 3 个会话，1 个失败（新对话）：请求超时"
        );

        // 3. ManualBatch { succeeded > 0 } && failed > 1
        let multi_items = vec![
            TitleFailureItem {
                session_id: "s-1".into(),
                title: "网络排障".into(),
                reason: "请求过于频繁，请稍后重试。".into(),
            },
            TitleFailureItem {
                session_id: "s-2".into(),
                title: "".into(),
                reason: "当前会话暂无可用对话内容，无法生成标题。".into(),
            },
        ];
        let batch_partial_many = format_title_failure_notice(
            TitleFailureKind::ManualBatch { succeeded: 4 },
            &multi_items,
        )
        .unwrap();
        assert_eq!(
            batch_partial_many,
            "已完成 4 个会话，2 个 AI 重命名失败：请求过于频繁，请稍后重试。"
        );

        // 4. ManualBatch { succeeded == 0 } && failed > 1
        let batch_all_failed = format_title_failure_notice(
            TitleFailureKind::ManualBatch { succeeded: 0 },
            &multi_items,
        )
        .unwrap();
        assert_eq!(
            batch_all_failed,
            "2 个会话 AI 重命名失败：请求过于频繁，请稍后重试。"
        );

        // 5. Automatic (single and multiple)
        let auto_single = format_title_failure_notice(
            TitleFailureKind::Automatic,
            &[TitleFailureItem {
                session_id: "s-a1".into(),
                title: "".into(),
                reason: "   ".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            auto_single,
            "自动命名失败（新对话）：自动生成会话标题失败，请稍后重试。"
        );

        let auto_multi =
            format_title_failure_notice(TitleFailureKind::Automatic, &multi_items).unwrap();
        assert_eq!(
            auto_multi,
            "2 个会话自动命名失败：请求过于频繁，请稍后重试。"
        );
    }

    #[test]
    fn title_failure_cursor_suppresses_events_during_web_active_without_replaying() {
        let ev1 = TitleGenerationFailedEventDto {
            seq: 1,
            session_id: "s-1".into(),
            title: "A".into(),
            reason: "超时".into(),
            automatic: true,
        };
        let ev2 = TitleGenerationFailedEventDto {
            seq: 2,
            session_id: "s-2".into(),
            title: "B".into(),
            reason: "限流".into(),
            automatic: true,
        };
        let mut cursor = 0;

        // While WebActive, cursor advances silently and returns empty.
        let while_web = consume_pending_title_failures(
            ChannelModeDto::WebActive,
            &mut cursor,
            1,
            std::slice::from_ref(&ev1),
        );
        assert!(while_web.is_empty());
        assert_eq!(cursor, 1);

        // Returning to AppActive without new failures does not replay ev1.
        let after_return = consume_pending_title_failures(
            ChannelModeDto::AppActive,
            &mut cursor,
            1,
            std::slice::from_ref(&ev1),
        );
        assert!(after_return.is_empty());

        // Subsequent failure in AppActive only yields ev2.
        let next = consume_pending_title_failures(
            ChannelModeDto::AppActive,
            &mut cursor,
            2,
            &[ev1, ev2.clone()],
        );
        assert_eq!(next, vec![ev2]);
        assert_eq!(cursor, 2);
    }
}
