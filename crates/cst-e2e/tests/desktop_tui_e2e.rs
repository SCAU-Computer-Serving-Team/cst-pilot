//! Headless desktop and built-in TUI journeys on the real loopback server.

use std::time::Duration;

use cst_e2e::desktop_driver::DesktopHarness;

const UI: Duration = Duration::from_secs(15);

#[path = "desktop_tui/export.rs"]
mod export;
#[path = "desktop_tui/monkey_property.rs"]
mod monkey_property;
#[path = "desktop_tui/registry.rs"]
mod registry;
#[path = "desktop_tui/settings.rs"]
mod settings;
#[path = "desktop_tui/shell.rs"]
mod shell;
#[path = "desktop_tui/streaming.rs"]
mod streaming;
#[path = "desktop_tui/tools.rs"]
mod tools;
#[path = "desktop_tui/tui.rs"]
mod tui;
