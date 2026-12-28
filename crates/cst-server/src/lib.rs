#![warn(unreachable_pub)]

//! Local multi-session HTTP/SSE server for CST Pilot (`cst-desktop`, built-in TUI, and Web).
pub mod auth_guard;
pub mod aux_llm;
pub mod capture;
pub mod discovery;
pub mod error;
pub mod exports;
pub(crate) mod locks;
pub mod mode;
pub mod oauth;
pub(crate) mod project_files;
pub mod pwsh_shell;
pub mod routes;
pub(crate) mod runbook;
pub(crate) mod server;
pub mod session;
pub(crate) mod settings;
pub(crate) mod state;
pub mod voice;

pub use pwsh_shell::ShellLauncherFn;
pub use runbook::RunbookExecutorFn;
pub use server::RunningServer;
pub use state::{DEFAULT_SERVER_PORT, ServerConfig, ServerState};
