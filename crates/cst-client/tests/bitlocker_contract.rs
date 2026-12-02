use cst_client::bitlocker::{
    BitLockerRequestKind, is_recovery_password, is_recovery_password_paste,
    pending_bitlocker_requests,
};
use cst_kit::bitlocker::{core::BitLockerPendingKind, model::Volume};
use cst_server::session::interactions::{BitLockerPendingRequest, BitLockerRequestsSnapshot};

#[test]
fn desktop_projection_accepts_the_three_serialized_service_request_kinds() {
    let kinds = [
        (
            BitLockerPendingKind::Password,
            BitLockerRequestKind::Password,
        ),
        (
            BitLockerPendingKind::Parameter,
            BitLockerRequestKind::Parameter,
        ),
        (BitLockerPendingKind::Decrypt, BitLockerRequestKind::Decrypt),
    ];
    let payload = BitLockerRequestsSnapshot {
        requests: kinds
            .iter()
            .enumerate()
            .map(|(index, (kind, _))| BitLockerPendingRequest {
                request_id: format!("request-{index}"),
                tool_call_id: format!("tool-{index}"),
                entry_id: Some("assistant-entry".into()),
                kind: *kind,
                expires_at: u64::MAX,
                targets: vec![Volume {
                    drive: Some("D:".into()),
                    ..Volume::default()
                }],
            })
            .collect(),
        revision: 1,
        epoch: "test".into(),
    };
    let serialized = serde_json::to_value(payload).unwrap();
    assert!(serialized["requests"][0].get("status").is_none());
    for (index, (request, (_, kind))) in pending_bitlocker_requests(Some(&serialized))
        .zip(kinds)
        .enumerate()
    {
        assert_eq!(request.request_id, format!("request-{index}"));
        assert_eq!(request.tool_call_id, format!("tool-{index}"));
        assert_eq!(request.kind, kind);
        assert_eq!(request.volumes, ["D:"]);
        assert!(!request.is_expired());
    }
    assert_eq!(pending_bitlocker_requests(Some(&serialized)).count(), 3);
}

#[test]
fn recovery_password_grammar_is_exact() {
    assert!(is_recovery_password(
        b"111111-222222-333333-444444-555555-666666-777777-888888"
    ));
    assert!(!is_recovery_password_paste(
        b"11111-1222222-333333-444444-555555-666666-777777-888888"
    ));
    assert!(!is_recovery_password_paste(b"111111-222222"));
    assert!(is_recovery_password_paste(
        b"111111222222333333444444555555666666777777888888"
    ));
}
