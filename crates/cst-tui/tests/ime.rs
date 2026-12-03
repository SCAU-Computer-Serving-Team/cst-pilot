use cst_tui::TuiEditor;

#[test]
fn windows_clear_marked_range_keeps_committed_suffix() {
    let mut editor = TuiEditor::new();
    editor.set_text_and_cursor_char("前😀后文".into(), 2);
    editor.mark_utf16(None, "中文😀", Some(1..4));

    assert_eq!(editor.virtual_text(), "前😀中文😀后文");
    assert_eq!(editor.marked_utf16_range(), Some(3..7));
    assert_eq!(editor.selected_utf16_range(), 4..7);
    assert_eq!(editor.text_for_utf16_range(6..7), ("😀".into(), 5..7));

    let marked = editor.marked_utf16_range();
    assert!(!editor.replace_ime_text(marked, ""));
    assert_eq!(editor.text(), "前😀后文");
    assert_eq!(editor.selected_utf16_range(), 3..3);
}

#[test]
fn composition_can_replace_committed_range_or_cancel_without_editing_it() {
    let mut editor = TuiEditor::new();
    editor.set_text_and_cursor_char("甲😀乙".into(), 0);
    editor.mark_utf16(Some(1..3), "候选", None);
    assert_eq!(editor.virtual_text(), "甲候选乙");
    assert_eq!(editor.text(), "甲😀乙");
    assert!(!editor.replace_ime_text(editor.marked_utf16_range(), ""));
    assert_eq!(editor.text(), "甲😀乙");

    editor.mark_utf16(Some(1..3), "候选", None);
    editor.mark_utf16(editor.marked_utf16_range(), "确认", Some(1..1));
    assert_eq!(editor.selected_utf16_range(), 2..2);
    assert!(editor.replace_ime_text(None, "确认"));
    assert_eq!(editor.text(), "甲确认乙");
    assert_eq!(editor.selected_utf16_range(), 3..3);
}
