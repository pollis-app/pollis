pub mod account_identity;
pub mod auth;
// Bots (#1182): pairing, host approvals, unattended start, admin commands.
pub mod bots;
pub mod pin;
// Biometric unlock on mobile, on top of the PIN (#1685).
pub mod device_unlock;
pub mod autolock;
// Profile pictures as local renditions, for mobile (no loopback server).
pub mod avatar;
pub mod blocks;
// The minimum-version check (#1611).
pub mod client_policy;
pub mod bookmarks;
pub mod device_enrollment;
pub mod device_link;
// Sealing the account seed to a new device or bot host, hybrid post-quantum (#2314).
pub mod seed_handover;
pub mod diagnostics;
pub mod export;
// Separate module so `export.rs` can be scanned as local.
pub mod export_fetch;
/// The client half of the DS directory + account READ endpoints (#987).
pub(crate) mod ds_reads;
pub mod emoji;
pub mod user;
pub mod user_cache;
pub mod groups;
/// Importing another platform's export into a group: structure (#1180, #1179) and Slack
/// history (#1179). Behind the `import` feature, which only the desktop app turns on.
#[cfg(feature = "import")]
pub mod import;
/// Setting up Discord forwarding through the group's Discord bridge App and the relay (#1180).
pub mod discord_bridge;
/// Members claim the Discord messages forwarded for them (#2465).
pub mod discord_claim;
// Copy message history between two of one account's devices (#1735).
pub mod history_transfer;
pub mod messages;
pub mod dm;
// LiveKit: real impl with `realtime` (desktop, bot runtime), no-op stub otherwise (#185).
#[cfg(feature = "realtime")]
pub mod livekit;
#[cfg(not(feature = "realtime"))]
#[path = "livekit_stub.rs"]
pub mod livekit;
// Sender-generated link previews (#1987).
pub mod link_preview;
// Pure wire-payload builders, outside the media gate so they test on every target.
pub mod livekit_signalling;
// Participant-identity grammar (#836); pure, outside the media gate.
pub mod livekit_identity;
// Resolving a room's participants and the people present (#2059); outside the media gate.
pub mod livekit_roster;
pub mod mls;
pub mod offline;
pub mod overlay;
// NOT `pin` — that module is the device-unlock PIN.
pub mod file_keys;
pub mod pinned_messages;
pub mod poster;
pub mod push;
pub mod r2;
pub mod shared_files;
pub mod vault;
// Serving relays for others (#813); independent of `overlay`.
pub mod relay_serving;
pub mod safety;
// Safety-number verification carried across a user's own devices (#2482).
pub mod verification_sync;
pub mod staging;
pub mod transparency;
pub mod server;
#[cfg(feature = "media")]
pub mod sfx;
// Windows stub until ConPTY is wired; gated out on mobile.
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
#[path = "terminal_unix.rs"]
pub mod terminal;
#[cfg(target_os = "windows")]
#[path = "terminal_windows.rs"]
pub mod terminal;
// Not behind the PTY cfg: the settings UI needs the flag everywhere.
pub mod terminal_gate;
pub mod update;
#[cfg(feature = "media")]
pub mod camera;
#[cfg(feature = "media")]
pub mod screenshare;
#[cfg(feature = "media")]
pub mod voice;
#[cfg(feature = "media")]
pub mod voice_apm;
// The stub keeps the MLS-path call site #[cfg]-free.
#[cfg(feature = "media")]
pub mod voice_e2ee;
#[cfg(not(feature = "media"))]
#[path = "voice_e2ee_stub.rs"]
pub mod voice_e2ee;
// Outside the media gate so the mapping is tested on every target.
pub mod voice_key_ring;
// Typed join failures; always compiled because `error::Error` names them.
pub mod voice_join_error;
#[cfg(feature = "media")]
pub mod voice_denoiser;
#[cfg(feature = "media")]
pub mod voice_test;
