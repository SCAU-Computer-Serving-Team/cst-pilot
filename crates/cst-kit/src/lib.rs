#![warn(unreachable_pub)]

//! CST Pilot business extensions, built exclusively on public Pi APIs.
pub mod auth;
pub mod bitlocker;
pub mod codemode;
pub(crate) mod collect_bridge;
pub mod diagnostics;
pub mod env_hook;
pub mod image_context;
pub(crate) mod kit;
pub mod ps_common;
pub mod pwsh;
pub mod runbook;
pub mod storage;
pub mod telemetry;
pub mod tools;
pub mod update;

pub use kit::{
    CstPilotExtension, HostedSession, HostedSessionOptions, Kit, KitHost, KitSession,
    OPEN_TOOL_NAMES, SKILL_NAMES,
};
