#![warn(unreachable_pub)]

//! Cross-surface E2E harness for CST Pilot (Desktop GPUI, built-in TUI, local Web, and real process).
//!
//! Compilation lanes are strictly separated by Cargo features:
//! - `default = []`: base fixture, programmable OpenAI-SSE mock LLM, driver contracts, UI tree catalog,
//!   failure bundle writer, security invariants, and live-DeepSeek consent gate.
//! - `inprocess-server`: boots real `cst-server::RunningServer` + `cst-kit::KitHost` in-process.
//! - `desktop`: headless GPUI + built-in TUI driver on top of real in-process `RunningServer`.
//! - `web`: real local Edge/Chrome CDP driver via `chromiumoxide`.
//! - `process`: lightweight black-box verification for built `cst-pilot.exe` & `cst-server.exe`.
//! - `live-ds`: explicit-consent real DeepSeek (`deepseek-flash`) validation gate.

pub mod driver;
pub mod failure_bundle;
pub mod fixture;
pub mod invariants;
pub mod live_ds_gate;
pub mod mock_llm;
pub mod monkey;
pub mod ui_tree;

#[cfg(feature = "inprocess-server")]
pub mod server_harness;

#[cfg(feature = "desktop")]
pub mod desktop_driver;

#[cfg(feature = "web")]
pub mod web_driver;
