//! L2 real-binary process & Windows UIA E2E suite (`--features process`, zero GPUI/server deps).
//!
//! - Default run (`-Scope all`): verifies lightweight fixture + invariant compilation.
//! - Server/CLI L2 (`real_server_binary_health_check_discovery_and_5s_zero_leftover_exit`,
//!   `#[ignore = "l2_real_binary"]`): runs on both local Windows and headless CI (`inputs.full`);
//!   verifies both `cst-server.exe --health-check` and `cst-pilot.exe --health-check`, real server
//!   cold start, `.state/server.json` discovery, `/api/health`, auth rejection, and 5s zero-leftover exit.
//! - Interactive Desktop/UIA L2 (`real_desktop_binary_cold_start_single_instance_uia_and_zero_leftover_exit`,
//!   `#[ignore = "l2_real_binary"]`): requires an interactive Windows desktop + `winapp`; verifies
//!   cold start, auto-bootstrapped server, single-instance wakeup, `winapp` UIA navigation into Settings,
//!   graceful `window-btn-close`, and 5s zero-leftover exit for both processes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use cst_e2e::fixture::{KitFixture, repo_root};
use cst_e2e::invariants::assert_zero_leftover_processes;
use cst_os::discovery::{ServerDiscoveryRecord, discovery_file_path, read_discovery_file};
use serde_json::{Value, json};
use tokio::process::Command as AsyncCommand;
use tokio::time::Instant;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct ProcessCleanupGuard {
    pids: Vec<u32>,
}

impl ProcessCleanupGuard {
    fn new() -> Self {
        Self { pids: Vec::new() }
    }

    fn track(&mut self, pid: u32) {
        if !self.pids.contains(&pid) {
            self.pids.push(pid);
        }
    }
}

impl Drop for ProcessCleanupGuard {
    fn drop(&mut self) {
        for &pid in &self.pids {
            if is_pid_alive_sync(pid).unwrap_or(true) {
                force_kill_pid_sync(pid);
            }
        }
    }
}

fn resolve_binary_dir() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("CST_E2E_BIN_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let dir = PathBuf::from(trimmed);
            if dir.join("cst-server.exe").is_file() && dir.join("cst-pilot.exe").is_file() {
                return Ok(dir);
            }
            return Err(format!(
                "CST_E2E_BIN_DIR ({}) 缺少 cst-server.exe 或 cst-pilot.exe。",
                dir.display()
            ));
        }
    }
    let mut candidate_targets = Vec::new();
    if let Ok(custom_target) = std::env::var("CARGO_TARGET_DIR") {
        let trimmed = custom_target.trim();
        if !trimmed.is_empty() {
            candidate_targets.push(PathBuf::from(trimmed));
        }
    }
    candidate_targets.push(repo_root().join("target"));

    for target in candidate_targets {
        for profile in ["debug", "release"] {
            let dir = target.join(profile);
            if dir.join("cst-server.exe").is_file() && dir.join("cst-pilot.exe").is_file() {
                return Ok(dir);
            }
        }
    }
    Err(
        "未找到已构建的 cst-server.exe 与 cst-pilot.exe；请先运行 `pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 build --bin cst-server --bin cst-pilot --locked` 或追加 `-BuildBinaries`。"
            .to_owned(),
    )
}

fn scrub_isolated_env(cmd: &mut AsyncCommand) {
    let blocked_keys: Vec<String> = std::env::vars()
        .filter_map(|(k, _)| {
            let is_exact = matches!(
                k.as_str(),
                "HF_TOKEN"
                    | "COPILOT_GITHUB_TOKEN"
                    | "GH_TOKEN"
                    | "GITHUB_TOKEN"
                    | "CST_PILOT_DATA_DIR"
                    | "GOOGLE_APPLICATION_CREDENTIALS"
                    | "CST_E2E_LIVE_DS_CONSENT"
                    | "CST_E2E_LIVE_DS_SESSION_TOKEN"
                    | "CST_E2E_LIVE_DS_CONSENT_FILE"
            );
            let is_suffix = k.ends_with("_API_KEY")
                || k.ends_with("_AUTH_TOKEN")
                || k.ends_with("_OAUTH_TOKEN")
                || k.ends_with("_API_TOKEN")
                || k.ends_with("_BEARER_TOKEN");
            (is_exact || is_suffix).then_some(k)
        })
        .collect();
    for key in blocked_keys {
        cmd.env_remove(key);
    }
    cmd.env("CST_OFFLINE", "1")
        .env("PI_OFFLINE", "1")
        .env("CST_ALLOW_UNELEVATED", "1")
        .env("CST_DISABLE_GLOBAL_HOTKEYS", "1")
        .env("WINAPP_CLI_TELEMETRY_OPTOUT", "1")
        .env("NO_PROXY", "127.0.0.1,localhost,::1");
}

fn stage_binary(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建目标目录 {}: {e}", parent.display()))?;
    }
    fs::copy(src, dst).map_err(|e| {
        format!(
            "无法复制可执行文件 {} -> {}: {e}",
            src.display(),
            dst.display()
        )
    })?;
    Ok(())
}

fn is_pid_alive_sync(pid: u32) -> Result<bool, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let tasklist = cst_os::system_directory()
            .map(|d| d.join("tasklist.exe"))
            .unwrap_or_else(|_| PathBuf::from("tasklist.exe"));
        let out = std::process::Command::new(tasklist)
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("无法查询进程 {pid} 状态: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "tasklist 查询 PID {pid} 返回异常退出码: {}",
                out.status
            ));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text.contains(&format!("\"{pid}\"")))
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        Ok(false)
    }
}

fn force_kill_pid_sync(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let taskkill = cst_os::system_directory()
            .map(|d| d.join("taskkill.exe"))
            .unwrap_or_else(|_| PathBuf::from("taskkill.exe"));
        let _ = std::process::Command::new(taskkill)
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

async fn run_health_check_bounded(exe: &Path, kit_root: &Path) -> Result<String, String> {
    let mut cmd = AsyncCommand::new(exe);
    scrub_isolated_env(&mut cmd);
    cmd.args(["--health-check", "--kit-root"])
        .arg(kit_root)
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| format!("{} --health-check 超时（10s）", exe.display()))?
        .map_err(|e| format!("无法启动 {} --health-check: {e}", exe.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{} --health-check 失败 ({}): {}",
            exe.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn wait_for_discovery(
    kit_root: &Path,
    timeout: Duration,
) -> Result<ServerDiscoveryRecord, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(record) = read_discovery_file(kit_root)
            && record.port > 0
            && !record.token.is_empty()
        {
            return Ok(record);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "等待 {} 写入超时（{timeout:?}）",
        discovery_file_path(kit_root).display()
    ))
}

async fn wait_for_pids_exit(pids: &[u32], timeout: Duration) -> Result<Vec<u32>, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut alive = Vec::new();
        for &p in pids {
            if is_pid_alive_sync(p)? {
                alive.push(p);
            }
        }
        if alive.is_empty() || Instant::now() >= deadline {
            return Ok(alive);
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

async fn find_winapp_cli() -> Option<PathBuf> {
    let mut cmd = AsyncCommand::new("where.exe");
    cmd.arg("winapp.exe").kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
}

async fn run_winapp(winapp: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = AsyncCommand::new(winapp);
    cmd.args(args)
        .env("WINAPP_CLI_TELEMETRY_OPTOUT", "1")
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| format!("winapp {args:?} 超时（{timeout:?}）"))?
        .map_err(|e| format!("无法执行 winapp {args:?}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "winapp {args:?} 失败 (code={:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn wait_for_desktop_hwnd(winapp: &Path, pid: u32, timeout: Duration) -> Result<i64, String> {
    let deadline = Instant::now() + timeout;
    let pid_str = pid.to_string();
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let call_budget = remaining.min(Duration::from_secs(3));
        if let Ok(raw) = run_winapp(
            winapp,
            &["ui", "list-windows", "-a", &pid_str, "--json"],
            call_budget,
        )
        .await
            && let Ok(wins) = serde_json::from_str::<Vec<Value>>(&raw)
            && let Some(hwnd) = wins.into_iter().find_map(|w| {
                let width = w.get("width").and_then(Value::as_i64).unwrap_or(0);
                let class = w.get("className").and_then(Value::as_str).unwrap_or("");
                (width >= 400 && class == "Zed::Window")
                    .then(|| w.get("hwnd").and_then(Value::as_i64))
                    .flatten()
            })
        {
            return Ok(hwnd);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    Err(format!("等待桌面主窗口句柄超时（PID={pid}，{timeout:?}）"))
}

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

#[tokio::test]
#[ignore = "l2_real_binary"]
async fn real_server_binary_health_check_discovery_and_5s_zero_leftover_exit() {
    let bin_dir = resolve_binary_dir().expect("built binaries required for L2 process tests");
    let fixture = KitFixture::with_bundled_fonts("l2_server").expect("create font fixture");
    fixture
        .write_config_json("telemetry.json", &json!({ "enabled": false }))
        .expect("disable telemetry");

    let server_exe = fixture.root().join("app/cst-server.exe");
    let desktop_exe = fixture.root().join("cst-pilot.exe");
    stage_binary(&bin_dir.join("cst-server.exe"), &server_exe).expect("stage cst-server.exe");
    stage_binary(&bin_dir.join("cst-pilot.exe"), &desktop_exe).expect("stage cst-pilot.exe");

    // 1. Pre-boot lock-free `--health-check` on BOTH binaries (headless-safe for CI)
    let server_hc = run_health_check_bounded(&server_exe, fixture.root())
        .await
        .expect("cst-server --health-check");
    assert!(server_hc.contains("cst-pilot "), "异常输出: {server_hc}");

    let desktop_hc = run_health_check_bounded(&desktop_exe, fixture.root())
        .await
        .expect("cst-pilot --health-check");
    assert!(desktop_hc.contains("cst-pilot "), "异常输出: {desktop_hc}");

    // 2. Cold start real `cst-server.exe` on ephemeral port
    let mut guard = ProcessCleanupGuard::new();
    let mut cmd = AsyncCommand::new(&server_exe);
    scrub_isolated_env(&mut cmd);
    cmd.args(["--port", "0", "--offline", "--kit-root"])
        .arg(fixture.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().expect("spawn cst-server.exe");
    let server_pid = child.id().expect("server pid");
    guard.track(server_pid);

    // 3. Verify `.state/server.json` discovery + `/api/health` + auth rejection
    let discovery = wait_for_discovery(fixture.root(), Duration::from_secs(10))
        .await
        .expect("server.json discovery");
    assert_eq!(discovery.pid, server_pid);

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base_url = format!("http://127.0.0.1:{}", discovery.port);

    let health = client
        .get(format!("{base_url}/api/health"))
        .header("X-CST-Client", "app")
        .bearer_auth(&discovery.token)
        .send()
        .await
        .expect("GET /api/health");
    assert_eq!(health.status(), reqwest::StatusCode::OK);
    let health_json: Value = health.json().await.expect("parse health json");
    assert_eq!(health_json["connected"], Value::Bool(true));
    assert_eq!(health_json["pid"], json!(server_pid));

    let unauth = client
        .get(format!("{base_url}/api/sessions"))
        .send()
        .await
        .expect("unauthenticated GET /api/sessions");
    assert_eq!(unauth.status(), reqwest::StatusCode::FORBIDDEN);

    // 4. Graceful exit and 5-second zero-leftover check
    let exit_resp = client
        .post(format!("{base_url}/api/lifecycle/exit"))
        .header("X-CST-Client", "app")
        .bearer_auth(&discovery.token)
        .json(&json!({ "confirm": "stop" }))
        .send()
        .await
        .expect("POST /api/lifecycle/exit");
    assert_eq!(exit_resp.status(), reqwest::StatusCode::OK);

    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("cst-server handle must exit within 5s")
        .expect("reap cst-server child");
    assert!(status.success(), "cst-server 退出码异常: {status}");
    let leftovers = wait_for_pids_exit(&[server_pid], Duration::from_secs(2))
        .await
        .expect("check server pid exit");
    assert_zero_leftover_processes(&leftovers).expect("cst-server must leave zero leftovers");
    assert!(
        !discovery_file_path(fixture.root()).exists(),
        ".state/server.json 应在优雅退出后清理"
    );
}

#[tokio::test]
#[ignore = "l2_real_binary"]
async fn real_desktop_binary_cold_start_single_instance_uia_and_zero_leftover_exit() {
    let winapp = find_winapp_cli().await.expect(
        "桌面交互 UIA L2 验收需要交互式 Windows 桌面与 winapp CLI；无界面托管 CI 请运行 `-Filter real_server_binary`。",
    );
    let bin_dir = resolve_binary_dir().expect("built binaries required for L2 process tests");
    let fixture = KitFixture::with_bundled_fonts("l2_desktop").expect("create font fixture");
    fixture
        .write_config_json("telemetry.json", &json!({ "enabled": false }))
        .expect("disable telemetry");
    fixture
        .configure_mock_deepseek("http://127.0.0.1:1")
        .expect("seed offline provider so cold start lands on home");

    let desktop_exe = fixture.root().join("cst-pilot.exe");
    let server_exe = fixture.root().join("app/cst-server.exe");
    stage_binary(&bin_dir.join("cst-pilot.exe"), &desktop_exe).expect("stage cst-pilot.exe");
    stage_binary(&bin_dir.join("cst-server.exe"), &server_exe).expect("stage cst-server.exe");

    // 1. Cold start real `cst-pilot.exe` (auto-bootstraps paired `cst-server.exe`)
    let mut guard = ProcessCleanupGuard::new();
    let mut launch = AsyncCommand::new(&desktop_exe);
    scrub_isolated_env(&mut launch);
    launch
        .args(["--kit-root"])
        .arg(fixture.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut desktop_child = launch.spawn().expect("spawn cst-pilot.exe");
    let desktop_pid = desktop_child.id().expect("desktop pid");
    guard.track(desktop_pid);

    let discovery = wait_for_discovery(fixture.root(), Duration::from_secs(15))
        .await
        .expect("desktop auto-bootstrapped server.json");
    let server_pid = discovery.pid;
    guard.track(server_pid);

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base_url = format!("http://127.0.0.1:{}", discovery.port);
    let health = client
        .get(format!("{base_url}/api/health"))
        .header("X-CST-Client", "app")
        .bearer_auth(&discovery.token)
        .send()
        .await
        .expect("GET /api/health from desktop-bootstrapped server");
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    let hwnd = wait_for_desktop_hwnd(&winapp, desktop_pid, Duration::from_secs(12))
        .await
        .expect("desktop main window hwnd");
    let hwnd_str = hwnd.to_string();

    // 2. Single-instance wakeup: second launch exits 0 and preserves primary window + server PIDs
    let mut second = AsyncCommand::new(&desktop_exe);
    scrub_isolated_env(&mut second);
    second
        .args(["--kit-root"])
        .arg(fixture.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut second_child = second.spawn().expect("spawn second cst-pilot.exe");
    let second_pid = second_child.id().expect("second pid");
    guard.track(second_pid);

    let second_status = tokio::time::timeout(Duration::from_secs(8), second_child.wait())
        .await
        .expect("second instance must hand off and exit within 8s")
        .expect("reap second instance");
    assert!(
        second_status.success(),
        "单实例唤醒第二进程退出码异常: {second_status}"
    );
    assert!(
        is_pid_alive_sync(desktop_pid).expect("check desktop pid"),
        "主桌面进程应在单实例唤醒后保持存活"
    );
    assert!(
        is_pid_alive_sync(server_pid).expect("check server pid"),
        "后台服务进程应在单实例唤醒后保持存活"
    );
    let hwnd_after = wait_for_desktop_hwnd(&winapp, desktop_pid, Duration::from_secs(5))
        .await
        .expect("primary desktop window remains visible after single-instance wakeup");
    assert_eq!(hwnd_after, hwnd, "单实例唤醒应复用既有主窗口句柄");

    // 3. Real Windows UIA interaction + graceful window-close shutdown of BOTH processes
    let _ = run_winapp(
        &winapp,
        &["ui", "inspect", "-w", &hwnd_str, "--interactive"],
        Duration::from_secs(8),
    )
    .await;
    run_winapp(
        &winapp,
        &[
            "ui",
            "wait-for",
            "sidebar-settings-btn",
            "-w",
            &hwnd_str,
            "--timeout",
            "5000",
            "--json",
        ],
        Duration::from_secs(8),
    )
    .await
    .expect("UIA wait-for sidebar-settings-btn");
    run_winapp(
        &winapp,
        &[
            "ui",
            "invoke",
            "sidebar-settings-btn",
            "-w",
            &hwnd_str,
            "--json",
        ],
        Duration::from_secs(8),
    )
    .await
    .expect("UIA invoke sidebar-settings-btn");
    run_winapp(
        &winapp,
        &[
            "ui",
            "wait-for",
            "account-menu-settings-btn",
            "-w",
            &hwnd_str,
            "--timeout",
            "5000",
            "--json",
        ],
        Duration::from_secs(8),
    )
    .await
    .expect("UIA wait-for account-menu-settings-btn");
    run_winapp(
        &winapp,
        &[
            "ui",
            "invoke",
            "account-menu-settings-btn",
            "-w",
            &hwnd_str,
            "--json",
        ],
        Duration::from_secs(8),
    )
    .await
    .expect("UIA invoke account-menu-settings-btn");
    run_winapp(
        &winapp,
        &[
            "ui",
            "wait-for",
            "settings-tab-general",
            "-w",
            &hwnd_str,
            "--timeout",
            "5000",
            "--json",
        ],
        Duration::from_secs(8),
    )
    .await
    .expect("UIA wait-for settings-tab-general");

    run_winapp(
        &winapp,
        &[
            "ui",
            "invoke",
            "window-btn-close",
            "-w",
            &hwnd_str,
            "--json",
        ],
        Duration::from_secs(8),
    )
    .await
    .expect("UIA invoke window-btn-close");

    // 4. Strict 5-second zero-leftover process exit assertion for BOTH desktop & server
    let desktop_status = tokio::time::timeout(Duration::from_secs(5), desktop_child.wait())
        .await
        .expect("cst-pilot.exe must exit within 5s after window close")
        .expect("reap desktop child");
    assert!(
        desktop_status.success(),
        "cst-pilot.exe 正常关闭退出码异常: {desktop_status}"
    );
    let leftovers = wait_for_pids_exit(&[desktop_pid, server_pid], Duration::from_secs(5))
        .await
        .expect("verify zero leftovers");
    assert_zero_leftover_processes(&leftovers)
        .expect("cst-pilot.exe 与 cst-server.exe 必须在 5 秒内全部退出");
    assert!(
        !discovery_file_path(fixture.root()).exists(),
        ".state/server.json 应在桌面端退出后清理"
    );
}
