use std::sync::Arc;

use cst_client::{ClientSnapshot, ComposerDraft, SessionViewSnapshot};
use cst_tui::{ResolvedTuiTheme, TuiAction, TuiEngine, TuiKey, TuiRenderContext};
use serde_json::json;

fn fixture() -> (ClientSnapshot, Arc<SessionViewSnapshot>) {
    let session = Arc::new(SessionViewSnapshot::from_http_payload(json!({
        "id": "s1", "running": true,
        "messages": [{"role": "assistant", "content": [
            {"type":"toolCall","id":"call-password","name":"bitlocker","arguments":{"scope":"unlock"}},
            {"type":"toolCall","id":"call-parameter","name":"bitlocker","arguments":{"scope":"unlock"}},
            {"type":"toolCall","id":"call-decrypt","name":"bitlocker","arguments":{"scope":"decrypt"}}
        ]}],
        "bitlocker": {"requests": [
            {"requestId":"pwd","toolCallId":"call-password","kind":"password","expiresAt":u64::MAX,"targets":[{"drive":"D:"}]},
            {"requestId":"param","toolCallId":"call-parameter","kind":"parameter","expiresAt":u64::MAX,"targets":[{"drive":"E:"}]},
            {"requestId":"decrypt","toolCallId":"call-decrypt","kind":"decrypt","expiresAt":u64::MAX,"targets":[{"drive":"F:"}]}
        ]}
    }), 1).unwrap());
    let mut snap = ClientSnapshot::default();
    Arc::make_mut(&mut snap.loaded_sessions).insert(session.id.clone(), session.clone());
    (snap, session)
}

#[test]
fn password_is_drained_once_and_invalid_input_can_be_reentered() {
    let (snapshot, session) = fixture();
    let draft = ComposerDraft::default();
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
    let mut engine = TuiEngine::new(100, 50);
    engine.resize_and_render(100, 50, &context);
    let key = |engine: &mut TuiEngine, key| {
        engine.handle_key(key, &snapshot, Some(&session), Some("s1"), false, 14)
    };
    key(&mut engine, TuiKey::Tab);
    assert!(engine.is_secret_input_active());
    engine.handle_paste_text(
        "111111222222333333444444555555666666777777888888",
        &snapshot,
        Some("s1"),
    );
    let actions = key(&mut engine, TuiKey::Enter);
    let [
        TuiAction::SubmitBitlockerUnlock {
            target,
            password_len: 55,
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected one password submission");
    };
    assert_eq!(
        (
            &*target.session_id,
            &*target.tool_call_id,
            &*target.request_id
        ),
        ("s1", "call-password", "pwd")
    );
    assert!(engine.secret_buffer.as_ref().unwrap().is_tail_zeroed());
    assert!(key(&mut engine, TuiKey::Enter).is_empty());
    assert!(engine.finish_secret_submission(target, false, Some("请重输恢复密码".into())));
    assert!(engine.secret_buffer.as_ref().unwrap().is_empty());
    assert_eq!(
        engine
            .secret_buffer
            .as_ref()
            .unwrap()
            .error_message
            .as_deref(),
        Some("请重输恢复密码")
    );

    engine.handle_paste_text(
        "111111222222333333444444555555666666777777888888",
        &snapshot,
        Some("s1"),
    );
    key(&mut engine, TuiKey::Tab);
    assert!(engine.secret_buffer.is_none());
    assert!(engine.editor.text().is_empty());

    // Esc consumes one layer even if a live session could be aborted.
    key(&mut engine, TuiKey::Tab);
    engine.selection = Some(cst_tui::CellSelection::start(engine.cursor_position()));
    engine.popup = Some(cst_tui::TuiPopup::SelectThinking {
        levels: vec!["off".into()],
        selected: 0,
    });
    engine.editor.set_preedit("组合".into(), 0);
    assert!(key(&mut engine, TuiKey::Escape).is_empty());
    assert!(!engine.editor.is_composing());
    assert!(engine.popup.is_some());
    assert!(key(&mut engine, TuiKey::Escape).is_empty());
    assert!(engine.popup.is_none());
    assert!(engine.is_secret_input_active());
    assert!(key(&mut engine, TuiKey::Escape).is_empty());
    assert!(engine.secret_buffer.is_none());
    assert!(engine.selection.is_some());
    assert!(key(&mut engine, TuiKey::Escape).is_empty());
    assert!(engine.selection.is_none());
    assert!(matches!(key(&mut engine, TuiKey::Escape).as_slice(),
        [TuiAction::AbortSession(sid)] if sid == "s1"));
}
