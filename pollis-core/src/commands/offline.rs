//! Offline reading (#2469): when the Delivery Service cannot be reached, the conversation list
//! and message pages come from what this device already holds, and the UI says it is offline.
//!
//! - **The conversation list** is the DS's directory listing (`/v1/directory/bootstrap`), which
//!   the local store does not otherwise keep (groups, channels and DMs are remote-only, there is
//!   no local table of them). Every successful listing is saved whole, as one JSON value in the
//!   encrypted local DB's `kv` table ([`SNAPSHOT_KEY`]), and replaced by the next one. It is a
//!   read-only copy of the last answer, never queried or edited on its own, so it cannot drift
//!   from the server into a second source of truth: the next listing that reaches the DS
//!   replaces it. It holds only the groups (with their channels and categories) and the
//!   accepted DMs, the two lists the conversation list draws.
//! - **Message pages** were already local reads; the ingest before them is what needs the DS.
//!   An ingest that cannot reach it leaves the stored history to be read as it is.
//!
//! Only a failure to reach the DS (the link, a timeout, a 5xx: [`is_transient`]) falls back.
//! A refusal (revoked device, outdated build, not a member) is passed through as before.
//!
//! [`ds_status`] says whether the last of these reads reached the DS. The UI re-reads it after
//! each list or ingest settles, and catches up on the next event that can bring the DS back
//! (network return, focus, a realtime reconnect, a tap on Retry), never on a timer.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use pollis_api::directory as dir;
use serde::{Deserialize, Serialize};

use crate::commands::mls::ds_client::is_transient;
use crate::error::{Error, Result};
use crate::state::AppState;

/// The `kv` key of the saved directory listing.
pub(crate) const SNAPSHOT_KEY: &str = "offline_directory_v1";

/// Whether the Delivery Service answered the last conversation-list or message read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DsStatus {
    /// The last read could not reach the DS and was served from this device's store.
    pub offline: bool,
}

/// The conversation list's two lists, from the DS or from the saved copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DirectoryLists {
    /// The account the listing belongs to; a copy for another account is never served.
    pub user_id: String,
    pub groups: Vec<dir::GroupWithChannelsWire>,
    pub dms: Vec<dir::DmChannelWire>,
}

/// The current [`DsStatus`]. Local and instant: it never contacts the DS.
pub async fn ds_status(state: &Arc<AppState>) -> Result<DsStatus> {
    Ok(DsStatus {
        offline: state.ds_unreachable.load(Ordering::SeqCst),
    })
}

/// Whether `e` means the DS could not be reached (so a stored copy may stand in).
pub(crate) fn is_unreachable(e: &Error) -> bool {
    is_transient(e)
}

/// Record what one DS read found: an answer clears the offline state, an unreachable DS sets
/// it, and any other failure (a refusal) leaves it as it was.
pub(crate) fn note<T>(state: &AppState, outcome: &Result<T>) {
    match outcome {
        Ok(_) => state.ds_unreachable.store(false, Ordering::SeqCst),
        Err(e) if is_unreachable(e) => state.ds_unreachable.store(true, Ordering::SeqCst),
        Err(_) => {}
    }
}

/// The groups and DMs for `user_id`: from the DS, saving the answer; or, when the DS cannot be
/// reached, the last saved answer. With nothing saved, the DS's error.
pub(crate) async fn directory_lists(state: &Arc<AppState>, user_id: &str) -> Result<DirectoryLists> {
    let fetched = crate::commands::ds_reads::bootstrap(state, user_id).await;
    note(state, &fetched);
    match fetched {
        Ok(boot) => {
            let lists = DirectoryLists {
                user_id: user_id.to_string(),
                groups: boot.groups,
                dms: boot.dms,
            };
            save(state, &lists).await;
            Ok(lists)
        }
        Err(e) if is_unreachable(&e) => match load(state, user_id).await {
            Some(saved) => {
                crate::diag!("[offline] DS unreachable; listing conversations from the saved copy");
                Ok(saved)
            }
            None => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// Replace the saved listing. Best-effort: a failure only means an older (or no) copy offline.
async fn save(state: &Arc<AppState>, lists: &DirectoryLists) {
    let json = match serde_json::to_string(lists) {
        Ok(json) => json,
        Err(e) => {
            crate::diag!("[offline] could not encode the directory listing: {e}");
            return;
        }
    };
    let guard = state.local_db.lock().await;
    let Some(db) = guard.as_ref() else {
        return;
    };
    if let Err(e) = crate::db::local::kv_set(db.conn(), SNAPSHOT_KEY, &json) {
        crate::diag!("[offline] could not save the directory listing: {e}");
    }
}

/// The saved listing for `user_id`, if this device holds one.
async fn load(state: &Arc<AppState>, user_id: &str) -> Option<DirectoryLists> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref()?;
    let json = crate::db::local::kv_get(db.conn(), SNAPSHOT_KEY).ok()??;
    load_from(&json, user_id)
}

/// Decode a saved listing, refusing one that belongs to another account or does not parse.
fn load_from(json: &str, user_id: &str) -> Option<DirectoryLists> {
    let lists: DirectoryLists = serde_json::from_str(json).ok()?;
    (lists.user_id == user_id).then_some(lists)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists(user_id: &str) -> DirectoryLists {
        DirectoryLists {
            user_id: user_id.to_string(),
            groups: Vec::new(),
            dms: Vec::new(),
        }
    }

    #[test]
    fn a_saved_listing_is_served_only_to_its_own_account() {
        let json = serde_json::to_string(&lists("alice")).unwrap();
        assert!(load_from(&json, "alice").is_some());
        assert!(load_from(&json, "bob").is_none());
        assert!(load_from("not json", "alice").is_none());
    }

    #[test]
    fn only_an_unreachable_ds_sets_offline_and_an_answer_clears_it() {
        let state = AppState::new_with_parts(
            crate::config::Config::for_test().unwrap(),
            Arc::new(crate::keystore::InMemoryKeystore::new()),
        );
        let down: Result<()> = Err(Error::Other(anyhow::anyhow!("error sending request for url (http://ds)")));
        let refused: Result<()> = Err(Error::DeviceRevoked);
        note(&state, &down);
        assert!(state.ds_unreachable.load(Ordering::SeqCst));
        note(&state, &refused);
        assert!(state.ds_unreachable.load(Ordering::SeqCst), "a refusal says nothing about reachability");
        note(&state, &Ok(()));
        assert!(!state.ds_unreachable.load(Ordering::SeqCst));
    }
}
