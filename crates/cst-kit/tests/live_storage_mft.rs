//! Live elevated Windows acceptance tests for the unified `storage/` `$MFT` engine.
//!
//! Run in an Administrator PowerShell:
//!   cargo test --release -p cst-kit --test live_storage_mft --locked -- --ignored --nocapture

#![cfg(windows)]

use cst_kit::diagnostics::volume::NativeScanSource;
use cst_kit::diagnostics::volume_index::VolumeIndex;
use cst_kit::diagnostics::walk::WalkLimits;
use cst_kit::diagnostics::win_native::Control;
use cst_kit::diagnostics::{ls, storage_tools};
use cst_kit::storage;
use cst_kit::storage::cache::StorageSnapshotCache;
use cst_kit::tools::fff::{FffindInput, find_paths_with_details};
use cst_kit::tools::path_guard::PathGuard;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn control(secs: u64) -> Control {
    Control::new(CancellationToken::new(), Duration::from_secs(secs))
}

fn process_private_mib() -> f64 {
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut pmc).cast(),
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    }
    .as_bool();
    if ok {
        pmc.PrivateUsage as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

#[test]
#[ignore = "requires elevated Administrator Windows shell with NTFS C:\\"]
fn live_c_drive_ls_usage_and_acl_isolation_stay_on_native_index() {
    assert!(
        cst_os::is_elevated().unwrap_or(false),
        "must run in an elevated Administrator shell"
    );
    assert!(storage::mft_enabled(), "unset CST_DISABLE_MFT");

    StorageSnapshotCache::global().invalidate("C:");
    let prod_index = VolumeIndex::new_production(Arc::new(NativeScanSource::new()));
    let mem_before = process_private_mib();

    // 1. Cold `ls("C:\\")`: must complete via native-index in < 6s with no `degradedFrom`.
    let t0 = Instant::now();
    let ls_c = ls::run(
        &prod_index,
        Path::new(r"C:\"),
        30,
        &control(120),
        WalkLimits::unbounded(),
    )
    .expect("ls C:\\");
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mem_after_c = process_private_mib();
    println!(
        "[LIVE] cold ls(C:\\): {cold_ms:.1} ms | method={} | totalSize={} | private={mem_before:.1}->{mem_after_c:.1} MiB | est_cache={:.1} MiB",
        ls_c["method"],
        ls_c["totalSize"],
        StorageSnapshotCache::global().cached_estimated_bytes() as f64 / (1024.0 * 1024.0)
    );
    assert_eq!(ls_c["method"], "native-index", "ls C:\\ fell back: {ls_c}");
    assert!(
        ls_c.get("degradedFrom").is_none(),
        "ls C:\\ must not report degradedFrom: {ls_c}"
    );
    assert!(
        cold_ms < 6_000.0,
        "cold C:\\ ls took {cold_ms:.1} ms (>= 6000 ms)"
    );

    // Protected SYSTEM-only dir `System Volume Information` must never leak bytes.
    if let Some(svi) = ls_c["entries"].as_array().unwrap().iter().find(|e| {
        e["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case("System Volume Information"))
    }) {
        assert!(svi["bytes"].is_null(), "SVI size must stay null: {svi}");
    }

    // 2. Warm `ls("C:\\Windows")` and `ls("C:\\Users")`: must stay on native-index in < 200ms.
    for dir in [r"C:\Windows", r"C:\Users"] {
        let tw = Instant::now();
        let res = ls::run(
            &prod_index,
            Path::new(dir),
            30,
            &control(60),
            WalkLimits::unbounded(),
        )
        .unwrap_or_else(|e| panic!("ls {dir}: {e}"));
        let warm_ms = tw.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[LIVE] warm ls({dir}): {warm_ms:.1} ms | method={} | totalSize={}",
            res["method"], res["totalSize"]
        );
        assert_eq!(res["method"], "native-index", "ls {dir} fell back: {res}");
        assert!(
            res.get("degradedFrom").is_none(),
            "ls {dir} degradedFrom: {res}"
        );
        assert!(warm_ms < 200.0, "warm ls {dir} took {warm_ms:.1} ms");
    }

    // 3. Warm `disk(usage, "C:\\")`: must report native-mft.
    let tu = Instant::now();
    let usage_c = storage_tools::run_usage(&prod_index, Path::new(r"C:\"), 20, &control(60))
        .expect("disk(usage, C:\\)");
    let usage_ms = tu.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[LIVE] warm disk(usage, C:\\): {usage_ms:.1} ms | method={} | totalGB={} | files={}",
        usage_c["method"], usage_c["totalGB"], usage_c["stats"]["filesScanned"]
    );
    assert_eq!(usage_c["method"], "native-mft", "usage C:\\: {usage_c}");
    assert!(usage_c.get("degradedFrom").is_none());

    // 3b. Subdirectory scoped hardlink consistency (`C:\Windows\System32`):
    // `ls` and `disk(usage)` on the same warm snapshot must report matching `DriverStore` size.
    let sys32 = Path::new(r"C:\Windows\System32");
    if sys32.is_dir() {
        let ls_sys32 = ls::run(
            &prod_index,
            sys32,
            10,
            &control(60),
            WalkLimits::unbounded(),
        )
        .expect("ls System32");
        let usage_sys32 = storage_tools::run_usage(&prod_index, sys32, 10, &control(60))
            .expect("disk(usage, System32)");
        assert_eq!(ls_sys32["method"], "native-index");
        assert_eq!(usage_sys32["method"], "native-mft");
        let ls_ds_gb = ls_sys32["entries"]
            .as_array()
            .and_then(|arr| {
                arr.iter().find(|e| {
                    e["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("DriverStore"))
                })
            })
            .and_then(|e| e["bytes"].as_u64())
            .map(|b| (b as f64 / 1073741824.0 * 100.0).round() / 100.0);
        let usage_ds_gb = usage_sys32["topDirs"]
            .as_array()
            .and_then(|arr| {
                arr.iter().find(|e| {
                    e["path"]
                        .as_str()
                        .is_some_and(|p| p.eq_ignore_ascii_case(r"C:\Windows\System32\DriverStore"))
                })
            })
            .and_then(|e| e["sizeGB"].as_f64());
        println!(
            "[LIVE] System32 parity: ls total={} DriverStore={ls_ds_gb:?} GiB | usage totalGB={} DriverStore={usage_ds_gb:?} GiB",
            ls_sys32["totalSize"], usage_sys32["totalGB"]
        );
        if let (Some(a), Some(b)) = (ls_ds_gb, usage_ds_gb) {
            assert!(
                (a - b).abs() <= 0.01,
                "DriverStore size mismatch between ls ({a}) and disk(usage) ({b})"
            );
        }
    }

    // 4. Cold deep subdirectory (`LOCALAPPDATA`) after explicit cache invalidation:
    // must automatically rebuild `$MFT` snapshot instead of falling back to 60s walk.
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let deep_path = Path::new(&local_app_data);
        if deep_path.is_dir() {
            StorageSnapshotCache::global().invalidate("C:");
            let td = Instant::now();
            let deep_ls = ls::run(
                &prod_index,
                deep_path,
                20,
                &control(120),
                WalkLimits::unbounded(),
            )
            .expect("cold deep ls(LOCALAPPDATA)");
            let deep_ms = td.elapsed().as_secs_f64() * 1000.0;
            println!(
                "[LIVE] cold deep ls({local_app_data}): {deep_ms:.1} ms | method={} | totalSize={}",
                deep_ls["method"], deep_ls["totalSize"]
            );
            assert_eq!(
                deep_ls["method"], "native-index",
                "cold deep subdir must auto-build $MFT: {deep_ls}"
            );
            assert!(deep_ls.get("degradedFrom").is_none());
            assert!(deep_ms < 6_000.0, "cold deep ls took {deep_ms:.1} ms");
        }
    }
}

#[test]
#[ignore = "requires elevated Administrator Windows shell with NTFS C:\\"]
fn live_fffind_overlay_and_64mib_volume_drift_invalidation() {
    assert!(cst_os::is_elevated().unwrap_or(false));
    assert!(storage::mft_enabled());

    let temp_dir = std::env::temp_dir().join(format!("cst-live-mft-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let canonical = temp_dir.canonicalize().unwrap();
    let probe_name = format!("overlay_probe_{}.log", uuid::Uuid::new_v4());
    let probe_file = canonical.join(&probe_name);

    // Warm up C: snapshot first.
    let prod_index = VolumeIndex::new_production(Arc::new(NativeScanSource::new()));
    let _ = ls::run(
        &prod_index,
        Path::new(r"C:\"),
        10,
        &control(120),
        WalkLimits::unbounded(),
    )
    .expect("warm C:");
    let before_built_at = StorageSnapshotCache::global()
        .get_hot_for_storage(
            "C:",
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(10),
        )
        .unwrap()
        .expect("C: snapshot must be cached")
        .built_at;

    // 1. Create a new file AFTER snapshot build -> fffind must immediately see it via USN overlay.
    std::fs::write(&probe_file, b"hello-overlay").unwrap();
    let input = FffindInput {
        path: canonical.to_string_lossy().into_owned(),
        pattern: Some(probe_name.clone()),
        kind: None,
        ext: None,
        exclude: None,
        max_depth: None,
        modified_within_hours: None,
        min_size_mib: None,
        max_size_mib: None,
        sort_by: None,
        case_sensitive: None,
        limit: Some(10),
        timeout_sec: 30,
    };
    let guard = PathGuard::new(&canonical).expect("create PathGuard");
    let tf = Instant::now();
    let (out, details) =
        find_paths_with_details(&guard, &canonical, input.clone(), &CancellationToken::new())
            .expect("fffind overlay hit");
    println!(
        "[LIVE] fffind overlay hit: {:.1} ms | method={} | indexStatus={}",
        tf.elapsed().as_secs_f64() * 1000.0,
        details["method"],
        details["indexStatus"]
    );
    assert_eq!(details["method"], "mft-index", "details={details}");
    assert_eq!(out["matches"].as_array().unwrap().len(), 1, "out={out}");

    // 2. Delete the file -> PathGuard live check removes it immediately.
    std::fs::remove_file(&probe_file).unwrap();
    let (out_after, _) =
        find_paths_with_details(&guard, &canonical, input, &CancellationToken::new())
            .expect("fffind after delete");
    assert!(
        out_after["matches"].as_array().unwrap().is_empty(),
        "deleted file must not be returned: {out_after}"
    );

    // 3. Write a 68 MiB non-sparse temp file on C: -> volume drift >= 64 MiB must invalidate
    // the cached snapshot immediately (get_hot_for_storage returns None) and trigger fresh rebuild.
    let big_file = canonical.join("drift_68mib.bin");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&big_file).unwrap();
        let chunk = vec![0x5Au8; 1024 * 1024];
        for _ in 0..68 {
            f.write_all(&chunk).unwrap();
        }
        f.sync_all().unwrap();
    }
    let hot_after_write = StorageSnapshotCache::global()
        .get_hot_for_storage(
            "C:",
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(10),
        )
        .unwrap();
    assert!(
        hot_after_write.is_none(),
        "writing 68 MiB on C: must trigger the 64 MiB volume drift gate"
    );
    let ls_rebuilt = ls::run(
        &prod_index,
        Path::new(r"C:\"),
        10,
        &control(120),
        WalkLimits::unbounded(),
    )
    .expect("ls C:\\ rebuild after 68 MiB write");
    assert_eq!(ls_rebuilt["method"], "native-index");
    let after_built_at = StorageSnapshotCache::global()
        .get_hot_for_storage(
            "C:",
            &CancellationToken::new(),
            Instant::now() + Duration::from_secs(10),
        )
        .unwrap()
        .expect("rebuilt snapshot cached")
        .built_at;
    assert!(after_built_at > before_built_at);
    println!("[LIVE] 68 MiB drift gate triggered clean immutable snapshot rebuild");

    let _ = std::fs::remove_dir_all(&canonical);
}
