use chrono::{Duration as ChronoDuration, Local, NaiveDate, TimeZone};
use cst_client::SessionSummary;
use cst_desktop::auth::cstoa_qr::{parse_cstoa_oauth_payload, rasterize_qr_image_offline};
use cst_desktop::sessions::all_sessions::{
    SessionDayGroup, VirtualSessionRow, group_sessions_by_natural_day,
};
use cst_desktop::sessions::branch_tree::{TreeFilterMode, build_visible_tree_nodes};
use serde_json::json;
use std::collections::BTreeSet;

#[test]
fn offline_qr_natural_day_grouping_and_branch_tree_five_filters() {
    // 1. Pure-Rust offline QR rasterization (`verificationUriComplete` -> PNG `gpui::Image`)
    let payload = json!({
        "flowId": "flow-cstoa-1",
        "verificationUriComplete": "https://oa.cst.example.edu/device?user_code=ABCD-1234",
        "expiresIn": 300
    });
    let parsed = parse_cstoa_oauth_payload(&payload).expect("valid CSTOA device payload");
    assert_eq!(parsed.flow_id.as_deref(), Some("flow-cstoa-1"));
    assert_eq!(
        parsed.verification_uri_complete,
        "https://oa.cst.example.edu/device?user_code=ABCD-1234"
    );
    let qr_img = rasterize_qr_image_offline(&parsed.verification_uri_complete)
        .expect("offline QR rasterization succeeds");
    assert!(!qr_img.bytes().is_empty());

    // 2. Natural-day 4-group bucketing omitting empty groups (`LastMonth` omitted here)
    let local_noon_rfc3339 = |date: NaiveDate| -> String {
        let dt = date.and_hms_opt(12, 0, 0).expect("valid noon");
        Local
            .from_local_datetime(&dt)
            .single()
            .or_else(|| Local.from_local_datetime(&dt).earliest())
            .expect("local datetime")
            .to_rfc3339()
    };
    let today = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
    let sessions = vec![
        SessionSummary {
            id: "s-today".into(),
            title: "今日排查".into(),
            updated_at: Some(local_noon_rfc3339(today)),
            running: false,
        },
        SessionSummary {
            id: "s-week".into(),
            title: "三天前巡检".into(),
            updated_at: Some(local_noon_rfc3339(today - ChronoDuration::days(3))),
            running: false,
        },
        SessionSummary {
            id: "s-old".into(),
            title: "两个月前记录".into(),
            updated_at: Some(local_noon_rfc3339(
                NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(),
            )),
            running: false,
        },
    ];
    let grouped = group_sessions_by_natural_day(&sessions, today);
    let headers: Vec<SessionDayGroup> = grouped
        .iter()
        .filter_map(|r| match r {
            VirtualSessionRow::GroupHeader(g) => Some(*g),
            VirtualSessionRow::Session(_) => None,
        })
        .collect();
    assert_eq!(
        headers,
        vec![
            SessionDayGroup::Today,
            SessionDayGroup::LastWeek,
            SessionDayGroup::Earlier
        ],
        "Empty `LastMonth` group must be omitted"
    );

    // 3. Branch tree 5-filter cycling & projection
    let entries = vec![
        json!({ "id": "e1", "parentId": null, "label": "起点", "message": { "role": "user", "content": "排查磁盘" } }),
        json!({ "id": "e2", "parentId": "e1", "message": { "role": "toolResult", "content": [{ "type": "text", "text": "ok" }] } }),
        json!({ "id": "e3", "parentId": "e2", "message": { "role": "assistant", "content": "磁盘正常" } }),
    ];
    let empty_collapsed = BTreeSet::new();
    assert_eq!(
        build_visible_tree_nodes(&entries, Some("e3"), TreeFilterMode::All, &empty_collapsed).len(),
        3
    );
    assert_eq!(
        build_visible_tree_nodes(
            &entries,
            Some("e3"),
            TreeFilterMode::NoTools,
            &empty_collapsed
        )
        .len(),
        2
    );
    assert_eq!(
        build_visible_tree_nodes(
            &entries,
            Some("e3"),
            TreeFilterMode::UserOnly,
            &empty_collapsed
        )
        .len(),
        1
    );
    assert_eq!(
        build_visible_tree_nodes(
            &entries,
            Some("e3"),
            TreeFilterMode::LabeledOnly,
            &empty_collapsed
        )
        .len(),
        2,
        "LabeledOnly keeps labeled nodes plus current active leaf"
    );
    assert_eq!(TreeFilterMode::Default.next(), TreeFilterMode::NoTools);
    assert_eq!(TreeFilterMode::Default.prev(), TreeFilterMode::All);
}
