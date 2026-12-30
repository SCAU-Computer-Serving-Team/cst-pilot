pub mod all_sessions;
pub mod branch_tree;
pub mod export_view;

use std::collections::BTreeSet;

use gpui::EntityInputHandler;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{App, Entity, Focusable, Window};

/// Resolves the target session IDs for a batch-mode context menu action:
/// if the right-clicked session is currently checked, act on checked sessions that are currently
/// visible (preserving visible list order and never deleting hidden/off-list IDs); otherwise act
/// only on the clicked session.
pub(crate) fn resolve_batch_context_targets(
    clicked_session_id: &str,
    selected_ids: &BTreeSet<String>,
    ordered_visible_ids: &[String],
) -> Vec<String> {
    if !selected_ids.contains(clicked_session_id) {
        return vec![clicked_session_id.to_owned()];
    }
    let mut ordered = Vec::with_capacity(selected_ids.len());
    let mut seen = BTreeSet::new();
    for id in ordered_visible_ids {
        if selected_ids.contains(id) && seen.insert(id.as_str()) {
            ordered.push(id.clone());
        }
    }
    if ordered.is_empty() {
        ordered.push(clicked_session_id.to_owned());
    }
    ordered
}

pub(crate) fn input_is_composing(
    input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    input.read(cx).focus_handle(cx).is_focused(window)
        && input.update(cx, |state, cx| {
            EntityInputHandler::marked_text_range(state, window, cx).is_some()
        })
}

pub(crate) fn consume_composing_escape(
    input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) {
    // Capture before Input's Escape action unmarks the text and propagates to the shell.
    if input_is_composing(input, window, cx) {
        input.update(cx, |state, cx| {
            EntityInputHandler::unmark_text(state, window, cx)
        });
        cx.stop_propagation();
    }
}

pub(crate) fn textarea_is_composing(
    textarea: &Entity<TextareaState>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    textarea.read(cx).focus_handle(cx).is_focused(window)
        && textarea.update(cx, |state, cx| {
            EntityInputHandler::marked_text_range(state, window, cx).is_some()
        })
}

pub(crate) fn consume_textarea_composing_escape(
    textarea: &Entity<TextareaState>,
    window: &mut Window,
    cx: &mut App,
) {
    if textarea_is_composing(textarea, window, cx) {
        textarea.update(cx, |state, cx| {
            EntityInputHandler::unmark_text(state, window, cx)
        });
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_context_targets_returns_all_selected_in_visible_order_when_clicked_is_selected() {
        let selected: BTreeSet<String> = ["s-3", "s-1"].into_iter().map(str::to_owned).collect();
        let visible: Vec<String> = ["s-1", "s-2", "s-3"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            resolve_batch_context_targets("s-3", &selected, &visible),
            vec!["s-1".to_owned(), "s-3".to_owned()]
        );
    }

    #[test]
    fn batch_context_targets_returns_only_clicked_when_clicked_is_not_selected() {
        let selected: BTreeSet<String> = ["s-1", "s-3"].into_iter().map(str::to_owned).collect();
        let visible: Vec<String> = ["s-1", "s-2", "s-3"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            resolve_batch_context_targets("s-2", &selected, &visible),
            vec!["s-2".to_owned()]
        );
    }

    #[test]
    fn batch_context_targets_handles_empty_selection_and_excludes_off_list_selected_ids() {
        let empty = BTreeSet::new();
        let visible: Vec<String> = ["s-1", "s-2"].into_iter().map(str::to_owned).collect();
        assert_eq!(
            resolve_batch_context_targets("s-1", &empty, &visible),
            vec!["s-1".to_owned()]
        );

        // Selected IDs that fell out of the visible list (e.g. outside recent 20) must never be deleted.
        let selected: BTreeSet<String> = ["s-visible", "s-hidden"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            resolve_batch_context_targets("s-visible", &selected, &["s-visible".to_owned()]),
            vec!["s-visible".to_owned()]
        );
        assert_eq!(
            resolve_batch_context_targets("s-visible", &selected, &[]),
            vec!["s-visible".to_owned()]
        );
    }
}
