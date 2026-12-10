//! L2 real-binary process & Windows UIA E2E suite (`--features process`, zero GPUI/server deps).
//!
//! - Default run (`-Scope all`): verifies fixture + invariant compilation without heavy crate deps.
//! - L2 real-binary tests (`#[ignore = "l2_real_binary"]`, invoked via `run-e2e.ps1 -Scope process`):
//!   exercises real `cst-server.exe` & `cst-pilot.exe` binaries on an isolated kit (`--health-check`,
//!   `CST_ALLOW_UNELEVATED=1`, `.state/server.json` discovery, single-instance wakeup, `winapp` UIA,
//!   and 5-second zero-leftover process exit).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cst_e2e::fixture::{KitFixture, repo_root};
use cst_e2e::invariants::assert_zero_leftover_processes;
use cst_os::discovery::{ServerDiscoveryRecord, discovery_file_path, read_discovery_file};
use serde_json::{Value, json};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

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
            if is_pid_alive(pid) {
                force_kill_pid(pid);
            }
        }
    }
}

fn resolve_binary_dir() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("CST_E2E_BIN_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let dir = PathBuf::from(trimmed);
            if dir.join("cst-server.exe").is_file() {
                return Ok(dir);
            }
            return Err(format!(
                "CST_E2E_BIN_DIR ({}) 缺少 cst-server.exe。",
                dir.display()
            ));
        }
    }
    let target = repo_root().join("target");
    for profile in ["debug", "release"] {
        let dir = target.join(profile);
        if dir.join("cst-server.exe").is_file() && dir.join("cst-pilot.exe").is_file() {
            return Ok(dir);
        }
    }
    Err(
        "未找到已构建的 cst-server.exe 与 cst-pilot.exe；请先运行 `pwsh -NoProfile -File scripts/dev/cargo-safe.ps1 build --bin cst-server --bin cst-pilot --locked` 或使用 `-BuildBinaries`。"
            .to_owned(),
    )
}

fn scrub_isolated_env(cmd: &mut Command) {
    let cred_keys: Vec<String> = std::env::vars()
        .filter_map(|(k, _)| {
            let is_cred = k.ends_with("_API_KEY")
                || k.ends_with("_AUTH_TOKEN")
                || k.ends_with("_OAUTH_TOKEN")
                || k.ends_with("_API_TOKEN")
                || k.ends_with("_BEARER_TOKEN")
                || k == "CST_PILOT_DATA_DIR"
                || k == "GOOGLE_APPLICATION_CREDENTIALS";
            is_cred.then_some(k)
        })
        .collect();
    for key in cred_keys {
        cmd.env_remove(key);
    }
    cmd.env("CST_OFFLINE", "1")
        .env("PI_OFFLINE", "1")
        .env("CST_ALLOW_UNELEVATED", "1")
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

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let tasklist = cst_os::system_directory()
            .map(|d| d.join("tasklist.exe"))
            .unwrap_or_else(|_| PathBuf::from("tasklist.exe"));
        let Ok(out) = Command::new(tasklist)
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return false;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        text.contains(&format!("\"{pid}\""))
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

fn force_kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let taskkill = cst_os::system_directory()
            .map(|d| d.join("taskkill.exe"))
            .unwrap_or_else(|_| PathBuf::from("taskkill.exe"));
        let _ = Command::new(taskkill)
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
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

async fn wait_for_pids_exit(pids: &[u32], timeout: Duration) -> Vec<u32> {
    let deadline = Instant::now() + timeout;
    loop {
        let alive: Vec<u32> = pids.iter().copied().filter(|&p| is_pid_alive(p)).collect();
        if alive.is_empty() || Instant::now() >= deadline {
            return alive;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

fn find_winapp_cli() -> Option<PathBuf> {
    let out = Command::new("where.exe").arg("winapp.exe").output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
}

fn run_winapp(winapp: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(winapp);
    cmd.args(args).env("WINAPP_CLI_TELEMETRY_OPTOUT", "1");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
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

async fn wait_for_desktop_hwnd(winapp: &Path, pid: u32, timeout: Duration) -> Option<i64> {
    let deadline = Instant::now() + timeout;
    let pid_str = pid.to_string();
    while Instant::now() < deadline {
        if let Ok(raw) = run_winapp(winapp, &["ui", "list-windows", "-a", &pid_str, "--json"])
            && let Ok(wins) = serde_json::from_str::<Vec<Value>>(&raw)
            && let Some(hwnd) = wins.into_iter().find_map(|w| {
                let width = w.get("width").and_then(Value::as_i64).unwrap_or(0);
                let class = w.get("className").and_then(Value::as_str).unwrap_or("");
                (width >= 400 && class == "Zed::Window")
                    .then(|| w.get("hwnd").and_then(Value::as_i64))
                    .flatten()
            })
        {
            return Some(hwnd);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    None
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
    stage_binary(&bin_dir.join("cst-server.exe"), &server_exe).expect("stage cst-server.exe");

    // 1. Pre-boot lock-free `--health-check`
    let mut hc = Command::new(&server_exe);
    scrub_isolated_env(&mut hc);
    hc.args(["--health-check", "--kit-root"])
        .arg(fixture.root());
    #[cfg(windows)]
    hc.creation_flags(CREATE_NO_WINDOW);
    let hc_out = hc.output().expect("run cst-server --health-check");
    assert!(
        hc_out.status.success(),
        "cst-server --health-check 失败: {}",
        String::from_utf8_lossy(&hc_out.stderr)
    );
    let hc_stdout = String::from_utf8_lossy(&hc_out.stdout);
    assert!(
        hc_stdout.contains("cst-pilot "),
        "health-check 输出缺少版本前缀: {hc_stdout}"
    );

    // 2. Cold start real `cst-server.exe` on ephemeral port
    let mut guard = ProcessCleanupGuard::new();
    let mut cmd = Command::new(&server_exe);
    scrub_isolated_env(&mut cmd);
    cmd.args(["--port", "0", "--offline", "--kit-root"])
        .arg(fixture.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().expect("spawn cst-server.exe");
    let server_pid = child.id();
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

    let leftovers = wait_for_pids_exit(&[server_pid], Duration::from_secs(5)).await;
    assert_zero_leftover_processes(&leftovers).expect("cst-server must exit within 5s");
    let status = child.wait().expect("reap cst-server child");
    assert!(status.success(), "cst-server 退出码异常: {status}");
    assert!(
        !discovery_file_path(fixture.root()).exists(),
        ".state/server.json 应在优雅退出后清理"
    );
}

#[tokio::test]
#[ignore = "l2_real_binary"]
async fn real_desktop_binary_cold_start_single_instance_uia_and_zero_leftover_exit() {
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

    // 1. Pre-GUI, pre-UAC `--health-check`
    let mut hc = Command::new(&desktop_exe);
    scrub_isolated_env(&mut hc);
    hc.args(["--health-check", "--kit-root"])
        .arg(fixture.root());
    #[cfg(windows)]
    hc.creation_flags(CREATE_NO_WINDOW);
    let hc_out = hc.output().expect("run cst-pilot --health-check");
    assert!(
        hc_out.status.success(),
        "cst-pilot --health-check 失败: {}",
        String::from_utf8_lossy(&hc_out.stderr)
    );
    assert!(String::from_utf8_lossy(&hc_out.stdout).contains("cst-pilot "));

    // 2. Cold start real `cst-pilot.exe` (auto-bootstraps paired `cst-server.exe`)
    let mut guard = ProcessCleanupGuard::new();
    let mut launch = Command::new(&desktop_exe);
    scrub_isolated_env(&mut launch);
    launch
        .args(["--kit-root"])
        .arg(fixture.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut desktop_child = launch.spawn().expect("spawn cst-pilot.exe");
    let desktop_pid = desktop_child.id();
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

    // 3. Single-instance wakeup: second launch exits quickly and keeps primary PIDs intact
    let mut second = Command::new(&desktop_exe);
    scrub_isolated_env(&mut second);
    second
        .args(["--kit-root"])
        .arg(fixture.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut second_child = second.spawn().expect("spawn second cst-pilot.exe");
    let second_pid = second_child.id();
    guard.track(second_pid);
    let second_leftover = wait_for_pids_exit(&[second_pid], Duration::from_secs(8)).await;
    assert_zero_leftover_processes(&second_leftover)
        .expect("second instance must hand off and exit");
    let second_status = second_child.wait().expect("reap second instance");
    assert!(
        second_status.success(),
        "单实例唤醒第二进程退出码异常: {second_status}"
    );
    assert!(
        is_pid_alive(desktop_pid),
        "主桌面进程应在单实例唤醒后保持存活"
    );
    assert!(
        is_pid_alive(server_pid),
        "后台服务进程应在单实例唤醒后保持存活"
    );

    // 4. Real Windows UIA check via `winapp` (interactive desktop) + graceful close
    let mut closed_via_uia = false;
    if let Some(winapp) = find_winapp_cli()
        && let Some(hwnd) =
            wait_for_desktop_hwnd(&winapp, desktop_pid, Duration::from_secs(12)).await
    {
        let hwnd_str = hwnd.to_string();
        // Wake GPUI's lazy Windows accessibility tree before invoking elements.
        let _ = run_winapp(
            &winapp,
            &["ui", "inspect", "-w", &hwnd_str, "--interactive"],
        );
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
        )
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
        )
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
        )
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
        )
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
        )
        .expect("UIA wait-for settings-tab-general");
        if run_winapp(
            &winapp,
            &[
                "ui",
                "invoke",
                "window-btn-close",
                "-w",
                &hwnd_str,
                "--json",
            ],
        )
        .is_ok()
        {
            closed_via_uia = true;
        }
    }

    if !closed_via_uia {
        let _ = client
            .post(format!("{base_url}/api/lifecycle/exit"))
            .header("X-CST-Client", "app")
            .bearer_auth(&discovery.token)
            .json(&json!({ "confirm": "stop" }))
            .send()
            .await;
    }

    // 5. Strict 5-second zero-leftover process exit assertion for BOTH desktop & server
    let leftovers = wait_for_pids_exit(&[desktop_pid, server_pid], Duration::from_secs(5)).await;
    assert_zero_leftover_processes(&leftovers)
        .expect("cst-pilot.exe 与 cst-server.exe 必须在 5 秒内全部退出");
    let _ = desktop_child.wait();
    assert!(
        !discovery_file_path(fixture.root()).exists(),
        ".state/server.json 应在桌面端退出后清理"
    );
}
