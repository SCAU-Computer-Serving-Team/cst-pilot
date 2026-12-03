use cst_tui::conversation::tool_call_entry_id;
use cst_tui::{TuiPalette, render_markdown_lines};
use serde_json::json;
use unicode_width::UnicodeWidthStr;

#[test]
fn runbook_export_selects_the_assistant_entry_not_the_tool_result() {
    let entries = [
        json!({"id":"assistant","message":{"role":"assistant","content":[{"type":"toolCall","id":"runbook-1"}]}}),
        json!({"id":"tool-result","message":{"role":"toolResult","toolCallId":"runbook-1"}}),
    ];
    assert_eq!(tool_call_entry_id(&entries, "runbook-1"), Some("assistant"));
    assert_eq!(tool_call_entry_id(&entries, "another-call"), None);
}

#[test]
fn narrow_table_fits_and_markdown_links_keep_target() {
    let source = "| A | B | C | D | E |\n|---|---|---|---|---|\n| 甲 | 乙 | 丙 | 丁 | 戊 |\n\n[帮助](https://example.test)";
    let lines = render_markdown_lines(source, 20, TuiPalette::dark());
    assert!(
        lines
            .iter()
            .all(|line| line.line.to_string().as_str().width() <= 20)
    );
    let text: String = lines.iter().map(|line| line.line.to_string()).collect();
    assert!(text.contains("https://example.test"));
    assert!(text.contains("E：戊"));
}

#[test]
fn drag_copy_joins_soft_wraps_and_drops_copy_button() {
    use cst_client::{ClientSnapshot, ComposerDraft, SessionViewSnapshot};
    use cst_tui::{ResolvedTuiTheme, TuiAction, TuiEngine, TuiKey, TuiRenderContext};

    let message = "abcdefghijklmnopqrstuvwxyz\n第二行";
    let snapshot = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id":"s1", "messages":[{"role":"user", "content": message}],
        }),
        1,
    )
    .unwrap();
    let context = TuiRenderContext {
        snapshot: &snapshot,
        active_session: Some(&session),
        active_session_id: Some("s1"),
        draft: &draft,
        outbox_items: &[],
        cwd: "C:/demo",
        resolved_theme: ResolvedTuiTheme::Dark,
        font_size: 14,
        animations_frozen: true,
        focused: true,
        cursor_blink_on: true,
    };
    let mut engine = TuiEngine::new(24, 28);
    engine.resize_and_render(24, 28, &context);
    let row = |engine: &TuiEngine, symbol| {
        (0..28)
            .find(|&y| engine.buffer()[(2, y)].symbol() == symbol)
            .unwrap()
    };
    let from = row(&engine, "a");
    let to = row(&engine, "第");
    engine.mouse_down(2, from);
    engine.mouse_move(20, to);
    engine.release_mouse(None);
    let actions = engine.handle_key(
        TuiKey::CtrlC,
        &snapshot,
        Some(&session),
        Some("s1"),
        false,
        14,
    );
    assert!(matches!(&actions[0], TuiAction::CopyToClipboard(text) if text == message));
    // Both cells of the CJK character inherit the message band's background.
    assert_eq!(engine.buffer()[(2, to)].bg, engine.buffer()[(3, to)].bg);
    assert_eq!(
        engine.buffer()[(2, to)].bg,
        TuiPalette::dark().bg_surface.to_ratatui()
    );
}
