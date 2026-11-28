//! The unlock's device-cert heal (#2185): [`super::ensure_device_cert`] then
//! [`super::resign_stale_device_certs`], on EVERY unlock.
//!
//! The publish is never skipped (it re-binds a regenerated signer and heals a sibling's cert),
//! but in steady state nothing it publishes has changed, so the unlock need not wait for it.
//! Where it runs is decided by [`placement`]:
//!
//! * **Inline**, before the unlock returns, unless this device provably published exactly these
//!   keys before: no marker, a marker for other keys or another account identity, a bootstrap
//!   session to spend, or a local DB with no MLS state (whose Welcome reset must authenticate
//!   after the publish).
//! * **Background** otherwise, as ONE task whose handle is kept in [`AppState::unlock_heal`].
//!   Every step that can evict or graft a leaf waits for it first ([`settled`]): reconcile, the
//!   external join, the suite migration, and a leaf verdict that would alarm or refuse a Welcome
//!   is taken again after it. [`AppState::settle_background`] waits for it too.
//!
//! The marker is a hash of what the last successful publish bound: the account, this device,
//! both leaf keys and the account identity key (plus the published identity key this device has
//! on record), kept in the local encrypted `kv` table. A marker written under another account
//! can never match, because the account is part of it.

use std::sync::Arc;

use futures_util::future::{BoxFuture, FutureExt, Shared};
use ml_dsa::Keypair as _;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::state::AppState;

/// The local `kv` key holding the marker.
const MARKER_KEY: &str = "device_cert_published";

/// The pending (or finished) background heal: a shared future, so any number of steps can wait
/// for the same task and a finished one answers at once.
pub type HealHandle = Shared<BoxFuture<'static, ()>>;

/// Hash what a publish binds. Each field is length-prefixed, so no two inputs collide.
pub(crate) fn marker(
    user_id: &str,
    device_id: &str,
    ed_pub: &[u8],
    pq_pub: &[u8],
    account_id_pub: &[u8],
    published_account_id_pub: Option<&[u8]>,
) -> String {
    let mut h = Sha256::new();
    h.update(b"pollis/device-cert-published/v1");
    for field in [user_id.as_bytes(), device_id.as_bytes(), ed_pub, pq_pub, account_id_pub] {
        h.update((field.len() as u64).to_be_bytes());
        h.update(field);
    }
    match published_account_id_pub {
        Some(p) => {
            h.update([1u8]);
            h.update((p.len() as u64).to_be_bytes());
            h.update(p);
        }
        None => h.update([0u8]),
    }
    hex::encode(h.finalize())
}

/// Why the heal runs before the unlock returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineReason {
    /// Nothing says this device published before: a fresh or wiped DB, a first unlock after
    /// upgrade, or no local account identity to compute one from.
    NoMarker,
    /// The last publish bound other keys or another identity (a regenerated signer, a new
    /// account identity key).
    MarkerMismatch,
    /// First-device signup: the publish spends the session.
    BootstrapSession,
    /// The local DB holds no MLS state: the Welcome reset must authenticate after the publish.
    FreshLocalDb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    Inline(InlineReason),
    Background,
}

/// Where the unlock's heal runs. `current` is `None` when it cannot be computed. Pure.
pub(crate) fn placement(
    stored: Option<&str>,
    current: Option<&str>,
    bootstrap_session: bool,
    mls_was_empty: bool,
) -> Placement {
    if bootstrap_session {
        return Placement::Inline(InlineReason::BootstrapSession);
    }
    if mls_was_empty {
        return Placement::Inline(InlineReason::FreshLocalDb);
    }
    match (stored, current) {
        (Some(s), Some(c)) if s == c => Placement::Background,
        (Some(_), Some(_)) => Placement::Inline(InlineReason::MarkerMismatch),
        _ => Placement::Inline(InlineReason::NoMarker),
    }
}

/// The marker this device's keys would carry now, or `None` when there is no local DB or no
/// unlocked account identity. Loads (creating if missing) both leaf signers, as the publish
/// does, so a regenerated signer shows up as a mismatch.
async fn current_marker(state: &AppState, user_id: &str, device_id: &str) -> Option<String> {
    let account_id_pub = crate::commands::account_identity::load_account_id_key(state, user_id)
        .await
        .ok()?
        .verifying_key()
        .encode()
        .to_vec();
    let published = crate::commands::account_identity::published_account_id_pub(state, user_id)
        .await
        .ok()
        .flatten();
    let guard = state.local_db.lock().await;
    let db = guard.as_ref()?;
    let provider = super::provider::PollisProvider::new(db.conn());
    let (ed_pub, pq_pub) = super::device::load_device_cert_pubs(&provider, user_id, device_id).ok()?;
    Some(marker(user_id, device_id, &ed_pub, &pq_pub, &account_id_pub, published.as_deref()))
}

fn read_marker(conn: &rusqlite::Connection) -> Option<String> {
    conn.query_row("SELECT value FROM kv WHERE key = ?1", [MARKER_KEY], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

/// Record a successful publish of `(ed_pub, pq_pub)` for `user_id:device_id`. Best-effort: a
/// marker that is not written only keeps the next unlock's heal inline.
pub(crate) async fn record_published(
    state: &AppState,
    user_id: &str,
    device_id: &str,
    ed_pub: &[u8],
    pq_pub: &[u8],
) {
    let Ok(key) = crate::commands::account_identity::load_account_id_key(state, user_id).await else {
        return;
    };
    let account_id_pub = key.verifying_key().encode().to_vec();
    let published = crate::commands::account_identity::published_account_id_pub(state, user_id)
        .await
        .ok()
        .flatten();
    let value = marker(user_id, device_id, ed_pub, pq_pub, &account_id_pub, published.as_deref());
    let guard = state.local_db.lock().await;
    if let Some(db) = guard.as_ref() {
        if let Err(e) = db.conn().execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![MARKER_KEY, value],
        ) {
            crate::diag!("[mls] device cert marker not recorded (non-fatal): {e}");
        }
    }
}

/// The unlock a background heal belongs to: every DS step first checks it is still the
/// unlocked account, so a lock or an account switch makes no further call for it.
pub(crate) struct HealScope {
    user_id: String,
}

/// Whether the heal for `heal_user` may still act, given who is unlocked now. Pure.
pub(crate) fn still_current(unlocked_user: Option<&str>, heal_user: &str) -> bool {
    unlocked_user == Some(heal_user)
}

impl HealScope {
    pub(crate) async fn check_opt(scope: Option<&Self>, state: &AppState) -> Result<()> {
        let Some(scope) = scope else {
            return Ok(());
        };
        let unlocked = state.unlock.lock().await.as_ref().map(|u| u.user_id.clone());
        if still_current(unlocked.as_deref(), &scope.user_id) {
            Ok(())
        } else {
            Err(Error::Other(anyhow::anyhow!(
                "the unlock this cert heal belongs to has ended; standing down"
            )))
        }
    }
}

tokio::task_local! {
    /// Set inside the background heal itself, so nothing it calls can wait for it.
    static IN_HEAL: ();
}

/// Run the heal: publish this device's cert, re-arm Welcome delivery when asked, then re-sign
/// stale sibling certs. Each step is non-fatal, as it always was.
async fn heal(
    state: &Arc<AppState>,
    user_id: &str,
    device_id: Option<&str>,
    reset_welcomes: bool,
    scope: Option<&HealScope>,
) {
    if let Some(device_id) = device_id {
        if let Err(e) = super::device::ensure_device_cert_scoped(state, user_id, device_id, scope).await {
            crate::diag!("[pin] unlock: ensure_device_cert failed (non-fatal): {e}");
        }
    }
    // Fresh local DB: re-arm Welcome delivery, as in `set_pin`. Always inline (see `placement`).
    if reset_welcomes {
        if let Err(e) = super::reset_welcome_delivery(state, user_id).await {
            crate::diag!("[pin] unlock: reset_welcome_delivery failed (non-fatal): {e}");
        }
    }
    // Re-sign certs behind `users.identity_version` (a sibling rotated identity).
    if let Err(e) = super::device::resign_stale_device_certs_scoped(state, user_id, scope).await {
        crate::diag!("[pin] unlock: resign_stale_device_certs failed (non-fatal): {e}");
    }
}

/// The unlock's heal (#2185). Returns once it is done, or once it is running in the background
/// with its handle registered.
pub(crate) async fn run_for_unlock(state: &Arc<AppState>, user_id: &str, mls_was_empty: bool) {
    let device_id = state.device_id.lock().await.clone();
    let bootstrap_session = state.bootstrap_session.lock().await.is_some();
    let (stored, current) = match device_id.as_deref() {
        Some(device_id) => {
            let current = current_marker(state, user_id, device_id).await;
            let stored = {
                let guard = state.local_db.lock().await;
                guard.as_ref().and_then(|db| read_marker(db.conn()))
            };
            (stored, current)
        }
        None => (None, None),
    };
    let placement = placement(stored.as_deref(), current.as_deref(), bootstrap_session, mls_was_empty);
    match placement {
        Placement::Inline(why) => {
            crate::diag!("[pin] unlock: device cert heal inline ({why:?})");
            heal(state, user_id, device_id.as_deref(), mls_was_empty, None).await;
        }
        Placement::Background => {
            let task_state = Arc::clone(state);
            let user_id = user_id.to_string();
            // A heal still running from an earlier unlock goes first: one at a time, in order.
            let previous = state.unlock_heal.lock().unwrap_or_else(|e| e.into_inner()).take();
            let handle = tokio::spawn(IN_HEAL.scope((), async move {
                if let Some(previous) = previous {
                    previous.await;
                }
                #[cfg(feature = "test-harness")]
                super::group_state::rendezvous::park(
                    super::group_state::rendezvous::Point::UnlockHealStarted,
                )
                .await;
                let scope = HealScope { user_id: user_id.clone() };
                heal(&task_state, &user_id, device_id.as_deref(), false, Some(&scope)).await;
            }));
            let shared: HealHandle = handle.map(|_| ()).boxed().shared();
            *state.unlock_heal.lock().unwrap_or_else(|e| e.into_inner()) = Some(shared);
        }
    }
}

/// Wait for the unlock's background heal, if one is running. Answers whether it waited, so a
/// caller holding a verdict made before can take it again. Never waits inside the heal itself.
pub(crate) async fn settled(state: &AppState) -> bool {
    if IN_HEAL.try_with(|_| ()).is_ok() {
        return false;
    }
    let pending = state.unlock_heal.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match pending {
        Some(handle) => {
            let waited = handle.peek().is_none();
            handle.await;
            waited
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(account_pub: &[u8], ed: &[u8], published: Option<&[u8]>) -> String {
        marker("user", "device", ed, b"pq", account_pub, published)
    }

    #[test]
    fn steady_state_goes_to_the_background() {
        let a = m(b"acct", b"ed", Some(b"acct"));
        assert_eq!(placement(Some(&a), Some(&a), false, false), Placement::Background);
    }

    #[test]
    fn no_marker_stays_inline() {
        let a = m(b"acct", b"ed", None);
        assert_eq!(placement(None, Some(&a), false, false), Placement::Inline(InlineReason::NoMarker));
        assert_eq!(placement(Some(&a), None, false, false), Placement::Inline(InlineReason::NoMarker));
        assert_eq!(placement(None, None, false, false), Placement::Inline(InlineReason::NoMarker));
    }

    #[test]
    fn a_regenerated_signer_stays_inline() {
        let before = m(b"acct", b"ed", None);
        let after = m(b"acct", b"ed-regenerated", None);
        assert_eq!(
            placement(Some(&before), Some(&after), false, false),
            Placement::Inline(InlineReason::MarkerMismatch)
        );
    }

    /// Any change to this device's account identity since the last publish forces it inline.
    #[test]
    fn a_changed_account_identity_stays_inline() {
        let before = m(b"acct", b"ed", Some(b"acct"));
        for after in [m(b"acct-2", b"ed", Some(b"acct")), m(b"acct", b"ed", Some(b"acct-2")), m(b"acct", b"ed", None)] {
            assert_eq!(
                placement(Some(&before), Some(&after), false, false),
                Placement::Inline(InlineReason::MarkerMismatch)
            );
        }
    }

    #[test]
    fn a_bootstrap_session_or_a_fresh_db_stays_inline_even_with_a_match() {
        let a = m(b"acct", b"ed", None);
        assert_eq!(
            placement(Some(&a), Some(&a), true, false),
            Placement::Inline(InlineReason::BootstrapSession)
        );
        assert_eq!(
            placement(Some(&a), Some(&a), false, true),
            Placement::Inline(InlineReason::FreshLocalDb)
        );
    }

    /// A marker can never match across accounts or devices, so one written into the wrong DB
    /// only keeps the next heal inline.
    #[test]
    fn the_marker_binds_account_and_device() {
        let base = marker("u", "d", b"ed", b"pq", b"acct", None);
        assert_ne!(base, marker("u2", "d", b"ed", b"pq", b"acct", None));
        assert_ne!(base, marker("u", "d2", b"ed", b"pq", b"acct", None));
        assert_ne!(base, marker("u", "d", b"pq", b"ed", b"acct", None));
        // Length prefixes: moving a byte across a field boundary changes the hash.
        assert_ne!(marker("ab", "c", b"", b"", b"", None), marker("a", "bc", b"", b"", b"", None));
    }

    #[test]
    fn a_heal_stands_down_once_its_unlock_is_gone() {
        assert!(still_current(Some("alice"), "alice"));
        assert!(!still_current(None, "alice"), "locked");
        assert!(!still_current(Some("bob"), "alice"), "account switched");
    }
}
