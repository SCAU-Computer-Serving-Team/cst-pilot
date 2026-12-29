use std::sync::Arc;

use cst_client::bitlocker::BitLockerRequestKind;
use cst_client::{ClientSnapshot, ComposerDraft, SessionViewSnapshot};
use cst_tui::{
    ResolvedTuiTheme, TuiAction, TuiBitlockerModal, TuiEngine, TuiKey, TuiRenderContext,
};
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

#[test]
fn t14_non_password_bitlocker_uses_unified_modal_without_inline_confirm_buttons() {
    let session = Arc::new(
        SessionViewSnapshot::from_http_payload(
            json!({
                "id": "s-bl-confirm",
                "running": true,
                "messages": [{"role": "assistant", "content": [
                    {"type":"toolCall","id":"call-decrypt","name":"bitlocker","arguments":{"scope":"decrypt"}}
                ]}],
                "bitlocker": {"requests": [
                    {"requestId":"dec-1","toolCallId":"call-decrypt","kind":"decrypt","prompt":"将对 F: 启动完整解密","expiresAt":u64::MAX,"targets":[{"drive":"F:"}]}
                ]}
            }),
            1,
        )
        .unwrap(),
    );
    let mut snapshot = ClientSnapshot::default();
    Arc::make_mut(&mut snapshot.loaded_sessions).insert(session.id.clone(), session.clone());
    let draft = ComposerDraft::default();
    let context = TuiRenderContext {
        snapshot: &snapshot,
        active_session: Some(&session),
        active_session_id: Some("s-bl-confirm"),
        draft: &draft,
        outbox_items: &[],
        cwd: "C:/demo",
        resolved_theme: ResolvedTuiTheme::Dark,
        font_size: 16,
        animations_frozen: true,
        focused: true,
        cursor_blink_on: true,
    };

    let mut engine = TuiEngine::new(100, 30);
    engine.resize_and_render(100, 30, &context);

    // Inline `[确认解密]` button must NOT appear in the conversation buffer.
    let mut screen = String::new();
    let buf = engine.buffer();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(
        !screen.contains("[确认解密]") && !screen.contains("[确认解锁]"),
        "inline BitLocker confirm buttons must be replaced by unified modal:\n{screen}"
    );

    // Unified Level 2 modal auto-opens for non-password BitLocker request.
    assert!(engine.is_bitlocker_modal_active());
    assert!(engine.is_bitlocker_confirm_modal_active());
    assert!(!engine.accepts_ime());
    assert!(matches!(
        engine.active_bitlocker_modal(),
        Some(TuiBitlockerModal::Confirm {
            ref request_id,
            kind: BitLockerRequestKind::Decrypt,
            selected: 0,
            ..
        }) if request_id == "dec-1"
    ));

    // Esc dismisses modal without aborting the running session; Tab re-opens it.
    let esc_actions = engine.handle_key(
        TuiKey::Escape,
        &snapshot,
        Some(&session),
        Some("s-bl-confirm"),
        false,
        16,
    );
    assert!(esc_actions.is_empty());
    assert!(!engine.is_bitlocker_modal_active());
    engine.resize_and_render(100, 30, &context);
    assert!(
        !engine.is_bitlocker_modal_active(),
        "dismissed modal must stay closed across re-renders until re-opened"
    );

    engine.handle_key(
        TuiKey::Tab,
        &snapshot,
        Some(&session),
        Some("s-bl-confirm"),
        false,
        16,
    );
    assert!(engine.is_bitlocker_confirm_modal_active());

    // Right moves focus to Cancel (index 1); Left moves back to Confirm (index 0); Enter dispatches action.
    engine.handle_key(
        TuiKey::Right,
        &snapshot,
        Some(&session),
        Some("s-bl-confirm"),
        false,
        16,
    );
    let cancel_actions = engine.handle_key(
        TuiKey::Enter,
        &snapshot,
        Some(&session),
        Some("s-bl-confirm"),
        false,
        16,
    );
    assert!(matches!(
        cancel_actions.as_slice(),
        [TuiAction::CancelBitlocker { request_id }] if request_id == "dec-1"
    ));

    // Re-open and confirm directly on index 0.
    engine.handle_key(
        TuiKey::Tab,
        &snapshot,
        Some(&session),
        Some("s-bl-confirm"),
        false,
        16,
    );
    let confirm_actions = engine.handle_key(
        TuiKey::Enter,
        &snapshot,
        Some(&session),
        Some("s-bl-confirm"),
        false,
        16,
    );
    assert!(matches!(
        confirm_actions.as_slice(),
        [TuiAction::ConfirmBitlockerDecrypt { request_id }] if request_id == "dec-1"
    ));
}
