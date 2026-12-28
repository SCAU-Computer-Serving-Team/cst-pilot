#![warn(unreachable_pub)]

mod accessibility;
pub mod auth;
pub mod background;
pub mod insights;
pub mod palette;
pub mod sessions;
pub mod settings;
pub mod shell;
pub mod theme;
pub mod tools;
pub mod tui;
#[cfg(feature = "test-support")]
mod ux_probe;
pub mod voice;
pub mod workbench;

pub mod shaders {
    include!(concat!(env!("OUT_DIR"), "/compiled_shaders.rs"));
}

use std::path::{Path, PathBuf};

use cst_client::{
    BootstrapOptions, ClientHandle, CstClient, PendingClientBootstrap, PreparedBootstrap,
};
use cst_os::{REQUIRED_SKILL_NAMES, RestartUi, Storage, parse_local_json};
use gpui_kit::{App, AppContext as _, Entity, Global};

use crate::shell::window_bounds::{collect_app_displays, resolve_startup_window_geometry};
use crate::shell::{AppShell, register_shell_keys};
use crate::theme::{
    FontLoadReport, load_bundled_fonts, motion, preload_bundled_fonts_bytes,
    register_preloaded_fonts,
};

const REQUIRED_FONT_NAMES: &[&str] = &[
    "SourceHanSansCN-VF.otf",
    "LICENSE.txt",
    "JetBrainsMonoNLNerdFontMono-Regular.ttf",
    "JetBrainsMonoNLNerdFontMono-Medium.ttf",
    "JetBrainsMono-OFL.txt",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopCliArgs {
    pub help: bool,
    pub health_check: bool,
    pub disable_global_hotkeys: bool,
    pub disable_runbook_exec: bool,
    pub ui: Option<RestartUi>,
    pub kit_root: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub log_filter: Option<String>,
}

pub const DESKTOP_CLI_USAGE: &str = "用法：cst-pilot [--ui desktop|tui|web] [--kit-root <工具包目录>] [--data-dir <数据目录>] [--log-filter <过滤表达式>] [--disable-runbook-exec] [--health-check]";

pub fn parse_cli_args<I>(args: I) -> Result<DesktopCliArgs, String>
where
    I: IntoIterator<Item = String>,
{
    let mut help = false;
    let mut health_check = false;
    let mut disable_global_hotkeys = false;
    let mut disable_runbook_exec = false;
    let mut ui = None;
    let mut kit_root = None;
    let mut data_dir = None;
    let mut log_filter = None;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => help = true,
            "--health-check" => health_check = true,
            "--disable-global-hotkeys" => disable_global_hotkeys = true,
            "--disable-runbook-exec" => disable_runbook_exec = true,
            "--ui" => {
                let raw = iter
                    .next()
                    .ok_or("`--ui` 缺少界面模式参数（desktop / tui / web）。")?;
                ui = Some(match raw.as_str() {
                    "desktop" => RestartUi::Desktop,
                    "tui" => RestartUi::Tui,
                    "web" => RestartUi::Web,
                    other => return Err(format!("不支持的 `--ui` 模式：{other}")),
                });
            }
            "--kit-root" => {
                let raw = iter.next().ok_or("`--kit-root` 缺少路径参数。")?;
                kit_root = Some(PathBuf::from(raw));
            }
            "--data-dir" => {
                let raw = iter.next().ok_or("`--data-dir` 缺少路径参数。")?;
                data_dir = Some(PathBuf::from(raw));
            }
            "--log-filter" => {
                let raw = iter.next().ok_or("`--log-filter` 缺少过滤表达式参数。")?;
                log_filter = Some(raw);
            }
            other => return Err(format!("未知的命令行参数：{other}")),
        }
    }

    Ok(DesktopCliArgs {
        help,
        health_check,
        disable_global_hotkeys,
        disable_runbook_exec,
        ui,
        kit_root,
        data_dir,
        log_filter,
    })
}

fn normalize_version_tag(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix('v').unwrap_or(trimmed)
}

fn read_kit_version_file(
    root: &Path,
    compiled_build_version: Option<&str>,
) -> Result<String, String> {
    let storage = Storage::new(root)?;
    let Some(bytes) = storage.read_limited(&storage.root.join("VERSION"), 4096)? else {
        if compiled_build_version.is_none() && storage.root.join("Cargo.toml").is_file() {
            return Ok(env!("CARGO_PKG_VERSION").to_owned());
        }
        return Err("缺少工具包 VERSION 文件。".to_owned());
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| "VERSION 文件编码无效。".to_owned())?;
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| "VERSION 文件内容为空。".to_owned())?;
    let ver = line
        .strip_prefix("cst-pilot ")
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "VERSION 文件格式无效。".to_owned())?;
    Ok(ver.to_owned())
}

fn resolve_sibling_kit_binaries(kit_root: &Path) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let layout = cst_os::KitLayout::new(kit_root)?;
    let canonical_root = layout.display_root();
    let target_dir = canonical_root.join("target");

    let dev_target_bin_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .map(|exe| cst_os::strip_windows_verbatim_prefix(&exe))
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .filter(|dir| {
            dir.parent()
                .is_some_and(|parent| parent == target_dir.as_path())
        });

    if let Some(bin_dir) = dev_target_bin_dir {
        Ok((
            bin_dir.join("cst-pilot.exe"),
            bin_dir.join("cst-server.exe"),
            bin_dir.join("cst-updater.exe"),
        ))
    } else {
        Ok((
            canonical_root.join("cst-pilot.exe"),
            canonical_root.join("app").join("cst-server.exe"),
            canonical_root.join("app").join("cst-updater.exe"),
        ))
    }
}

/// Fast local read-only `--health-check` executed BEFORE initializing GUI, DirectWrite, single-instance locks, or network.
pub fn run_desktop_health_check(
    kit_root: &Path,
    compiled_build_version: Option<&str>,
) -> Result<String, String> {
    // 1. Embedded DXBC shader container integrity
    for (name, blob) in [
        ("VS_SURFACE_DXBC", shaders::VS_SURFACE_DXBC),
        ("PS_BLUE_HOUR_DXBC", shaders::PS_BLUE_HOUR_DXBC),
        ("PS_BLUE_SKY_DXBC", shaders::PS_BLUE_SKY_DXBC),
        ("PS_NIGHT_SKY_DXBC", shaders::PS_NIGHT_SKY_DXBC),
        ("PS_FROSTED_GLASS_DXBC", shaders::PS_FROSTED_GLASS_DXBC),
        ("PS_FROSTED_BLUR_H_DXBC", shaders::PS_FROSTED_BLUR_H_DXBC),
        ("PS_FROSTED_BLUR_V_DXBC", shaders::PS_FROSTED_BLUR_V_DXBC),
        (
            "PS_FROSTED_COMPOSITE_DXBC",
            shaders::PS_FROSTED_COMPOSITE_DXBC,
        ),
    ] {
        if blob.len() < 64 || &blob[0..4] != b"DXBC" {
            return Err(format!("内置着色器字节码损坏：{name}"));
        }
    }

    // 2. Kit VERSION & optional binary build version match
    let layout = cst_os::KitLayout::new(kit_root)?;
    let disk_version = read_kit_version_file(layout.root(), compiled_build_version)?;
    if let Some(build_ver) = compiled_build_version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        && normalize_version_tag(&disk_version) != normalize_version_tag(build_ver)
    {
        return Err("健康检查发现桌面程序内置版本与工具包 VERSION 不一致。".into());
    }

    // 3. Kit prompt & skill assets under `app/`
    let storage = Storage::new(layout.root())?;
    let _app = storage.pin_directory(Path::new("app"), false)?;
    storage.read_system_prompt()?;
    for skill in REQUIRED_SKILL_NAMES {
        let rel = format!("app/skills/{skill}/SKILL.md");
        if storage
            .read_limited(&storage.root.join(rel), 4 * 1024 * 1024)?
            .is_none()
        {
            return Err(format!("健康检查缺少内置技能文件：{skill}"));
        }
    }

    // 4. Required bundled desktop & web fonts + SFNT table directory validation
    let fonts_rel = layout.fonts_relative_dir();
    let _fonts = storage.pin_directory(fonts_rel, false)?;
    for name in REQUIRED_FONT_NAMES {
        if storage
            .read_limited(&storage.root.join(fonts_rel).join(name), 32 * 1024 * 1024)?
            .is_none()
        {
            return Err("健康检查缺少必需随包字体或许可文件。".into());
        }
    }
    for (name, magic) in [
        ("SourceHanSansCN-VF.otf", b"OTTO"),
        ("JetBrainsMonoNLNerdFontMono-Regular.ttf", &[0, 1, 0, 0]),
        ("JetBrainsMonoNLNerdFontMono-Medium.ttf", &[0, 1, 0, 0]),
    ] {
        let bytes = storage
            .read_limited(&storage.root.join(fonts_rel).join(name), 32 * 1024 * 1024)?
            .ok_or_else(|| "健康检查缺少随包字体。".to_owned())?;
        if !theme::has_valid_sfnt_magic(&bytes, magic) {
            return Err(format!("健康检查发现随包字体头损坏：{name}"));
        }
    }

    // 5. Local user JSON configuration non-destructive parse check
    if layout.config_dir().exists() {
        let (data_storage, cfg_rel) = if let Ok(rel) = layout.data_dir().strip_prefix(layout.root())
        {
            (Storage::new(layout.root())?, rel.join("config"))
        } else {
            (Storage::new(layout.data_dir())?, PathBuf::from("config"))
        };
        let _cfg = data_storage.pin_directory(&cfg_rel, false)?;
        for name in [
            "auth.json",
            "models.json",
            "settings.json",
            "device.json",
            "desktop.json",
            "web.json",
            "tui.json",
            "voice.json",
        ] {
            if let Some(bytes) = data_storage.read_limited(
                &data_storage.root.join(&cfg_rel).join(name),
                8 * 1024 * 1024,
            )? && !parse_local_json(&format!("data/config/{name}"), &bytes)?.is_object()
            {
                return Err("健康检查发现配置格式无效，原文件已保留。".into());
            }
        }
    }

    Ok(disk_version)
}

/// Forwards `--ui web` to `<app>/cst-server.exe --standalone-web --open-browser` under a sanitized environment.
pub fn forward_standalone_web(kit_root: &Path) -> Result<(), String> {
    forward_standalone_web_with_overrides(kit_root, None, None)
}

pub fn forward_standalone_web_with_overrides(
    kit_root: &Path,
    data_dir: Option<&Path>,
    log_filter: Option<&str>,
) -> Result<(), String> {
    let canonical_root = cst_os::strip_windows_verbatim_prefix(
        &kit_root
            .canonicalize()
            .map_err(|e| format!("无法解析工具包根目录：{e}"))?,
    );
    let (_desktop_exe, server_exe, _updater_exe) = resolve_sibling_kit_binaries(&canonical_root)?;
    if !server_exe.is_file() {
        return Err("未找到配套的 cst-server.exe。".into());
    }
    let meta = std::fs::symlink_metadata(&server_exe)
        .map_err(|e| format!("无法校验 cst-server.exe：{e}"))?;
    if cst_os::is_reparse_or_symlink(&meta) {
        return Err("cst-server.exe 不能是符号链接或重解析点。".into());
    }
    let canonical_exe = cst_os::strip_windows_verbatim_prefix(
        &server_exe
            .canonicalize()
            .map_err(|e| format!("无法校验 cst-server.exe 路径：{e}"))?,
    );

    let tmp_dir = canonical_root.join(".state/tmp");
    let _ = std::fs::create_dir_all(&tmp_dir);

    let mut cmd = std::process::Command::new(&canonical_exe);
    cmd.args(["--standalone-web", "--open-browser", "--kit-root"])
        .arg(&canonical_root)
        .current_dir(&canonical_root)
        .env_clear()
        .env("CST_PILOT_ROOT", &canonical_root)
        .env("TEMP", &tmp_dir)
        .env("TMP", &tmp_dir);
    if cst_os::is_offline_env_enabled() {
        cmd.env("CST_OFFLINE", "1");
    }
    if std::env::var("CST_ALLOW_UNELEVATED").as_deref() == Ok("1") {
        cmd.env("CST_ALLOW_UNELEVATED", "1");
    }
    if cst_os::global_hotkey_opt_out() {
        cmd.env("CST_DISABLE_GLOBAL_HOTKEYS", "1")
            .arg("--disable-global-hotkeys");
    }
    if cst_os::runbook_exec_opt_out() {
        cmd.env("CST_DISABLE_RUNBOOK_EXEC", "1")
            .arg("--disable-runbook-exec");
    }
    let effective_data_dir = data_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("CST_PILOT_DATA_DIR").map(PathBuf::from));
    if let Some(ref d) = effective_data_dir
        && !d.as_os_str().is_empty()
    {
        cmd.env("CST_PILOT_DATA_DIR", d).arg("--data-dir").arg(d);
    }
    let effective_log_filter = log_filter
        .map(str::to_owned)
        .or_else(|| std::env::var("CST_LOG").ok());
    if let Some(ref spec) = effective_log_filter
        && !spec.trim().is_empty()
    {
        cmd.env("CST_LOG", spec).arg("--log-filter").arg(spec);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(win_dir) = cst_os::windows_directory() {
            cmd.env("SystemRoot", &win_dir).env("WINDIR", &win_dir);
        }
        if let Ok(sys_dir) = cst_os::system_directory() {
            cmd.env("PATH", sys_dir);
        }
    }

    let status = cmd
        .status()
        .map_err(|e| format!("无法启动独立网页服务：{e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("独立网页服务退出异常：{status}"))
    }
}

struct OwnedClientGlobal(#[allow(dead_code)] CstClient);
impl Global for OwnedClientGlobal {}

#[derive(Clone)]
pub(crate) struct DesktopRuntimeObservabilityGlobal {
    pub layout: cst_os::KitLayout,
    pub hub: std::sync::Arc<cst_collect::CollectionHub>,
    pub logger: cst_log::LoggerHandle,
    pub started_at: std::time::Instant,
    pub stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Global for DesktopRuntimeObservabilityGlobal {}

pub(crate) fn flush_desktop_logger_before_quit(exit_reason: &str, stop_origin: &str, cx: &App) {
    if let Some(obs) = cx.try_global::<DesktopRuntimeObservabilityGlobal>()
        && !obs.stopped.swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        cst_collect::emit_collected!(
            &obs.hub,
            cst_collect::EventDomain::Process,
            cst_collect::SeverityLevel::Info,
            "process.stop",
            format!("桌面端退出：{exit_reason}") => |d| d
                .with_duration_ms(Some(obs.started_at.elapsed().as_millis() as u64))
                .with_attributes(cst_collect::CollectedPayload::process(
                    cst_collect::ProcessAttributes {
                        exit_reason: Some(exit_reason.to_owned()),
                        stop_origin: Some(stop_origin.to_owned()),
                        ..Default::default()
                    },
                ))
        );
        let _ = obs
            .logger
            .flush_and_close(std::time::Duration::from_millis(500));
    }
}

/// Mounts `AppShell` onto a headless or live GPUI `App` from an existing [`ClientHandle`],
/// returning both the window handle and the shell entity.
pub fn open_desktop_shell_window_with_handle(
    handle: ClientHandle,
    font_report: Option<FontLoadReport>,
    cx: &mut App,
) -> anyhow::Result<(gpui_kit::AnyWindowHandle, Entity<AppShell>)> {
    // 禁用 GPUI 默认的按键自动隐藏光标，避免预览按住空格抓图时因 30Hz 按键重复隐藏/重显导致光标闪烁。
    cx.set_cursor_hide_mode(gpui::CursorHideMode::Never);
    gpui_kit::base::TooltipDefaults::new()
        .with_show_delay(motion::TOOLTIP_INITIAL_DELAY)
        .with_grace_period(motion::TOOLTIP_COOLDOWN)
        .install(cx);
    let settings = handle.snapshot().desktop_settings.clone();
    let displays = collect_app_displays(cx);
    let resolved = resolve_startup_window_geometry(&settings, &displays);
    let win_options = resolved.to_window_options();

    gpui_kit::open_window(win_options, cx, |window, cx| {
        cx.new(|cx| AppShell::new(handle, &resolved, font_report.as_ref(), window, cx))
    })
}

/// Mounts `AppShell` onto a headless or live GPUI `App` from an existing [`ClientHandle`].
pub fn open_desktop_shell_window(
    handle: ClientHandle,
    font_report: Option<FontLoadReport>,
    cx: &mut App,
) -> anyhow::Result<Entity<AppShell>> {
    let (_win_handle, view) = open_desktop_shell_window_with_handle(handle, font_report, cx)?;
    Ok(view)
}

/// Read the Windows accessibility preference without changing system settings.
pub(crate) fn sync_system_reduce_motion(cx: &mut App) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        };

        let mut enabled = 0_i32;
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the live i32 output.
        if unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut enabled).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok()
        {
            cx.set_reduce_motion(enabled == 0);
        }
    }
    #[cfg(not(windows))]
    let _ = cx;
}

/// Runs the full desktop application lifecycle (`CstClient::bootstrap` + `gpui_kit::application`).
pub fn run_desktop_app(kit_root: PathBuf, initial_ui: Option<RestartUi>) -> Result<(), String> {
    run_desktop_app_with_options(kit_root, initial_ui, None, None)
}

pub fn run_desktop_app_with_options(
    kit_root: PathBuf,
    initial_ui: Option<RestartUi>,
    data_dir_override: Option<PathBuf>,
    log_filter_override: Option<String>,
) -> Result<(), String> {
    #[cfg(feature = "test-support")]
    ux_probe::init_if_requested(Some(&kit_root));

    let started_at = std::time::Instant::now();
    let layout = match data_dir_override.as_ref() {
        Some(explicit) => cst_os::KitLayout::with_data_dir(&kit_root, explicit)?,
        None => cst_os::KitLayout::new(&kit_root)?,
    };
    let mut log_opts = cst_log::LogOptions::new(cst_collect::ProcessRole::Desktop, layout.clone());
    log_opts.filter_override = log_filter_override.clone();
    log_opts.install_diagnostic_bridge = true;
    let (hub, logger) = cst_log::LoggerHandle::init(log_opts);
    let pub_env = cst_os::probe_public_os_environment();
    let kit_ver = read_kit_version_file(layout.root(), option_env!("CST_BUILD_VERSION")).ok();
    cst_collect::emit_collected!(
        &hub,
        cst_collect::EventDomain::Process,
        cst_collect::SeverityLevel::Info,
        "process.start",
        "桌面端主进程启动" => |d| d.with_attributes(cst_collect::CollectedPayload::process(
            cst_collect::ProcessAttributes {
                kit_version: kit_ver,
                is_admin: pub_env.is_admin,
                root_dir: Some(layout.display_root().to_string_lossy().into_owned()),
                data_dir: Some(layout.display_data_dir().to_string_lossy().into_owned()),
                ..Default::default()
            },
        ))
    );
    cst_collect::emit_collected!(
        &hub,
        cst_collect::EventDomain::Process,
        cst_collect::SeverityLevel::Info,
        "process.environment_ready",
        "桌面端公开宿主环境已采集" => |d| d.with_attributes(cst_collect::CollectedPayload::process(
            cst_collect::ProcessAttributes {
                is_admin: pub_env.is_admin,
                os_platform: Some(pub_env.os_platform),
                os_name: pub_env.os_name,
                os_version: (!pub_env.os_version.is_empty()).then_some(pub_env.os_version),
                os_display_version: pub_env.os_display_version,
                os_arch: pub_env.os_arch,
                is_windows_pe: pub_env.is_windows_pe,
                ..Default::default()
            },
        ))
    );

    let (desktop_exe, server_exe, updater_exe) = resolve_sibling_kit_binaries(&kit_root)?;
    let mut server_extra_args = Vec::new();
    if let Some(ref d) = data_dir_override {
        server_extra_args.push(std::ffi::OsString::from("--data-dir"));
        server_extra_args.push(d.as_os_str().to_os_string());
    }
    if let Some(ref spec) = log_filter_override {
        server_extra_args.push(std::ffi::OsString::from("--log-filter"));
        server_extra_args.push(std::ffi::OsString::from(spec));
    }
    let updater_recovery_args = server_extra_args.clone();
    if cst_os::global_hotkey_opt_out() {
        server_extra_args.push(std::ffi::OsString::from("--disable-global-hotkeys"));
    }
    if cst_os::runbook_exec_opt_out() {
        server_extra_args.push(std::ffi::OsString::from("--disable-runbook-exec"));
    }
    let mut boot_opts = BootstrapOptions {
        allow_uac_server_spawn: cfg!(windows),
        fallback_unelevated_on_uac_cancel: cfg!(windows),
        expected_desktop_exe: Some(desktop_exe),
        expected_server_exe: Some(server_exe),
        expected_updater_exe: Some(updater_exe),
        updater_recovery_args,
        server_extra_args,
        collection_hub: Some(hub.clone()),
        ..BootstrapOptions::default()
    };
    if std::env::var("CST_ALLOW_UNELEVATED").as_deref() == Ok("1") {
        boot_opts.require_elevation = false;
        boot_opts.allow_uac_server_spawn = false;
    }

    enum StartupClient {
        Ready(CstClient),
        Pending(PendingClientBootstrap),
    }

    let prepared_client = match CstClient::prepare_bootstrap(&kit_root, boot_opts) {
        Ok(PreparedBootstrap::ActivatedExisting { owner_pid }) => {
            cst_collect::emit_collected!(
                &hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Info,
                "process.single_instance_result",
                format!("已唤醒同目录既有桌面实例（PID {owner_pid}）") => |d| d.with_attributes(
                    cst_collect::CollectedPayload::process(cst_collect::ProcessAttributes {
                        wakeup_outcome: Some("activated_existing".to_owned()),
                        ..Default::default()
                    })
                )
            );
            cst_collect::emit_collected!(
                &hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Info,
                "process.stop",
                "单实例唤醒完成并退出当前进程" => |d| d
                    .with_duration_ms(Some(started_at.elapsed().as_millis() as u64))
                    .with_attributes(cst_collect::CollectedPayload::process(
                        cst_collect::ProcessAttributes {
                            exit_reason: Some("activated_existing".to_owned()),
                            stop_origin: Some("single_instance".to_owned()),
                            ..Default::default()
                        },
                    ))
            );
            let _ = logger.flush_and_close(std::time::Duration::from_millis(500));
            return Ok(());
        }
        Ok(PreparedBootstrap::Started(c)) => {
            cst_collect::emit_collected!(
                &hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Info,
                "process.single_instance_result",
                "已获取桌面单实例锁" => |d| d.with_attributes(
                    cst_collect::CollectedPayload::process(cst_collect::ProcessAttributes {
                        wakeup_outcome: Some("acquired".to_owned()),
                        ..Default::default()
                    })
                )
            );
            StartupClient::Ready(c)
        }
        Ok(PreparedBootstrap::Pending(pending)) => {
            cst_collect::emit_collected!(
                &hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Info,
                "process.single_instance_result",
                "已获取桌面单实例锁" => |d| d.with_attributes(
                    cst_collect::CollectedPayload::process(cst_collect::ProcessAttributes {
                        wakeup_outcome: Some("acquired".to_owned()),
                        ..Default::default()
                    })
                )
            );
            StartupClient::Pending(pending)
        }
        Err(err) => {
            let msg = err.to_string();
            cst_collect::emit_collected!(
                &hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Error,
                "process.stop",
                "桌面端启动引导失败" => |d| d
                    .with_duration_ms(Some(started_at.elapsed().as_millis() as u64))
                    .with_attributes(cst_collect::CollectedPayload::process(
                        cst_collect::ProcessAttributes {
                            exit_reason: Some("bootstrap_failed".to_owned()),
                            stop_origin: Some("bootstrap".to_owned()),
                            ..Default::default()
                        },
                    ))
                    .with_error(cst_collect::ErrorDetail::new("bootstrap_failed", msg.clone()))
            );
            let _ = logger.flush_and_close(std::time::Duration::from_millis(500));
            return Err(msg);
        }
    };

    // Track 3: Pre-read bundled font payloads from disk in parallel with GPUI/D3D11 init and server boot.
    let font_kit_root = kit_root.clone();
    let font_preload_handle = std::thread::Builder::new()
        .name("cst-font-preload".into())
        .spawn(move || preload_bundled_fonts_bytes(&font_kit_root))
        .ok();

    let hub_for_app = hub.clone();
    let logger_for_app = logger.clone();
    let layout_for_app = layout;
    let stopped_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped_for_app = stopped_flag.clone();
    let bootstrap_error = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let bootstrap_error_for_app = bootstrap_error.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            cx.set_global(DesktopRuntimeObservabilityGlobal {
                layout: layout_for_app.clone(),
                hub: hub_for_app.clone(),
                logger: logger_for_app.clone(),
                started_at,
                stopped: stopped_for_app.clone(),
            });
            let font_report = match font_preload_handle.and_then(|h| h.join().ok()) {
                Some(preloaded) => register_preloaded_fonts(preloaded, cx),
                None => load_bundled_fonts(&kit_root, cx),
            };
            let (font_lvl, font_src, font_fallback) = match font_report.warning.as_deref() {
                None => (cst_collect::SeverityLevel::Info, "bundled", None),
                Some(w) => (cst_collect::SeverityLevel::Warn, "system_fallback", Some(w.to_owned())),
            };
            cst_collect::emit_collected!(
                &hub_for_app,
                cst_collect::EventDomain::Process,
                font_lvl,
                "process.font_loaded",
                "桌面端字体加载完成" => |d| {
                    let mut draft = d.with_attributes(cst_collect::CollectedPayload::process(
                        cst_collect::ProcessAttributes {
                            font_source: Some(font_src.to_owned()),
                            ..Default::default()
                        },
                    ));
                    if let Some(reason) = font_fallback {
                        draft = draft.with_error(cst_collect::ErrorDetail::new("font_fallback", reason));
                    }
                    draft
                }
            );
            #[cfg(feature = "test-support")]
            ux_probe::mark_fonts_loaded();
            gpui_kit::init(cx);
            cx.set_cursor_hide_mode(gpui::CursorHideMode::Never);
            register_shell_keys(cx);
            sync_system_reduce_motion(cx);

            let client = match prepared_client {
                StartupClient::Ready(c) => c,
                StartupClient::Pending(pending) => match pending.finish() {
                    Ok(c) => c,
                    Err(err) => {
                        *bootstrap_error_for_app.lock().expect("bootstrap_error lock") =
                            Some(err.to_string());
                        cx.quit();
                        return;
                    }
                },
            };
            #[cfg(feature = "test-support")]
            ux_probe::mark_bootstrap_done();

            let handle = client.handle().clone();
            let startup_view = match initial_ui {
                Some(RestartUi::Tui) => cst_client::WorkspaceView::Tui,
                Some(RestartUi::Desktop) => cst_client::WorkspaceView::Gui,
                Some(RestartUi::Web) | None => match handle.snapshot().desktop_settings.default_view {
                    cst_client::DefaultViewDto::Tui => cst_client::WorkspaceView::Tui,
                    cst_client::DefaultViewDto::Gui => cst_client::WorkspaceView::Gui,
                },
            };
            handle.with_workspace_mut(|ws| ws.switch_view(startup_view, None));
            cx.set_global(OwnedClientGlobal(client));

            if record_window_result(open_desktop_shell_window(handle, Some(font_report), cx), &bootstrap_error_for_app) {
                #[cfg(feature = "test-support")]
                ux_probe::mark_window_opened();
            } else {
                cx.quit();
            }
        });

    if let Some(msg) = bootstrap_error.lock().expect("bootstrap_error lock").take() {
        if !stopped_flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
            cst_collect::emit_collected!(
                &hub,
                cst_collect::EventDomain::Process,
                cst_collect::SeverityLevel::Error,
                "process.stop",
                "桌面端启动引导失败" => |d| d
                    .with_duration_ms(Some(started_at.elapsed().as_millis() as u64))
                    .with_attributes(cst_collect::CollectedPayload::process(
                        cst_collect::ProcessAttributes {
                            exit_reason: Some("bootstrap_failed".to_owned()),
                            stop_origin: Some("bootstrap".to_owned()),
                            ..Default::default()
                        },
                    ))
                    .with_error(cst_collect::ErrorDetail::new("bootstrap_failed", msg.clone()))
            );
            let _ = logger.flush_and_close(std::time::Duration::from_millis(500));
        }
        return Err(msg);
    }

    if !stopped_flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
        cst_collect::emit_collected!(
            &hub,
            cst_collect::EventDomain::Process,
            cst_collect::SeverityLevel::Info,
            "process.stop",
            "桌面端主循环结束退出" => |d| d
                .with_duration_ms(Some(started_at.elapsed().as_millis() as u64))
                .with_attributes(cst_collect::CollectedPayload::process(
                    cst_collect::ProcessAttributes {
                        exit_reason: Some("quit".to_owned()),
                        stop_origin: Some("app_loop".to_owned()),
                        ..Default::default()
                    },
                ))
        );
        let _ = logger.flush_and_close(std::time::Duration::from_millis(500));
    }
    Ok(())
}

pub(crate) fn clipboard_image_default_name(format: gpui::ImageFormat) -> String {
    match format {
        gpui::ImageFormat::Jpeg => "clipboard.jpg".to_owned(),
        gpui::ImageFormat::Gif => "clipboard.gif".to_owned(),
        gpui::ImageFormat::Webp => "clipboard.webp".to_owned(),
        _ => "clipboard.png".to_owned(),
    }
}

/// Normalizes pasted clipboard image bytes for attachment admission:
/// - Passes PNG / JPEG / GIF / WebP through untouched (zero re-encoding).
/// - Transcodes `CF_DIB`-derived BMP or TIFF clipboard images into PNG via `cst-image`
///   (lossless balanced PNG first, stepping down to the default 2K Medium preset only if the
///   lossless PNG exceeds the 12 MiB submission limit).
/// - Leaves all other payloads untouched so `ImagePool::admit_image` reports its standard error.
pub(crate) fn normalize_pasted_image_bytes(
    bytes: Vec<u8>,
) -> Result<Vec<u8>, cst_client::ClientError> {
    let is_bmp = bytes.starts_with(b"BM");
    let is_tiff = bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*");
    if !is_bmp && !is_tiff {
        return Ok(bytes);
    }
    let (rgba, w, h) = cst_image::decode_to_rgba(&bytes)
        .map_err(|e| cst_client::ClientError::InvalidImage(format!("剪贴板图片解码失败：{e}")))?;
    let lossless_cfg = cst_image::ScreenshotCompressionConfig {
        preset: cst_image::CompressionPreset::Lossless,
        format: cst_image::ImageFormat::Png,
        ..Default::default()
    };
    let png = cst_image::compress_rgba_for_screenshot(&rgba, w, h, &lossless_cfg)
        .map_err(|e| cst_client::ClientError::InvalidImage(format!("剪贴板图片转码失败：{e}")))?;
    if png.bytes.len() <= cst_client::MAX_SUBMISSION_IMAGE_BYTES {
        return Ok(png.bytes);
    }
    let fallback = cst_image::compress_rgba_for_screenshot(
        &rgba,
        w,
        h,
        &cst_image::ScreenshotCompressionConfig::default(),
    )
    .map_err(|e| cst_client::ClientError::InvalidImage(format!("剪贴板图片压缩失败：{e}")))?;
    Ok(fallback.bytes)
}

fn record_window_result<T>(
    result: anyhow::Result<T>,
    error: &std::sync::Mutex<Option<String>>,
) -> bool {
    if let Err(err) = result {
        *error.lock().expect("bootstrap_error lock") = Some(err.to_string());
        return false;
    }
    true
}

#[test]
fn window_creation_failure_reaches_bootstrap_error() {
    let error = std::sync::Mutex::new(None);
    assert!(record_window_result(Ok(()), &error));
    assert!(!record_window_result::<()>(
        Err(anyhow::anyhow!("window unavailable")),
        &error
    ));
    assert_eq!(
        error.into_inner().unwrap().as_deref(),
        Some("window unavailable")
    );
}

#[cfg(test)]
mod clipboard_paste_tests {
    use super::*;

    #[test]
    fn normalize_pasted_image_bytes_passes_png_through_and_transcodes_bmp() {
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let png = cst_image::encode_png_lossless(&rgba, 2, 2, 1).unwrap();
        assert_eq!(
            normalize_pasted_image_bytes(png.clone()).unwrap(),
            png,
            "PNG bytes must pass through without re-encoding"
        );

        // Build a valid 2x2 32-bit bottom-up BMP (same layout as Windows CF_DIB paste).
        let mut bmp = Vec::new();
        let img = image::RgbaImage::from_raw(2, 2, rgba.clone()).unwrap();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .unwrap();
        assert!(bmp.starts_with(b"BM"));

        let converted = normalize_pasted_image_bytes(bmp).unwrap();
        assert!(converted.starts_with(b"\x89PNG\r\n\x1a\n"));
        let (decoded, w, h) = cst_image::decode_to_rgba(&converted).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, rgba);

        // Non-BMP/TIFF invalid bytes pass through for WorkspaceState image pool to reject.
        let ws = cst_client::WorkspaceState::default();
        let bad = normalize_pasted_image_bytes(b"not-an-image".to_vec()).unwrap();
        assert!(ws.image_pool().admit_image(bad, None).is_err());
    }

    #[test]
    fn parse_cli_args_accepts_disable_runbook_exec() {
        let parsed = parse_cli_args(["--disable-runbook-exec".to_owned()]).expect("valid flag");
        assert!(parsed.disable_runbook_exec);
        let default_args = parse_cli_args(std::iter::empty()).expect("default args");
        assert!(!default_args.disable_runbook_exec);
    }
}
