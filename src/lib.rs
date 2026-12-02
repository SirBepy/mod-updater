//! Core of Mod Updater: everything except the tray window lives here so it can be tested
//! headless against a local HTTP server.

pub mod config;
pub mod detect;
pub mod glob;
pub mod http;
pub mod install;
pub mod log;
pub mod manifest;
pub mod meta;
pub mod modrinth;
pub mod paths;
pub mod sha;
pub mod state;
pub mod text;
pub mod timefmt;
pub mod version;
pub mod win;

/// Network policy. HTTPS is mandatory; plain HTTP is only ever accepted for loopback
/// hosts, and only when the local config explicitly opts in (used for testing against
/// a server on this machine, where there is no network to be intercepted on).
#[derive(Clone, Copy, Debug, Default)]
pub struct Policy {
    pub allow_loopback_http: bool,
}

/// Largest single file a manifest may declare.
pub const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Largest total download a manifest may declare.
pub const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
/// Largest manifest document accepted.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Most files a manifest may list.
pub const MAX_FILES: usize = 500;
