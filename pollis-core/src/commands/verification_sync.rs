//! Safety-number verification, carried across a user's own devices (#2482).
//!
//! Verifying a contact is a decision about one KEY: "the account key with this fingerprint is
//! theirs". Each device keeps the account's decisions in `verification_record` (one per
//! contact) and syncs them through the same channel as read cursors (#844): one blob per
//! account on the DS, sealed under a key derived from the account identity key, which every
//! device of the account holds and the DS never has. The DS sees that the blob changed and its
//! size bucket, never who was verified.
//!
//! Rules, each enforced here and nowhere else:
//! - **Merge**, per contact: the later `decided_at` wins; on a tie, "not verified" wins.
//! - **Apply**: a pin shows verified only when its record says verified AND the record's
//!   fingerprint is the pinned key's. So a key change un-verifies on every device even while
//!   the synced record still says verified.
//! - **Key change**: a device that re-pins a changed key for a contact the account had verified
//!   records "not verified" for the new key, so the other devices drop the shield before they
//!   see the new key themselves. A record that already verified the new key is kept.
//! - **New device**: records arrive on its first converge and are applied as each contact is
//!   first pinned: verified only if the key the DS serves is the one the user verified.

use std::collections::HashMap;
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::state::AppState;

/// HKDF info: binds the account key to this use, apart from read cursors and the recovery wrap.
const VERIFICATION_HKDF_INFO: &[u8] = b"pollis-verification-sync-v1";

/// One contact's verification decision, as stored and as synced.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerificationRecord {
    pub peer_user_id: String,
    /// Lowercase hex SHA-256 of the account key the decision is about.
    pub key_fp: String,
    pub verified: bool,
    /// UTC, ISO 8601 with milliseconds (`2026-12-08T10:00:00.000Z`); ordered as text.
    pub decided_at: String,
}

/// The fingerprint a record names a key by.
pub(crate) fn key_fp(account_id_pub: &[u8]) -> String {
    hex::encode(Sha256::digest(account_id_pub))
}

/// Does `a` beat `b`? The later decision wins; on a tie, "not verified" wins.
pub(crate) fn wins(a: &VerificationRecord, b: &VerificationRecord) -> bool {
    match a.decided_at.cmp(&b.decided_at) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => !a.verified && b.verified,
    }
}

fn well_formed(r: &VerificationRecord) -> bool {
    !r.peer_user_id.is_empty()
        && r.key_fp.len() == 64
        && r.key_fp.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && chrono::DateTime::parse_from_rfc3339(&r.decided_at).is_ok()
}

fn iso(at: chrono::DateTime<chrono::Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn record_for(conn: &Connection, peer: &str) -> Result<Option<VerificationRecord>> {
    Ok(conn
        .query_row(
            "SELECT peer_user_id, key_fp, verified, decided_at FROM verification_record \
             WHERE peer_user_id = ?1",
            rusqlite::params![peer],
            |r| {
                Ok(VerificationRecord {
                    peer_user_id: r.get(0)?,
                    key_fp: r.get(1)?,
                    verified: r.get::<_, i64>(2)? != 0,
                    decided_at: r.get(3)?,
                })
            },
        )
        .optional()?)
}

fn store(conn: &Connection, r: &VerificationRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO verification_record (peer_user_id, key_fp, verified, decided_at) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(peer_user_id) DO UPDATE SET \
           key_fp = excluded.key_fp, verified = excluded.verified, decided_at = excluded.decided_at",
        rusqlite::params![r.peer_user_id, r.key_fp, r.verified as i64, r.decided_at],
    )?;
    Ok(())
}

/// Record a decision made on THIS device about `account_id_pub`.
///
/// Stamped now, or just after the decision it replaces when that one carries a later time (a
/// device whose clock runs ahead), so a decision made here always supersedes what this device
/// last knew.
pub(crate) fn record_decision(
    conn: &Connection,
    peer: &str,
    account_id_pub: &[u8],
    verified: bool,
) -> Result<()> {
    let now = chrono::Utc::now();
    let at = match record_for(conn, peer)? {
        Some(prev) => match chrono::DateTime::parse_from_rfc3339(&prev.decided_at) {
            Ok(p) if p.with_timezone(&chrono::Utc) >= now => {
                p.with_timezone(&chrono::Utc) + chrono::Duration::milliseconds(1)
            }
            _ => now,
        },
        None => now,
    };
    store(
        conn,
        &VerificationRecord {
            peer_user_id: peer.to_string(),
            key_fp: key_fp(account_id_pub),
            verified,
            decided_at: iso(at),
        },
    )
}

/// Derive `contact_verification.verified` for `peer` from its record.
///
/// No record or no pin leaves the pin alone. Returns whether the flag changed. Never touches
/// `account_id_pub`, so the key-change trigger cannot fire from here.
pub(crate) fn apply_record(conn: &Connection, peer: &str) -> Result<bool> {
    let row: Option<(Vec<u8>, i64, String, i64)> = conn
        .query_row(
            "SELECT cv.account_id_pub, cv.verified, vr.key_fp, vr.verified \
             FROM contact_verification cv \
             JOIN verification_record vr ON vr.peer_user_id = cv.peer_user_id \
             WHERE cv.peer_user_id = ?1",
            rusqlite::params![peer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((pinned, current, fp, rec_verified)) = row else {
        return Ok(false);
    };
    let want = rec_verified != 0 && fp == key_fp(&pinned);
    if want == (current != 0) {
        return Ok(false);
    }
    conn.execute(
        "UPDATE contact_verification SET verified = ?2, updated_at = datetime('now') \
         WHERE peer_user_id = ?1",
        rusqlite::params![peer, want as i64],
    )?;
    Ok(true)
}

/// A pinned key for `peer` changed from one this device had (`was_verified`) to `new_key`.
///
/// Records "not verified" for the new key when the account had verified the contact, unless the
/// record already verified exactly this key (done first on another device); then applies.
pub(crate) fn on_key_repinned(
    conn: &Connection,
    peer: &str,
    new_key: &[u8],
    was_verified: bool,
) -> Result<()> {
    let unverify = match record_for(conn, peer)? {
        Some(r) if r.verified => r.key_fp != key_fp(new_key),
        Some(_) => false,
        None => was_verified,
    };
    if unverify {
        record_decision(conn, peer, new_key, false)?;
    }
    apply_record(conn, peer)?;
    Ok(())
}

/// Every record this device holds; the payload the sync seals.
pub(crate) fn all_records(conn: &Connection) -> Result<Vec<VerificationRecord>> {
    let mut stmt = conn.prepare(
        "SELECT peer_user_id, key_fp, verified, decided_at FROM verification_record \
         ORDER BY peer_user_id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(VerificationRecord {
                peer_user_id: r.get(0)?,
                key_fp: r.get(1)?,
                verified: r.get::<_, i64>(2)? != 0,
                decided_at: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?;
    Ok(rows)
}

/// Pins verified before records existed get one, dated by the pin's last update, so the first
/// sync carries them to the account's other devices.
pub(crate) fn backfill(conn: &Connection) -> Result<()> {
    let rows: Vec<(String, Vec<u8>, String)> = {
        let mut stmt = conn.prepare(
            "SELECT cv.peer_user_id, cv.account_id_pub, cv.updated_at \
             FROM contact_verification cv \
             LEFT JOIN verification_record vr ON vr.peer_user_id = cv.peer_user_id \
             WHERE cv.verified = 1 AND vr.peer_user_id IS NULL",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, rusqlite::Error>>()?;
        rows
    };
    for (peer, key, updated_at) in rows {
        let at = chrono::NaiveDateTime::parse_from_str(&updated_at, "%Y-%m-%d %H:%M:%S")
            .map(|n| n.and_utc())
            .unwrap_or_else(|_| chrono::Utc::now());
        store(
            conn,
            &VerificationRecord {
                peer_user_id: peer,
                key_fp: key_fp(&key),
                verified: true,
                decided_at: iso(at),
            },
        )?;
    }
    Ok(())
}

/// Merge another device's records in, then apply them to the pins.
///
/// Returns the contacts whose verified flag changed on this device.
pub(crate) fn merge_records(
    conn: &Connection,
    incoming: &[VerificationRecord],
) -> Result<Vec<String>> {
    let mut changed = Vec::new();
    for r in incoming.iter().filter(|r| well_formed(r)) {
        let take = match record_for(conn, &r.peer_user_id)? {
            Some(local) => wins(r, &local),
            None => true,
        };
        if take {
            store(conn, r)?;
        }
        if apply_record(conn, &r.peer_user_id)? {
            changed.push(r.peer_user_id.clone());
        }
    }
    Ok(changed)
}

/// Does `local` hold a decision `remote` lacks? Only then is a push worth a DS write. `local`
/// has already merged `remote`, so any difference is one `remote` must take.
pub(crate) fn is_ahead_of(local: &[VerificationRecord], remote: &[VerificationRecord]) -> bool {
    let theirs: HashMap<&str, &VerificationRecord> =
        remote.iter().map(|r| (r.peer_user_id.as_str(), r)).collect();
    local
        .iter()
        .any(|r| theirs.get(r.peer_user_id.as_str()) != Some(&r))
}

pub(crate) fn seal_records(
    account_seed: &[u8],
    user_id: &str,
    records: &[VerificationRecord],
) -> Result<(Vec<u8>, Vec<u8>)> {
    let json = serde_json::to_vec(records)
        .map_err(|e| Error::Other(anyhow::anyhow!("serialize verifications: {e}")))?;
    crate::commands::messages::seal_account_blob(account_seed, user_id, VERIFICATION_HKDF_INFO, &json)
}

pub(crate) fn open_records(
    account_seed: &[u8],
    user_id: &str,
    nonce: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<VerificationRecord>> {
    let json = crate::commands::messages::open_account_blob(
        account_seed,
        user_id,
        VERIFICATION_HKDF_INFO,
        nonce,
        ciphertext,
    )?;
    serde_json::from_slice(&json)
        .map_err(|e| Error::Other(anyhow::anyhow!("parse verifications: {e}")))
}

/// The account's records as the DS holds them; empty when there are none yet, or when the blob
/// will not open (then the next push replaces it rather than wedging sync for good).
async fn fetch_records(state: &Arc<AppState>, user_id: &str) -> Result<Vec<VerificationRecord>> {
    let resp = crate::commands::ds_reads::verifications(state, user_id).await?;
    let Some(stored) = resp.verifications else {
        return Ok(Vec::new());
    };
    let nonce = crate::commands::ds_reads::decode_b64("verification nonce", &stored.nonce)?;
    let blob = crate::commands::ds_reads::decode_b64("verification blob", &stored.blob)?;
    let seed = crate::commands::messages::account_seed(state, user_id).await?;
    match open_records(&seed, user_id, &nonce, &blob) {
        Ok(r) => Ok(r),
        Err(e) => {
            crate::diag!("[verification-sync] the account's blob would not open; replacing it: {e}");
            Ok(Vec::new())
        }
    }
}

async fn push_records(
    state: &Arc<AppState>,
    user_id: &str,
    records: &[VerificationRecord],
) -> Result<()> {
    let seed = crate::commands::messages::account_seed(state, user_id).await?;
    let (nonce, blob) = seal_records(&seed, user_id, records)?;
    let body = pollis_api::profile::SaveVerificationsBody {
        user_id: user_id.to_string(),
        nonce: crate::util::b64(&nonce),
        blob: crate::util::b64(&blob),
    };
    crate::commands::mls::ds_post_ok(state, &body).await
}

/// One converge at a time: a toggle, a nudge and a resume may overlap.
static CONVERGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Pull the account's records, merge them in, and push only if this device then holds a
/// decision the account lacks. Pull before push: the blob is last-writer-wins, so pushing this
/// device's set alone would drop decisions made since on the other devices.
///
/// Returns the contacts whose verified flag changed here.
pub(crate) async fn converge_verifications(
    state: &Arc<AppState>,
    user_id: &str,
) -> Result<Vec<String>> {
    let _one = CONVERGE.lock().await;
    let remote = fetch_records(state, user_id).await?;
    let (changed, local) = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
        backfill(db.conn())?;
        let changed = merge_records(db.conn(), &remote)?;
        (changed, all_records(db.conn())?)
    };
    if !local.is_empty() && is_ahead_of(&local, &remote) {
        push_records(state, user_id, &local).await?;
    }
    Ok(changed)
}

/// Converge in the background after a decision made here. Fire-and-forget: a failure only
/// reaches the other devices late, and the next unlock, resume or nudge retries.
pub(crate) fn schedule_converge(state: &Arc<AppState>, user_id: &str) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let task_state = Arc::clone(state);
    let user_id = user_id.to_string();
    state.spawn_background(async move {
        if let Err(e) = converge_verifications(&task_state, &user_id).await {
            crate::diag!("[verification-sync] push failed (will retry on the next sync): {e}");
        }
    });
}

/// Re-sync on unlock, resume, a realtime reconnect, or the DS's `verifications_changed` nudge.
/// Returns the contacts whose verified flag changed, so the caller can redraw their shields.
pub async fn refresh_verifications(user_id: String, state: &Arc<AppState>) -> Result<Vec<String>> {
    converge_verifications(state, &user_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &[u8; 32] = b"0123456789abcdef0123456789abcdef";
    const ME: &str = "u-me";
    const BOB: &str = "bob";
    const K1: &[u8] = b"bob-key-one";
    const K2: &[u8] = b"bob-key-two";

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        conn
    }

    fn pin(conn: &Connection, key: &[u8], verified: bool) {
        conn.execute(
            "INSERT INTO contact_verification (peer_user_id, account_id_pub, identity_version, verified) \
             VALUES (?1, ?2, 1, ?3) \
             ON CONFLICT(peer_user_id) DO UPDATE SET account_id_pub = excluded.account_id_pub, \
               verified = excluded.verified",
            rusqlite::params![BOB, key, verified as i64],
        )
        .unwrap();
    }

    fn verified(conn: &Connection) -> bool {
        conn.query_row(
            "SELECT verified FROM contact_verification WHERE peer_user_id = ?1",
            rusqlite::params![BOB],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            != 0
    }

    fn rec(key: &[u8], v: bool, at: &str) -> VerificationRecord {
        VerificationRecord {
            peer_user_id: BOB.into(),
            key_fp: key_fp(key),
            verified: v,
            decided_at: at.into(),
        }
    }

    #[test]
    fn the_later_decision_wins_and_unverify_wins_a_tie() {
        let a = rec(K1, true, "2026-12-08T10:00:00.000Z");
        let b = rec(K1, false, "2026-12-08T10:00:00.001Z");
        assert!(wins(&b, &a));
        assert!(!wins(&a, &b));
        let tie_v = rec(K1, true, "2026-12-08T10:00:00.000Z");
        let tie_u = rec(K1, false, "2026-12-08T10:00:00.000Z");
        assert!(wins(&tie_u, &tie_v), "not verified must win a tie");
        assert!(!wins(&tie_v, &tie_u));
    }

    #[test]
    fn a_synced_verification_applies_only_to_the_key_it_names() {
        let conn = db();
        pin(&conn, K1, false);
        let changed = merge_records(&conn, &[rec(K1, true, "2026-12-08T10:00:00.000Z")]).unwrap();
        assert_eq!(changed, vec![BOB.to_string()]);
        assert!(verified(&conn));

        // Another device verified a key this one has not pinned: never verified here.
        let other = db();
        pin(&other, K2, true);
        merge_records(&other, &[rec(K1, true, "2026-12-08T10:00:00.000Z")]).unwrap();
        assert!(!verified(&other), "a verification of another key must not verify this pin");
    }

    #[test]
    fn a_newer_unverify_wins_over_a_local_verify() {
        let conn = db();
        pin(&conn, K1, true);
        record_decision(&conn, BOB, K1, true).unwrap();
        let later = iso(chrono::Utc::now() + chrono::Duration::seconds(5));
        merge_records(&conn, &[rec(K1, false, &later)]).unwrap();
        assert!(!verified(&conn));
        // And an older verify does not bring it back.
        merge_records(&conn, &[rec(K1, true, "2000-01-01T00:00:00.000Z")]).unwrap();
        assert!(!verified(&conn));
    }

    #[test]
    fn a_local_decision_beats_a_record_stamped_in_the_future() {
        let conn = db();
        pin(&conn, K1, false);
        merge_records(&conn, &[rec(K1, false, "2999-01-01T00:00:00.000Z")]).unwrap();
        record_decision(&conn, BOB, K1, true).unwrap();
        apply_record(&conn, BOB).unwrap();
        assert!(verified(&conn));
        let r = record_for(&conn, BOB).unwrap().unwrap();
        assert!(r.decided_at.as_str() > "2999-01-01T00:00:00.000Z");
    }

    #[test]
    fn a_key_change_records_unverify_for_the_new_key() {
        let conn = db();
        pin(&conn, K1, true);
        record_decision(&conn, BOB, K1, true).unwrap();
        pin(&conn, K2, false);
        on_key_repinned(&conn, BOB, K2, true).unwrap();
        let r = record_for(&conn, BOB).unwrap().unwrap();
        assert!(!r.verified);
        assert_eq!(r.key_fp, key_fp(K2));
        assert!(!verified(&conn));
    }

    #[test]
    fn a_key_change_keeps_a_verification_of_the_new_key() {
        let conn = db();
        pin(&conn, K1, true);
        // Another device saw K2 first and the user verified it there.
        merge_records(&conn, &[rec(K2, true, &iso(chrono::Utc::now()))]).unwrap();
        assert!(!verified(&conn), "K1 pinned here: the K2 verification does not apply yet");
        pin(&conn, K2, false);
        on_key_repinned(&conn, BOB, K2, false).unwrap();
        assert!(verified(&conn), "re-pinned to the verified key: verified again");
        assert!(record_for(&conn, BOB).unwrap().unwrap().verified);
    }

    #[test]
    fn a_pre_existing_verified_pin_is_backfilled() {
        let conn = db();
        pin(&conn, K1, true);
        backfill(&conn).unwrap();
        let all = all_records(&conn).unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].verified);
        assert_eq!(all[0].key_fp, key_fp(K1));
        assert!(well_formed(&all[0]));
    }

    #[test]
    fn malformed_records_are_ignored() {
        let conn = db();
        pin(&conn, K1, false);
        let mut bad = rec(K1, true, "2026-12-08T10:00:00.000Z");
        bad.key_fp = "nothex".into();
        let mut bad_time = rec(K1, true, "yesterday");
        bad_time.key_fp = key_fp(K1);
        merge_records(&conn, &[bad, bad_time]).unwrap();
        assert!(!verified(&conn));
        assert!(all_records(&conn).unwrap().is_empty());
    }

    #[test]
    fn ahead_only_when_local_holds_something_remote_lacks() {
        let a = rec(K1, true, "2026-12-08T10:00:00.000Z");
        assert!(!is_ahead_of(std::slice::from_ref(&a), std::slice::from_ref(&a)));
        assert!(is_ahead_of(std::slice::from_ref(&a), &[]));
        let b = rec(K1, false, "2026-12-08T10:00:01.000Z");
        assert!(is_ahead_of(&[b], &[a]));
    }

    #[test]
    fn records_seal_and_open_and_the_key_is_its_own() {
        let records = vec![rec(K1, true, "2026-12-08T10:00:00.000Z")];
        let (nonce, ct) = seal_records(SEED, ME, &records).unwrap();
        assert_eq!(open_records(SEED, ME, &nonce, &ct).unwrap(), records);
        assert!(open_records(SEED, "someone-else", &nonce, &ct).is_err());
        // The read-cursor key does not open it, and the blob does not name the contact.
        assert!(crate::commands::messages::open_account_blob(
            SEED,
            ME,
            b"pollis-read-cursor-sync-v1",
            &nonce,
            &ct
        )
        .is_err());
        assert!(!ct.windows(BOB.len()).any(|w| w == BOB.as_bytes()));
    }
}
