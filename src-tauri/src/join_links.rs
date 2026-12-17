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
//!
//! Group invite links (`pollis://invite/<token>`, the "Open in Pollis" button on
//! pollis.com/invite/…) arrive the same three ways. The newest waits in [`PendingInviteLink`]
//! until the renderer takes it (`take_invite_link`), after [`INVITE_LINK_EVENT`]; the renderer
//! opens its invite page with the token filled in, and nothing is redeemed until the user presses
//! Join.
//!
//! Discord's result links (#2545) arrive the same way too: the relay's result page offers "Open
//! Pollis" as `pollis://discord-move?…` (a move's Add to server) or `pollis://discord-claim?n=…`
//! (Connect Discord). The newest waits in [`PendingDiscordLink`] until the renderer takes it
//! (`take_discord_link`), after [`DISCORD_LINK_EVENT`]. A convenience only: the renderer also asks
//! the core when the window regains focus.

use std::sync::Mutex;

use pollis_core::join_link::{JoinLinkInfo, APP_LINK_PREFIX};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

/// Emitted to the renderer when a join link arrives; it then calls `take_join_link`.
pub const JOIN_LINK_EVENT: &str = "join-link:received";

/// Emitted to the renderer when an invite link arrives; it then calls `take_invite_link`.
pub const INVITE_LINK_EVENT: &str = "invite-link:received";

/// Emitted to the renderer when a Discord result link arrives; it then calls `take_discord_link`.
pub const DISCORD_LINK_EVENT: &str = "discord-link:received";

/// The app-link form of a group invite link.
const INVITE_LINK_PREFIX: &str = "pollis://invite/";

/// A join link the app was opened with, and what it names.
#[derive(Debug, Clone, Serialize)]
pub struct ReceivedJoinLink {
    pub link: String,
    pub info: JoinLinkInfo,
}

/// An app link the shell keeps for the renderer: what [`Pending::offer`] picks out of launch
/// arguments or opened URLs.
pub trait AppLink: Sized {
    fn from_candidate(raw: &str) -> Option<Self>;
}

impl AppLink for ReceivedJoinLink {
    fn from_candidate(raw: &str) -> Option<Self> {
        parse(raw)
    }
}

/// The token of a `pollis://invite/<token>` group invite link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct InviteToken(pub String);

impl AppLink for InviteToken {
    fn from_candidate(raw: &str) -> Option<Self> {
        invite_token(raw).map(InviteToken)
    }
}

/// A Discord flow's result link, as it arrived (the renderer reads its query).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct DiscordResultLink(pub String);

impl AppLink for DiscordResultLink {
    fn from_candidate(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        is_discord_result_link(raw).then(|| DiscordResultLink(raw.to_owned()))
    }
}

/// `pollis://discord-move…` or `pollis://discord-claim…`, the scheme and path in any case.
fn is_discord_result_link(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    ["pollis://discord-move", "pollis://discord-claim"].iter().any(|prefix| {
        lower
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['?', '/']))
    })
}

/// The newest app link of one kind not yet taken by the renderer.
pub struct Pending<T>(Mutex<Option<T>>);

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: AppLink> Pending<T> {
    /// Keep the first link of this kind among `candidates`, replacing any not yet taken. True when
    /// one was kept.
    pub fn offer<I, S>(&self, candidates: I) -> bool
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let Some(link) = candidates
            .into_iter()
            .find_map(|raw| T::from_candidate(raw.as_ref()))
        else {
            return false;
        };
        *self.0.lock().expect("pending app link lock") = Some(link);
        true
    }

    /// The pending link, once.
    pub fn take(&self) -> Option<T> {
        self.0.lock().expect("pending app link lock").take()
    }
}

/// The newest join link not yet taken by the renderer.
pub type PendingJoinLink = Pending<ReceivedJoinLink>;

/// The newest invite link's token not yet taken by the renderer.
pub type PendingInviteLink = Pending<InviteToken>;

/// The newest Discord result link not yet taken by the renderer.
pub type PendingDiscordLink = Pending<DiscordResultLink>;

/// The token of a `pollis://invite/<selector>.<secret>` link: its shape only, as
/// `invite_token::parse` checks it. Whether it admits anyone is the server's call, on Join.
fn invite_token(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let rest = raw
        .get(..INVITE_LINK_PREFIX.len())
        .filter(|head| head.eq_ignore_ascii_case(INVITE_LINK_PREFIX))
        .map(|_| &raw[INVITE_LINK_PREFIX.len()..])?;
    let token = rest
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let (selector, secret) = token.split_once('.')?;
    (ok(selector) && ok(secret)).then(|| token.to_owned())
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
        Ok(info) => Some(ReceivedJoinLink {
            link: raw.to_owned(),
            info,
        }),
        Err(e) => {
            pollis_core::diag!("[join-link] ignored an app link that is not a join link: {e}");
            None
        }
    }
}

/// Keep a join link, an invite link or a Discord result link from `candidates` (launch arguments
/// or opened URLs), bring the window forward, and tell the renderer.
pub fn receive<I, S>(app: &AppHandle, candidates: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let candidates: Vec<String> = candidates
        .into_iter()
        .map(|c| c.as_ref().to_owned())
        .collect();
    keep::<ReceivedJoinLink>(app, &candidates, JOIN_LINK_EVENT);
    keep::<InviteToken>(app, &candidates, INVITE_LINK_EVENT);
    keep::<DiscordResultLink>(app, &candidates, DISCORD_LINK_EVENT);
}

fn keep<T: AppLink + Send + 'static>(app: &AppHandle, candidates: &[String], event: &str) {
    let Some(pending) = app.try_state::<Pending<T>>() else {
        return;
    };
    if pending.offer(candidates) {
        crate::tray::show_main_window(app);
        let _ = app.emit(event, ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollis_api::join_link::{IdentityDigest, JoinSecret};

    fn app_link() -> String {
        JoinSecret {
            identity: IdentityDigest([7; 32]),
            cert_sha256: None,
            invite: None,
        }
        .app_link("https://chat.acme.lan")
        .unwrap()
    }

    #[test]
    fn only_a_join_link_is_kept_and_taken_once() {
        let pending = PendingJoinLink::default();
        assert!(!pending.offer([
            "--minimized",
            "pollis://m/a/b",
            "pollis://join/chat.acme.lan#junk"
        ]));
        assert!(pending.take().is_none());
        assert!(pending.offer(["--minimized".to_string(), app_link()]));
        let taken = pending.take().unwrap();
        assert_eq!(taken.link, app_link());
        assert_eq!(taken.info.url, "https://chat.acme.lan");
        assert!(pending.take().is_none(), "taken once");
    }

    const TOKEN: &str = "AAAAAAAAAAAAAAAA.BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

    #[test]
    fn only_an_invite_link_is_kept_and_taken_once() {
        let pending = PendingInviteLink::default();
        assert!(!pending.offer([
            "--minimized".to_string(),
            "pollis://invite/".to_string(),
            "pollis://invite/no-dot".to_string(),
            "pollis://invite/a.b c".to_string(),
            format!("https://pollis.com/invite/{TOKEN}"),
            app_link(),
        ]));
        assert!(pending.take().is_none());
        assert!(pending.offer([
            "--minimized".to_string(),
            format!("POLLIS://invite/{TOKEN}/?utm=x#y")
        ]));
        assert_eq!(pending.take(), Some(InviteToken(TOKEN.to_owned())));
        assert!(pending.take().is_none(), "taken once");
    }

    #[test]
    fn only_a_discord_result_link_is_kept_and_taken_once() {
        let pending = PendingDiscordLink::default();
        assert!(!pending.offer([
            "--minimized".to_string(),
            "pollis://discord-movement".to_string(),
            "https://discord.com/oauth2/authorize".to_string(),
            format!("pollis://invite/{TOKEN}"),
            app_link(),
        ]));
        assert!(pending.take().is_none());
        assert!(pending.offer(["pollis://discord-move?group=g&result=ok"]));
        assert_eq!(pending.take(), Some(DiscordResultLink("pollis://discord-move?group=g&result=ok".into())));
        assert!(pending.take().is_none(), "taken once");
        assert!(pending.offer([" POLLIS://discord-claim?n=abc "]));
        assert_eq!(pending.take(), Some(DiscordResultLink("POLLIS://discord-claim?n=abc".into())));
        assert!(!PendingJoinLink::default().offer(["pollis://discord-move?group=g"]));
        assert!(!PendingInviteLink::default().offer(["pollis://discord-claim?n=abc"]));
    }

    #[test]
    fn an_invite_link_is_not_a_join_link() {
        assert!(!PendingJoinLink::default().offer([format!("pollis://invite/{TOKEN}")]));
    }

    #[test]
    fn a_web_link_on_the_command_line_is_not_an_app_link() {
        let web = JoinSecret {
            identity: IdentityDigest([7; 32]),
            cert_sha256: None,
            invite: None,
        }
        .link("https://chat.acme.lan");
        assert!(!PendingJoinLink::default().offer([web]));
    }
}
