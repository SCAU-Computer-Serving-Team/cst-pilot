//! L3 explicit-consent real DeepSeek (`deepseek-flash`) E2E suite (`--features live-ds`).
//!
//! All live network tests MUST carry `#[ignore = "live_ds_requires_user_consent"]` and validate
//! `require_live_ds_consent()` before touching any remote API.

use cst_e2e::live_ds_gate::{
    ENV_CONSENT, LIVE_DS_MODEL, LiveDsBudgetGuard, require_live_ds_consent,
};

#[test]
fn live_ds_gate_blocks_without_explicit_per_run_consent() {
    if std::env::var(ENV_CONSENT).ok().as_deref() != Some("YES") {
        let err = require_live_ds_consent()
            .expect_err("real DeepSeek must be refused without explicit per-run consent");
        assert!(err.contains(ENV_CONSENT));
    }
}

#[tokio::test]
#[ignore = "live_ds_requires_user_consent"]
async fn live_ds_flash_stream_contract_placeholder() {
    let consent = require_live_ds_consent().expect("explicit consent required");
    let budget = LiveDsBudgetGuard::default();
    assert_eq!(LIVE_DS_MODEL, "deepseek-flash");
    assert!(!consent.api_key.is_empty());
    assert_eq!(budget.requests_used(), 0);
}
