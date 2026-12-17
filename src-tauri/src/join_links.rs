//! Join links reaching the desktop app (#2401).
//!
//! The installer registers the `pollis` URL scheme (`plugins > deep-link > desktop` in
//! `tauri.conf.json`, read by the bundler: `CFBundleURLTypes` on macOS, the registry on Windows,
//! `x-scheme-handler/pollis` in the Linux `.desktop` file). An "Open in Pollis" button on a
//! server's join page then opens `pollis://join/<host>#<secret>`, which arrives:
//! - on Windows and Linux, as a launch argument: this process's own when it is the first
//!   instance, or handed over by a second launch ([`crate::single_instance`]);
//! - on macOS, as an Apple Event (`RunEvent::Opened`).
//!
//! Only a link the core parses as a join link is kept; anything else is dropped here. The newest
//! one waits in [`PendingJoinLink`] until the renderer takes it (`take_join_link`), and the
//! renderer is told one arrived ([`JOIN_LINK_EVENT`]), so a link that lands before the window is
//! ready is not lost. Nothing is joined until the user says so in the app.

use std::sync::Mutex;

use pollis_core::join_link::{JoinLinkInfo, APP_LINK_PREFIX};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

/// Emitted to the renderer when a join link arrives; it then calls `take_join_link`.
pub const JOIN_LINK_EVENT: &str = "join-link:received";

/// A join link the app was opened with, and what it names.
#[derive(Debug, Clone, Serialize)]
pub struct ReceivedJoinLink {
    pub link: String,
    pub info: JoinLinkInfo,
}

/// The newest join link not yet taken by the renderer.
#[derive(Default)]
pub struct PendingJoinLink(Mutex<Option<ReceivedJoinLink>>);

impl PendingJoinLink {
    /// Keep the first join link among `candidates`, replacing any not yet taken. True when one was
    /// kept.
    pub fn offer<I, S>(&self, candidates: I) -> bool
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let Some(received) = candidates.into_iter().find_map(|raw| parse(raw.as_ref())) else {
            return false;
        };
        *self.0.lock().expect("pending join link lock") = Some(received);
        true
    }

    /// The pending join link, once.
    pub fn take(&self) -> Option<ReceivedJoinLink> {
        self.0.lock().expect("pending join link lock").take()
    }
}

fn parse(raw: &str) -> Option<ReceivedJoinLink> {
    let raw = raw.trim();
    let looks_like_one = raw
        .get(..APP_LINK_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(APP_LINK_PREFIX));
    if !looks_like_one {
        return None;
    }
    match pollis_core::commands::server::parse_join_link(raw) {
        Ok(info) => Some(ReceivedJoinLink { link: raw.to_owned(), info }),
        Err(e) => {
            pollis_core::diag!("[join-link] ignored an app link that is not a join link: {e}");
            None
        }
    }
}

/// Emitted to the renderer for a Discord result link (#2545); the payload carries it.
pub const APP_LINK_EVENT: &str = "app-link:received";

/// The Discord flows' result links (#2545): the relay's result page offers "Open Pollis" as
/// `pollis://discord-move?…` (a move's Add to server) or `pollis://discord-claim?n=…` (Connect
/// Discord). A convenience only: the renderer also checks when the window regains focus.
fn is_discord_result_link(raw: &str) -> bool {
    let raw = raw.trim().to_ascii_lowercase();
    ["pollis://discord-move", "pollis://discord-claim"].iter().any(|prefix| {
        raw.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['?', '/']))
    })
}

#[derive(Clone, Serialize)]
struct AppLink {
    url: String,
}

/// Keep a join link from `candidates` (launch arguments or opened URLs), bring the window
/// forward, and tell the renderer. A Discord result link goes to the renderer as it is.
pub fn receive<I, S>(app: &AppHandle, candidates: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let candidates: Vec<String> = candidates.into_iter().map(|c| c.as_ref().to_owned()).collect();
    let mut raised = false;
    for link in candidates.iter().filter(|c| is_discord_result_link(c)) {
        if !raised {
            crate::tray::show_main_window(app);
            raised = true;
        }
        let _ = app.emit(APP_LINK_EVENT, AppLink { url: link.trim().to_owned() });
    }
    let Some(pending) = app.try_state::<PendingJoinLink>() else {
        return;
    };
    if pending.offer(&candidates) {
        crate::tray::show_main_window(app);
        let _ = app.emit(JOIN_LINK_EVENT, ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollis_api::join_link::{IdentityDigest, JoinSecret};

    fn app_link() -> String {
        JoinSecret { identity: IdentityDigest([7; 32]), cert_sha256: None, invite: None }
            .app_link("https://chat.acme.lan")
            .unwrap()
    }

    #[test]
    fn only_a_join_link_is_kept_and_taken_once() {
        let pending = PendingJoinLink::default();
        assert!(!pending.offer(["--minimized", "pollis://m/a/b", "pollis://join/chat.acme.lan#junk"]));
        assert!(pending.take().is_none());
        assert!(pending.offer(["--minimized".to_string(), app_link()]));
        let taken = pending.take().unwrap();
        assert_eq!(taken.link, app_link());
        assert_eq!(taken.info.url, "https://chat.acme.lan");
        assert!(pending.take().is_none(), "taken once");
    }

    #[test]
    fn a_web_link_on_the_command_line_is_not_an_app_link() {
        let web = JoinSecret { identity: IdentityDigest([7; 32]), cert_sha256: None, invite: None }
            .link("https://chat.acme.lan");
        assert!(!PendingJoinLink::default().offer([web]));
    }

    #[test]
    fn only_the_discord_result_links_go_to_the_renderer() {
        assert!(is_discord_result_link("pollis://discord-move?group=g&result=ok"));
        assert!(is_discord_result_link("POLLIS://discord-claim?n=abc"));
        assert!(is_discord_result_link("pollis://discord-move"));
        assert!(!is_discord_result_link("pollis://discord-movement"));
        assert!(!is_discord_result_link("pollis://join/chat.acme.lan#x"));
        assert!(!is_discord_result_link("https://discord.com/oauth2/authorize"));
        assert!(!is_discord_result_link("--minimized"));
    }
}
