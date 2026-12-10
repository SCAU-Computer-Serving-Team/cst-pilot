#[path = "../common/mod.rs"]
mod common;

#[cfg(windows)]
mod shell_and_mode_ui;
#[cfg(windows)]
mod tui_integration;
mod workbench_and_ime_ui;
