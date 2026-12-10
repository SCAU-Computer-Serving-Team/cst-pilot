//! L2 real-binary process & Windows UIA E2E suite (`--features process`, zero GPUI/server deps).
//!
//! Stage 1 verifies lightweight fixture setup and security invariants; Stage 4 will add cold start,
//! `--health-check`, single-instance wakeup, `server.json` discovery, `winapp` UIA checks, and
//! 5-second zero-leftover process exit assertions against built `cst-pilot.exe` & `cst-server.exe`.

use cst_e2e::fixture::KitFixture;
use cst_e2e::invariants::assert_zero_leftover_processes;

#[test]
fn process_lane_fixture_and_invariants_compile_without_heavy_deps() {
    let fixture = KitFixture::new("process_lane_smoke").expect("create zero-copy kit fixture");
    assert!(fixture.root().join("VERSION").is_file());
    assert!(
        fixture
            .root()
            .join("app/prompts/APPEND_SYSTEM.md")
            .is_file()
    );
    assert_zero_leftover_processes(&[]).expect("empty leftover list passes");
}
