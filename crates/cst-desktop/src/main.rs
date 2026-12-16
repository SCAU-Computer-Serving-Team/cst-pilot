#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write as _;
use std::process::ExitCode;

use cst_desktop::{
    DESKTOP_CLI_USAGE, forward_standalone_web_with_overrides, parse_cli_args,
    run_desktop_app_with_options, run_desktop_health_check,
};
use cst_os::RestartUi;

fn show_error_dialog(message: &str) {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::PCWSTR;

        let title: Vec<u16> = OsStr::new("CST Pilot").encode_wide().chain([0]).collect();
        let body: Vec<u16> = OsStr::new(message).encode_wide().chain([0]).collect();
        // SAFETY: The title and body are NUL-terminated and borrowed through the synchronous call.
        unsafe {
            let _ = MessageBoxW(
                Some(HWND::default()),
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("{message}");
    }
}

fn main() -> ExitCode {
    let cli = match parse_cli_args(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(msg) => {
            cst_os::attach_parent_console_if_stdio_missing();
            let _ = writeln!(std::io::stderr(), "{msg}");
            let _ = std::io::stderr().flush();
            return ExitCode::FAILURE;
        }
    };

    if cli.help {
        cst_os::attach_parent_console_if_stdio_missing();
        let _ = writeln!(std::io::stdout(), "{DESKTOP_CLI_USAGE}");
        let _ = std::io::stdout().flush();
        return ExitCode::SUCCESS;
    }

    if cli.health_check {
        cst_os::attach_parent_console_if_stdio_missing();
    }

    if cli.disable_global_hotkeys {
        // SAFETY: Called strictly at single-threaded `fn main()` entry before GPUI/Tokio start.
        unsafe {
            std::env::set_var("CST_DISABLE_GLOBAL_HOTKEYS", "1");
        }
    }
    if cli.disable_runbook_exec {
        // SAFETY: Called strictly at single-threaded `fn main()` entry before GPUI/Tokio start.
        unsafe {
            std::env::set_var("CST_DISABLE_RUNBOOK_EXEC", "1");
        }
    }

    let has_explicit_kit_root = cli.kit_root.is_some();
    let has_explicit_data_dir = cli.data_dir.is_some();
    let has_explicit_log_filter = cli.log_filter.is_some();
    let has_explicit_disable_hotkeys = cli.disable_global_hotkeys;
    let kit_root = match cli
        .kit_root
        .map(Ok)
        .unwrap_or_else(cst_os::resolve_kit_root)
    {
        Ok(root) => root,
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "{msg}");
            let _ = std::io::stderr().flush();
            if !cli.health_check {
                show_error_dialog(&msg);
            }
            return ExitCode::FAILURE;
        }
    };

    // 1. Pre-GUI, pre-UAC, lock-free `--health-check` fast path
    if cli.health_check {
        return match run_desktop_health_check(&kit_root, option_env!("CST_BUILD_VERSION")) {
            Ok(version) => {
                let _ = writeln!(std::io::stdout(), "cst-pilot {version}");
                let _ = std::io::stdout().flush();
                ExitCode::SUCCESS
            }
            Err(msg) => {
                let _ = writeln!(std::io::stderr(), "{msg}");
                let _ = std::io::stderr().flush();
                ExitCode::FAILURE
            }
        };
    }

    // 2. `--ui web` standalone browser forwarding
    if cli.ui == Some(RestartUi::Web) {
        return match forward_standalone_web_with_overrides(
            &kit_root,
            cli.data_dir.as_deref(),
            cli.log_filter.as_deref(),
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                show_error_dialog(&msg);
                ExitCode::FAILURE
            }
        };
    }

    // 3. Desktop GUI host (including `--ui tui`, which still renders inside the GPUI window)
    // stays at Medium Integrity Level (asInvoker) so Windows UIPI never blocks third-party
    // screenshot tools (Snowshot / WeChat / QQ / Snipaste) or Explorer drag-and-drop while CST
    // Pilot is active. If launched from an elevated parent (UAC split-token Full), automatically
    // de-elevate via Explorer shell token or Windows SAFER normal-user token while `cst-server.exe`
    // handles elevated diagnostics, global hotkeys, and privileged capture operations (P1-09).
    match cst_os::relaunch_gui_unelevated_via_shell(&kit_root) {
        Ok(cst_os::DeElevationOutcome::RelaunchedUnelevated) => return ExitCode::SUCCESS,
        Ok(
            cst_os::DeElevationOutcome::AlreadyUnelevated
            | cst_os::DeElevationOutcome::KeptElevated,
        ) => {}
        Err(msg) => {
            show_error_dialog(&msg);
            return ExitCode::FAILURE;
        }
    }
    let _ = (
        has_explicit_kit_root,
        has_explicit_data_dir,
        has_explicit_log_filter,
        has_explicit_disable_hotkeys,
    );

    // 4. Register per-user AUMID early so Windows native Toast notifications display CST Pilot identity.
    cst_capture::ensure_notification_identity(None);

    // 5. Desktop GUI lifecycle
    match run_desktop_app_with_options(kit_root, cli.ui, cli.data_dir, cli.log_filter) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            show_error_dialog(&msg);
            ExitCode::FAILURE
        }
    }
}
