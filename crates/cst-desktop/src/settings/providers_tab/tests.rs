use cst_client::AccountStatusDto;
use serde_json::json;

use super::format_cstoa_status;

fn account(signed_in: bool, name: Option<&str>, student_id: Option<&str>) -> AccountStatusDto {
    serde_json::from_value(json!({
        "providerId": "cstoa",
        "signedIn": signed_in,
        "profile": {
            "supported": true,
            "name": name,
            "studentId": student_id
        }
    }))
    .unwrap()
}

#[test]
fn cstoa_status_omits_placeholder_dashes_and_redundant_ready_copy() {
    let missing = account(true, None, None);
    let (text, warn) = format_cstoa_status(Some(&missing), false);
    assert_eq!(text, "账号授权 · 已登录");
    assert!(!warn);
    assert!(!text.contains("--"));
    assert!(!text.contains("已就绪"));

    let dash_only = account(true, Some("--"), Some("  "));
    assert_eq!(
        format_cstoa_status(Some(&dash_only), false),
        ("账号授权 · 已登录".to_owned(), false)
    );

    let full = account(true, Some("张同学"), Some("20260888"));
    assert_eq!(
        format_cstoa_status(Some(&full), false),
        ("张同学（20260888） · 已登录".to_owned(), false)
    );

    let name_only = account(true, Some("张同学"), None);
    assert_eq!(
        format_cstoa_status(Some(&name_only), false),
        ("张同学 · 已登录".to_owned(), false)
    );

    let sid_only = account(true, None, Some("20260888"));
    assert_eq!(
        format_cstoa_status(Some(&sid_only), false),
        ("20260888 · 已登录".to_owned(), false)
    );

    let expired = account(true, Some("张同学"), Some("20260888"));
    assert_eq!(
        format_cstoa_status(Some(&expired), true),
        ("凭据已失效，请重新登录".to_owned(), true)
    );

    let signed_out = account(false, None, None);
    assert_eq!(
        format_cstoa_status(Some(&signed_out), false),
        ("账号授权 · 未登录".to_owned(), true)
    );
}
