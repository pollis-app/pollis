//! Sending what the app left unsent, with no app running (#2590, Android's `SendJobService`).
//!
//! A message is stored before any network work (#1335), so closing the app never loses it, but
//! until now only the app's next unlock sent it. This opens the signed-in session the way the
//! notification fetch does ([`super::fetch`]) and makes one attempt at each unsent message.
//!
//! It holds no account key. Each row carries the deletion hash computed when the user sent it.
//! With notification content set to "Nothing" there is no escrowed database key, so nothing is
//! sent here and the app's next unlock does it.

use std::sync::Arc;
use std::time::Duration;

use super::escrow;
use super::fetch::{headless_state, DEVICE_ID_SLOT};
use super::lock::{suspend, LockPolicy, SharedStateLock};
use crate::config::Config;
use crate::db::local::LocalDb;
use crate::keystore::Keystore;
use crate::state::AppState;

/// What one background pass left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flushed {
    /// Nothing more to do here: all sent, or nothing this process may send.
    Done,
    /// Something is still unsent; try again when the host allows.
    Remaining,
}

pub struct Params {
    pub keystore: Arc<dyn Keystore>,
    pub config: Config,
    pub budget: Duration,
    /// The test harness's per-device directory; production uses `dirs_path()`.
    #[cfg(any(test, feature = "test-harness"))]
    pub local_dir: Option<std::path::PathBuf>,
}

/// The app is running and unlocked in this process: its own drain. `None` when it is locked.
pub async fn run_in_app(app: &Arc<AppState>, budget: Duration) -> Option<Flushed> {
    app.unlock.lock().await.as_ref()?;
    let flush = crate::commands::messages::flush_outbox(app);
    if tokio::time::timeout(budget, flush).await.is_err() {
        return Some(Flushed::Remaining);
    }
    Some(match crate::commands::messages::has_unsent(app).await? {
        true => Flushed::Remaining,
        false => Flushed::Done,
    })
}

/// Send from a process with no unlocked app. Every MLS step takes its own share of the
/// cross-process lock, like the share extension's, so an app started meanwhile is not held up.
pub async fn run(p: Params) -> Flushed {
    let Some(user_id) = crate::accounts::read_accounts_index()
        .ok()
        .and_then(|i| i.last_active_user)
        .filter(|u| !u.is_empty())
    else {
        return Flushed::Done;
    };
    let device_id = match p.keystore.load_for_user(DEVICE_ID_SLOT, &user_id).await {
        Ok(Some(bytes)) => String::from_utf8(bytes).ok(),
        _ => None,
    };
    let db_key = escrow::load_escrow(p.keystore.as_ref(), &user_id).await.ok().flatten();
    let (Some(device_id), Some(db_key)) = (device_id, db_key) else {
        return Flushed::Done;
    };

    let state = headless_state(
        p.config,
        p.keystore,
        device_id,
        SharedStateLock::new(LockPolicy::PerSection),
        #[cfg(any(test, feature = "test-harness"))]
        p.local_dir,
    )
    .await;
    match LocalDb::open_existing_for_user_in(&state.local_data_dir(), &user_id, &db_key, &state.state_lock) {
        Ok(db) => *state.local_db.lock().await = Some(db),
        Err(e) => {
            crate::diag!("[outbox] background send: the database would not open: {e}");
            return Flushed::Done;
        }
    }

    let pass = tokio::time::timeout(p.budget, crate::commands::messages::drain_while_locked(&state)).await;
    let flushed = match pass {
        Ok(Ok((delivered, left))) => {
            crate::diag!("[outbox] background send: {delivered} delivered, {left} still unsent");
            if left == 0 { Flushed::Done } else { Flushed::Remaining }
        }
        Ok(Err(e)) => {
            crate::diag!("[outbox] background send failed: {e}");
            Flushed::Remaining
        }
        Err(_) => {
            crate::diag!("[outbox] background send ran out of time");
            Flushed::Remaining
        }
    };
    // The recipients' wake-ups go out after the send returns; let them finish.
    let _ = tokio::task::spawn_blocking(|| suspend::wait_for_sends(Duration::from_secs(10))).await;
    let db = state.local_db.lock().await.take();
    drop(db);
    flushed
}
