// Shim modules forwarding to pollis_core::commands::*; install_kind reads Tauri bundle metadata.
pub mod auth;
// Idle auto-lock (#851).
pub mod autolock;
pub mod blocks;
// Bots (#1182).
pub mod bots;
pub mod discord_bridge;
pub mod discord_claim;
pub mod bookmarks;
pub mod export;
pub mod device_enrollment;
pub mod device_link;
// Biometric unlock (#1685): test harness only, desktop is exempt (see the file).
#[cfg(feature = "test-harness")]
pub mod device_unlock;
pub mod diagnostics;
pub mod dm;
// Custom per-group emoji (#848).
pub mod emoji;
pub mod groups;
// Copy message history between two of one account's devices (#1735).
pub mod history_transfer;
// Importing another platform's export into a group: Slack structure and history (#1179).
// Desktop only (`import` feature, on by default).
#[cfg(feature = "import")]
pub mod import;
pub mod install_kind;
// Sender-generated link previews (#1987).
pub mod link_preview;
// OS media permissions: shell-runtime only, never touches pollis-core.
#[cfg(feature = "native-shell")]
pub mod media_permissions;
pub mod messages;
pub mod mls;
pub mod overlay;
pub mod pathscope;
pub mod pin;
pub mod file_keys;
pub mod pinned_messages;
pub mod poster;
pub mod r2;
pub mod relay_serving;
// Release notes on the Update page (#1916): reads the updater feed, so it lives in the shell.
pub mod release_notes;
pub mod safety;
pub mod staging;
pub mod terminal;
pub mod transparency;
pub mod update;
// The desktop auto-update, with the transparency-log check before install (#2315).
pub mod verified_update;
pub mod client_policy;
pub mod offline;
pub mod user;
pub mod vault;

// Gated: pollis-core's `livekit_stub` lacks these command fns.
#[cfg(feature = "media")]
pub mod camera;
#[cfg(feature = "media")]
pub mod livekit;
#[cfg(feature = "media")]
pub mod screenshare;
pub mod server;
#[cfg(feature = "media")]
pub mod sfx;
#[cfg(feature = "media")]
pub mod voice;
#[cfg(feature = "media")]
pub mod voice_test;

// Helper modules referenced by tests and shims under short paths; voice_* are media-gated.
pub use pollis_core::commands::account_identity;
#[cfg(feature = "media")]
pub use pollis_core::commands::{voice_apm, voice_denoiser, voice_e2ee};
