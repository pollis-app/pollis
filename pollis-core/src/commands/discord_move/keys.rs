//! The group's ingest key ring (#1180), modelled on the attachment key ring (`file_keys`).
//!
//! Each entry is a hybrid key pair, X25519 and ML-KEM-768 (the secret is the X25519 secret
//! and the ML-KEM seed, as history transfer keeps it), an Ed25519 key that signs later entries
//! for the relay, and the `(generation, epoch)` it was added at. The Discord relay seals every
//! record to the newest entry's public half; members hold the entries and open records sealed
//! to any of them.
//!
//! - Only admins control the key: only an admin device mints, rotates or re-wraps, and the
//!   relay takes a key only from an admin device (an admin key ticket) and only when it is the
//!   DS's newest registered entry, signed by an entry the relay pinned before
//!   ([`rotation_message`]).
//! - On the DS each entry is wrapped on its own (AES-256-GCM) under a KEK derived from the
//!   epoch's file KEK, append-only, so an entry nobody can open spoils only itself, and every
//!   device's kept-epoch history (`file_kek_history`) opens entries wrapped at epochs it was a
//!   member at.
//! - A removal (committed here or processed here, on an admin device) owes a rotation past its
//!   epoch, with the same durable "owed" mark the file ring uses; an entry that is not what was
//!   registered for it owes a repair, which any later registration satisfies.

use std::collections::BTreeMap;
use std::sync::Arc;

use hkdf::Hkdf;
use rand::RngCore as _;
use rusqlite::{Connection, OptionalExtension};
use sha2::Sha256;
use zeroize::Zeroizing;

use pollis_api::ingest::{IngestKeystateOp, INGEST_PUBLIC_KEY_LEN, INGEST_RING_ENTRY_LEN};

use crate::commands::file_keys::{self, Kek};
use crate::commands::history_transfer::crypto::{receiver_publics, KEM_SECRET_LEN};
use crate::error::{Error, Result, UserError};
use crate::state::AppState;
use crate::util::b64;

/// An entry's secret: the KEM secret, then the Ed25519 seed that signs later entries.
const ENTRY_SECRET_LEN: usize = KEM_SECRET_LEN + 32;
const _: () = assert!(ENTRY_SECRET_LEN + 16 == INGEST_RING_ENTRY_LEN);

/// What older entries' Ed25519 keys sign when the ring rotates: the relay accepts the new key
/// only signed by an entry it pinned before, so the DS (which holds no entry) cannot choose the
/// key the relay seals to; a removed member cannot register one.
pub fn rotation_message(group_id: &str, key_id: i64, public_key_b64: &str, signing_public_b64: &str) -> Vec<u8> {
    let mut m = b"pollis-ingest-rotate-v1".to_vec();
    for part in [group_id, &key_id.to_string(), public_key_b64, signing_public_b64] {
        m.push(0);
        m.extend_from_slice(part.as_bytes());
    }
    m
}

/// HKDF `info` that turns an epoch's file KEK into its ingest KEK.
const INGEST_KEK_INFO: &[u8] = b"pollis-ingest-kek-v1";

fn ingest_kek(file_kek: &[u8]) -> Zeroizing<Vec<u8>> {
    let hk = Hkdf::<Sha256>::new(None, file_kek);
    let mut out = Zeroizing::new(vec![0u8; 32]);
    hk.expand(INGEST_KEK_INFO, &mut out).expect("32 bytes is a valid HKDF length");
    out
}

/// A decoded ring: the entries this device can open, by key id. Ids may have gaps (an entry
/// nobody can open is skipped, and the next rotation takes an id above the DS's newest).
#[derive(Clone)]
pub(crate) struct Ring(BTreeMap<i64, Zeroizing<Vec<u8>>>);

impl Ring {
    /// The cache's encoding: `(key id u64 BE ‖ entry)` per entry.
    fn from_bytes(bytes: &[u8]) -> Result<Ring> {
        const ROW: usize = 8 + INGEST_RING_ENTRY_LEN;
        if bytes.is_empty() || bytes.len() % ROW != 0 {
            return Err(Error::Crypto(format!("ingest key ring has invalid length {}", bytes.len())));
        }
        let mut out = BTreeMap::new();
        for row in bytes.chunks(ROW) {
            let id = i64::from_be_bytes(row[..8].try_into().expect("8 bytes"));
            out.insert(id, Zeroizing::new(row[8..].to_vec()));
        }
        Ok(Ring(out))
    }

    fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(self.0.len() * (8 + INGEST_RING_ENTRY_LEN)));
        for (id, e) in &self.0 {
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(e);
        }
        out
    }

    /// The newest entry this device holds.
    pub(crate) fn version(&self) -> i64 {
        self.0.keys().next_back().copied().unwrap_or(0)
    }

    pub(crate) fn ids(&self) -> Vec<i64> {
        self.0.keys().copied().collect()
    }

    /// The secret of key `id` (X25519 secret ‖ ML-KEM seed).
    pub(crate) fn secret(&self, id: i64) -> Option<Zeroizing<Vec<u8>>> {
        self.0.get(&id).map(|e| Zeroizing::new(e[..KEM_SECRET_LEN].to_vec()))
    }

    /// The Ed25519 key of entry `id`, which signs later entries for the relay.
    pub(crate) fn signing_key(&self, id: i64) -> Option<ed25519_dalek::SigningKey> {
        let e = self.0.get(&id)?;
        let seed: [u8; 32] = e[KEM_SECRET_LEN..KEM_SECRET_LEN + 32].try_into().ok()?;
        Some(ed25519_dalek::SigningKey::from_bytes(&seed))
    }

    /// What the relay pins for key `id`: `{key_id, public_key, signing_public}`, base64.
    pub(crate) fn relay_key(&self, id: i64) -> Option<serde_json::Value> {
        let public = self.public(id)?;
        let signing = self.signing_key(id)?.verifying_key().to_bytes();
        Some(serde_json::json!({ "key_id": id, "public_key": b64(&public), "signing_public": b64(&signing) }))
    }

    /// The public key of key `id`: X25519 ‖ ML-KEM-768 encapsulation key.
    pub(crate) fn public(&self, id: i64) -> Option<Vec<u8>> {
        let secret = self.secret(id)?;
        let (x, kem) = receiver_publics(&secret).ok()?;
        let mut out = Vec::with_capacity(INGEST_PUBLIC_KEY_LEN);
        out.extend_from_slice(&x);
        out.extend_from_slice(&kem);
        Some(out)
    }

    /// The `(generation, epoch)` written inside entry `id`: the writer's word only.
    fn added_at(&self, id: i64) -> Option<(i64, i64)> {
        let e = self.0.get(&id)?;
        let g = i64::from_be_bytes(e[ENTRY_SECRET_LEN..ENTRY_SECRET_LEN + 8].try_into().ok()?);
        let ep = i64::from_be_bytes(e[ENTRY_SECRET_LEN + 8..ENTRY_SECRET_LEN + 16].try_into().ok()?);
        Some((g, ep))
    }

    fn entry(&self, id: i64) -> Option<&[u8]> {
        self.0.get(&id).map(|e| e.as_slice())
    }

    fn with(&self, id: i64, entry: Zeroizing<Vec<u8>>) -> Ring {
        let mut r = self.clone();
        r.0.insert(id, entry);
        r
    }

    fn merged(&self, other: &Ring) -> Ring {
        let mut r = self.clone();
        for (id, e) in &other.0 {
            r.0.entry(*id).or_insert_with(|| e.clone());
        }
        r
    }

    pub(crate) fn fresh(generation: i64, epoch: i64) -> Ring {
        Ring(BTreeMap::from([(1, new_entry(generation, epoch))]))
    }

    /// Entry `id`'s public halves equal what was registered for it.
    fn matches(&self, id: i64, public_key_b64: &str, signing_public_b64: &str) -> bool {
        self.relay_key(id)
            .is_some_and(|k| k["public_key"] == public_key_b64 && k["signing_public"] == signing_public_b64)
    }
}

fn new_entry(generation: i64, epoch: i64) -> Zeroizing<Vec<u8>> {
    let mut e = Zeroizing::new(vec![0u8; INGEST_RING_ENTRY_LEN]);
    rand::rngs::OsRng.fill_bytes(&mut e[..ENTRY_SECRET_LEN]);
    e[ENTRY_SECRET_LEN..ENTRY_SECRET_LEN + 8].copy_from_slice(&generation.to_be_bytes());
    e[ENTRY_SECRET_LEN + 8..].copy_from_slice(&epoch.to_be_bytes());
    e
}

struct Cached {
    ring: Ring,
    /// The oldest wrap, among the entries held, this device knows of.
    wrapped_at: (i64, i64),
    /// A removal this device processed: rotate past `(generation, epoch)`.
    removal_owed: Option<(i64, i64)>,
    /// A confirmed mismatch: satisfied by any entry registered after this key id.
    repair_after: Option<i64>,
    /// The DS's newest entry when last read, and the head it recorded for it.
    registered: Option<(i64, (i64, i64))>,
}

impl Cached {
    /// The DS's newest entry, as far as this device knows.
    fn ds_newest(&self) -> i64 {
        self.registered.map(|r| r.0).unwrap_or(0).max(self.ring.version())
    }

    /// Whether the rotation a removal at `owed` needs has happened: the DS's newest entry is
    /// one this device holds, added no earlier than `owed` by both the entry's own word and the
    /// DS's head at its registration.
    fn removal_satisfied(&self, owed: (i64, i64)) -> bool {
        let newest = self.ds_newest();
        self.ring.added_at(newest).is_some_and(|own| trusted_added_at(own, newest, self.registered) >= owed)
    }
}

fn trusted_added_at(ring_says: (i64, i64), id: i64, registered: Option<(i64, (i64, i64))>) -> (i64, i64) {
    match registered {
        Some((rid, head)) if rid == id => ring_says.min(head),
        _ => ring_says,
    }
}

/// Whether a repair owed after `after` is satisfied: an entry was registered since.
fn repair_satisfied(after: i64, ds_newest: i64) -> bool {
    ds_newest > after
}

type CacheRow = (Vec<u8>, i64, i64);

fn read_cache(conn: &Connection, group_id: &str) -> Result<Option<Cached>> {
    let row: Option<CacheRow> = conn
        .query_row(
            "SELECT keyring, wrapped_generation, wrapped_epoch FROM ingest_key_cache WHERE group_id = ?1",
            rusqlite::params![group_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((bytes, wg, we)) = row else {
        return Ok(None);
    };
    let removal_owed: Option<(i64, i64)> = conn
        .query_row(
            "SELECT generation, epoch FROM ingest_rotation_owed WHERE group_id = ?1",
            rusqlite::params![group_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let repair_after: Option<i64> = conn
        .query_row("SELECT after_key FROM ingest_repair_owed WHERE group_id = ?1", rusqlite::params![group_id], |r| r.get(0))
        .optional()?;
    let registered: Option<(i64, i64, i64)> = conn
        .query_row(
            "SELECT key_id, generation, epoch FROM ingest_registered WHERE group_id = ?1",
            rusqlite::params![group_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(Some(Cached {
        ring: Ring::from_bytes(&bytes)?,
        wrapped_at: (wg, we),
        removal_owed,
        repair_after,
        registered: registered.map(|(k, g, e)| (k, (g, e))),
    }))
}

/// Never drops a cached entry: what this device held stays readable for history.
fn write_cache(conn: &Connection, group_id: &str, ring: &Ring, wrapped_at: (i64, i64)) -> Result<()> {
    let merged = match read_cache(conn, group_id)? {
        Some(c) => ring.merged(&c.ring),
        None => ring.clone(),
    };
    conn.execute(
        "INSERT INTO ingest_key_cache (group_id, keyring, wrapped_generation, wrapped_epoch, updated_at) \
         VALUES (?1, ?2, ?3, ?4, datetime('now')) \
         ON CONFLICT(group_id) DO UPDATE SET keyring = excluded.keyring, \
             wrapped_generation = excluded.wrapped_generation, wrapped_epoch = excluded.wrapped_epoch, \
             updated_at = excluded.updated_at",
        rusqlite::params![group_id, merged.to_bytes().as_slice(), wrapped_at.0, wrapped_at.1],
    )?;
    Ok(())
}

/// The owed rotation is its own row, so it is recorded even before this device holds the ring
/// (`file_keys` keeps the same mark), and survives a crash.
fn set_rotation_owed(conn: &Connection, group_id: &str, owed: Option<(i64, i64)>) -> Result<()> {
    match owed {
        Some((g, e)) => conn.execute(
            "INSERT INTO ingest_rotation_owed (group_id, generation, epoch) VALUES (?1, ?2, ?3) \
             ON CONFLICT(group_id) DO UPDATE SET generation = MAX(generation, excluded.generation), \
                 epoch = CASE WHEN excluded.generation > generation THEN excluded.epoch ELSE MAX(epoch, excluded.epoch) END",
            rusqlite::params![group_id, g, e],
        )?,
        None => conn.execute("DELETE FROM ingest_rotation_owed WHERE group_id = ?1", rusqlite::params![group_id])?,
    };
    Ok(())
}

fn clear_owed(conn: &Connection, group_id: &str) -> Result<()> {
    set_rotation_owed(conn, group_id, None)?;
    conn.execute("DELETE FROM ingest_repair_owed WHERE group_id = ?1", rusqlite::params![group_id])?;
    Ok(())
}

fn set_registered(conn: &Connection, group_id: &str, key_id: i64, at: (i64, i64)) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_registered (group_id, key_id, generation, epoch) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(group_id) DO UPDATE SET key_id = excluded.key_id, generation = excluded.generation, epoch = excluded.epoch \
         WHERE excluded.key_id >= ingest_registered.key_id",
        rusqlite::params![group_id, key_id, at.0, at.1],
    )?;
    Ok(())
}

/// Owe a repair past entry `after`, at most once per group per [`REPAIR_EVERY_MS`]. Any entry
/// registered after `after`, by any admin device, satisfies it. `true`: marked.
fn mark_repair(conn: &Connection, group_id: &str, after: i64, now: i64) -> Result<bool> {
    let last: Option<i64> = conn
        .query_row("SELECT at_ms FROM ingest_repair WHERE group_id = ?1", rusqlite::params![group_id], |r| r.get(0))
        .optional()?;
    if !repair_allowed(last, now) {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO ingest_repair (group_id, at_ms) VALUES (?1, ?2) ON CONFLICT(group_id) DO UPDATE SET at_ms = excluded.at_ms",
        rusqlite::params![group_id, now],
    )?;
    conn.execute(
        "INSERT INTO ingest_repair_owed (group_id, after_key) VALUES (?1, ?2) \
         ON CONFLICT(group_id) DO UPDATE SET after_key = MAX(after_key, excluded.after_key)",
        rusqlite::params![group_id, after],
    )?;
    Ok(true)
}

/// The least time between two repair rotations of one group.
pub(crate) const REPAIR_EVERY_MS: i64 = 60 * 60 * 1000;

fn repair_allowed(last_ms: Option<i64>, now_ms: i64) -> bool {
    last_ms.is_none_or(|l| now_ms - l >= REPAIR_EVERY_MS || now_ms < l)
}

fn set_relay_owed(conn: &Connection, group_id: &str, key_id: Option<i64>) -> Result<()> {
    match key_id {
        Some(k) => conn.execute(
            "INSERT INTO ingest_relay_owed (group_id, key_id) VALUES (?1, ?2) \
             ON CONFLICT(group_id) DO UPDATE SET key_id = MAX(key_id, excluded.key_id)",
            rusqlite::params![group_id, k],
        )?,
        None => conn.execute("DELETE FROM ingest_relay_owed WHERE group_id = ?1", rusqlite::params![group_id])?,
    };
    Ok(())
}

fn relay_owed(conn: &Connection, group_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT key_id FROM ingest_relay_owed WHERE group_id = ?1", rusqlite::params![group_id], |r| r.get(0))
        .optional()?)
}

/// How long a device trusts its last answer about its own role in a group.
const ROLE_TTL: std::time::Duration = std::time::Duration::from_secs(5 * 60);

static ROLES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (bool, std::time::Instant)>>> =
    std::sync::LazyLock::new(Default::default);

/// Whether this user is an admin of the group: only admin devices write the ingest key.
async fn is_admin(state: &Arc<AppState>, group_id: &str, user_id: &str) -> bool {
    let key = format!("{user_id}\0{group_id}");
    if let Some((admin, at)) = ROLES.lock().unwrap_or_else(|p| p.into_inner()).get(&key).copied() {
        if at.elapsed() < ROLE_TTL {
            return admin;
        }
    }
    let admin = matches!(
        crate::commands::groups::authz::group_role(state, group_id, user_id).await,
        Ok(Some(r)) if r.is_admin()
    );
    ROLES.lock().unwrap_or_else(|p| p.into_inner()).insert(key, (admin, std::time::Instant::now()));
    admin
}

/// What the relay said to a report of the ring's newest key.
#[derive(Debug, PartialEq, Eq)]
enum ReportStep {
    /// The relay holds the ring's newest key: nothing more is owed.
    Done,
    /// Not settled here; keep the mark and try again later.
    Later(&'static str),
}

/// A report counts only when the relay answers with the id reported.
fn report_step(reported: i64, status: u16, code: &str, held: Option<i64>) -> ReportStep {
    match (status, code, held) {
        (200, _, Some(h)) if h == reported => ReportStep::Done,
        (200, _, _) => ReportStep::Later("the relay answered another key id"),
        (409, "key_behind", _) => ReportStep::Later("the relay holds a key this ring does not have yet"),
        (409, "key_mismatch", _) => ReportStep::Later("the relay holds another key under this id"),
        (409, "key_unregistered", _) => ReportStep::Later("this is not the DS's newest registered key"),
        (403, _, _) => ReportStep::Later("the relay holds none of this ring's signing keys"),
        _ => ReportStep::Later("the relay did not answer"),
    }
}

/// The most signatures one key report carries (the relay's `SIG_CAP`).
pub(crate) const SIG_CAP: usize = 16;

/// Which held entries sign a report of `new_id`: newest first, at most [`SIG_CAP`], and only
/// ones the relay pinned when it said which (`pinned`).
fn signers_for(held: &[i64], new_id: i64, pinned: Option<&[i64]>) -> Vec<i64> {
    let mut ids: Vec<i64> =
        held.iter().copied().filter(|id| *id < new_id && pinned.is_none_or(|p| p.contains(id))).collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.truncate(SIG_CAP);
    ids
}

/// Tell the relay the ring's newest key, with an admin key ticket and signatures by older
/// entries: the relay takes it (skipping any entry in between) when it is the DS's newest
/// registered key and one signature is by an entry it pinned before. A refusal names the
/// entries the relay pinned, and the report is signed again with those. Cleared once the relay
/// answers that it holds the newest, or has no move for the group.
async fn notify_relay(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    if with_conn(state, |conn| relay_owed(conn, group_id)).await?.is_none() {
        return Ok(());
    }
    let Some(c) = cached(state, group_id).await? else {
        return Ok(());
    };
    let ring = c.ring;
    let id = ring.version();
    if id < 2 {
        return with_conn(state, |conn| set_relay_owed(conn, group_id, None)).await;
    }
    let key = ring.relay_key(id).ok_or_else(|| Error::Crypto("ingest key has no public half".into()))?;
    let public_key = key["public_key"].as_str().unwrap_or_default().to_string();
    let signing_public = key["signing_public"].as_str().unwrap_or_default().to_string();
    let message = rotation_message(group_id, id, &public_key, &signing_public);
    let mut pinned: Option<Vec<i64>> = None;
    for _ in 0..2 {
        let sigs: Vec<serde_json::Value> = signers_for(&ring.ids(), id, pinned.as_deref())
            .into_iter()
            .filter_map(|j| ring.signing_key(j).map(|k| (j, k)))
            .map(|(j, k)| serde_json::json!({ "key_id": j, "sig": b64(&ed25519_dalek::Signer::sign(&k, &message).to_bytes()) }))
            .collect();
        let ticket = super::ticket_for(state, group_id, user_id, pollis_api::ingest::TicketPurpose::Key).await?;
        let body = serde_json::json!({
            "group_id": group_id,
            "ticket": ticket,
            "key_id": id,
            "public_key": public_key,
            "signing_public": signing_public,
            "sigs": sigs,
        });
        let (status, answer) = super::relay_post_raw(state, "/v1/moves/key", body).await?;
        let code = answer["error"].as_str().unwrap_or_default();
        if status == 404 && matches!(code, "not_started" | "not_found") {
            return with_conn(state, |conn| set_relay_owed(conn, group_id, None)).await;
        }
        match report_step(id, status, code, answer["key_id"].as_i64()) {
            ReportStep::Done => return with_conn(state, |conn| set_relay_owed(conn, group_id, None)).await,
            ReportStep::Later(_) if status == 403 && pinned.is_none() => {
                pinned = answer["pinned"].as_array().map(|a| a.iter().filter_map(|v| v.as_i64()).collect());
                if pinned.is_none() {
                    return Err(Error::Other(anyhow::anyhow!("relay key report: refused without its pinned entries")));
                }
            }
            ReportStep::Later(why) => return Err(Error::Other(anyhow::anyhow!("relay key report: {why} ({status})"))),
        }
    }
    Err(Error::Other(anyhow::anyhow!("relay key report: no pinned entry this ring holds")))
}

/// Read the ring and its registration from the DS again; an entry that is not what was
/// registered for it marks a repair, which is settled here.
pub(crate) async fn check_registration(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if let Err(e) = adopt_from_server(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] registration check for {group_id}: {e}");
    }
    settle_owed(state, group_id, user_id).await;
}

/// Settle what this device owes for the group's ring (a rotation, then the relay's report).
pub(crate) async fn settle_owed(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if let Err(e) = settle_owed_rotation(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] owed rotation failed for {group_id} (will retry): {e}");
    }
    if let Err(e) = notify_relay(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] {group_id}: the relay has not heard of the rotation yet (will retry): {e}");
    }
}

async fn with_conn<T>(state: &Arc<AppState>, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(UserError::NotSignedIn))?;
    f(db.conn())
}

fn current_kek(conn: &Connection, group_id: &str) -> Option<Kek> {
    file_keys::current_kek(conn, group_id).map(|k| Kek { kek: ingest_kek(&k.kek), generation: k.generation, epoch: k.epoch })
}

/// Post one new entry (mint, rotate), wrapped on its own at `kek`.
async fn post_entry(
    state: &Arc<AppState>,
    group_id: &str,
    ring: &Ring,
    id: i64,
    kek: &Kek,
    actor_id: &str,
    op: IngestKeystateOp,
) -> Result<bool> {
    let device_id = device_id(state).await?;
    let entry = ring.entry(id).ok_or_else(|| Error::Crypto("no such ingest key".into()))?;
    let (nonce, wrapped) = file_keys::seal(&kek.kek, entry)?;
    let key = ring.relay_key(id).ok_or_else(|| Error::Crypto("ingest key has no public half".into()))?;
    let body = pollis_api::ingest::UpsertIngestKeystateBody {
        group_id: group_id.to_string(),
        wrapped_keyring: b64(&wrapped),
        nonce: b64(&nonce),
        key_version: id,
        generation: kek.generation,
        epoch: kek.epoch,
        public_key: key["public_key"].as_str().unwrap_or_default().to_string(),
        signing_public: key["signing_public"].as_str().map(str::to_string),
        entries: Vec::new(),
        device_id,
        actor_id: Some(actor_id.to_string()),
        op,
    };
    let pollis_api::ingest::IngestKeystateUpserted::Ok { updated } = crate::commands::mls::ds_post_json(state, &body).await.map_err(|e| logged(group_id, "keystate write", body.op, e))?;
    Ok(updated)
}

/// What a DS refusal of an ingest key call says, for the log: its status and the DS's error
/// code and message only (never the request or anything else in the answer).
fn refusal_summary(e: &Error) -> Option<String> {
    let Error::Other(inner) = e else {
        return None;
    };
    let refused = inner.downcast_ref::<crate::commands::mls::ds_client::DsRefused>()?;
    let body: serde_json::Value = serde_json::from_str(&refused.body).unwrap_or(serde_json::Value::Null);
    let pick = |k: &str| body[k].as_str().map(|v| v.chars().take(200).collect::<String>());
    Some(format!(
        "{} error={} code={} message={}",
        refused.status.as_u16(),
        pick("error").unwrap_or_default(),
        pick("code").unwrap_or_default(),
        pick("message").unwrap_or_default()
    ))
}

/// Log a refused ingest key call (#1180) so it is diagnosable from the device's log.
fn logged(group_id: &str, what: &str, op: impl std::fmt::Debug, e: Error) -> Error {
    match refusal_summary(&e) {
        Some(summary) => crate::diag!("[ingest-keys] {group_id}: {what} {op:?} refused: {summary}"),
        None => crate::diag!("[ingest-keys] {group_id}: {what} {op:?} failed: {e}"),
    }
    e
}

async fn device_id(state: &Arc<AppState>) -> Result<String> {
    state.device_id.lock().await.clone().ok_or_else(|| Error::Other(anyhow::anyhow!("no device id for ingest keystate")))
}

/// The keystate's head (newest id and key) and its newest entry only.
async fn read_keystate(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
) -> Result<Option<pollis_api::ingest::StoredIngestKeystate>> {
    read_keystate_page(state, group_id, user_id, Some(i64::MAX), None).await
}

async fn read_keystate_page(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    after_key_id: Option<i64>,
    from: Option<(i64, i64)>,
) -> Result<Option<pollis_api::ingest::StoredIngestKeystate>> {
    let body = pollis_api::ingest::IngestKeystateBody {
        group_id: group_id.to_string(),
        user_id: Some(user_id.to_string()),
        after_key_id,
        from,
    };
    let resp: pollis_api::ingest::IngestKeystateResponse = crate::commands::mls::ds_post_json(state, &body).await.map_err(|e| logged(group_id, "keystate read", (), e))?;
    Ok(resp.keystate)
}

/// Where this device's reading of the ring starts: just below the first entry it neither holds
/// nor knows to be unusable, so a device that holds the ring reads only the newest.
fn read_from(conn: &Connection, group_id: &str) -> Result<i64> {
    let held: Vec<i64> = read_cache(conn, group_id)?.map(|c| c.ring.ids()).unwrap_or_default();
    let mut stmt = conn.prepare("SELECT key_id FROM ingest_entry_bad WHERE group_id = ?1")?;
    let bad: Vec<i64> = stmt.query_map(rusqlite::params![group_id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
    let mut id = 1;
    while held.binary_search(&id).is_ok() || bad.contains(&id) {
        id += 1;
    }
    Ok(id - 1)
}

/// The oldest `(generation, epoch)` this device holds a KEK for in the group's current lineage:
/// wraps before it are no use to it.
fn oldest_epoch_held(conn: &Connection, group_id: &str) -> Option<(i64, i64)> {
    let current = current_kek(conn, group_id)?;
    let lineage = crate::commands::mls::generation::mls_group_id_str(group_id, current.generation);
    let kept: Option<i64> = conn
        .query_row("SELECT MIN(epoch) FROM file_kek_history WHERE mls_group_id = ?1", rusqlite::params![lineage], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .flatten();
    Some((current.generation, kept.map_or(current.epoch, |k| k.min(current.epoch))))
}

fn note_wrapped(conn: &Connection, group_id: &str, key_id: i64, at: (i64, i64)) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_entry_wrapped (group_id, key_id, generation, epoch) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(group_id, key_id) DO UPDATE SET generation = excluded.generation, epoch = excluded.epoch \
         WHERE (excluded.generation, excluded.epoch) > (ingest_entry_wrapped.generation, ingest_entry_wrapped.epoch)",
        rusqlite::params![group_id, key_id, at.0, at.1],
    )?;
    Ok(())
}

/// The held entries whose newest good wrap is older than `at`: the ones a re-wrap should add.
fn entries_to_wrap(conn: &Connection, group_id: &str, ring: &Ring, at: (i64, i64)) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT generation, epoch FROM ingest_entry_wrapped WHERE group_id = ?1 AND key_id = ?2")?;
    let mut out = Vec::new();
    for id in ring.ids() {
        let w: Option<(i64, i64)> = stmt.query_row(rusqlite::params![group_id, id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if w.is_none_or(|w| w < at) {
            out.push(id);
        }
    }
    Ok(out)
}

/// The oldest of the held entries' newest good wraps: the cache's `wrapped_at`.
fn oldest_wrapped(conn: &Connection, group_id: &str, ring: &Ring) -> Result<(i64, i64)> {
    let mut stmt = conn.prepare("SELECT generation, epoch FROM ingest_entry_wrapped WHERE group_id = ?1 AND key_id = ?2")?;
    let mut oldest: Option<(i64, i64)> = None;
    for id in ring.ids() {
        let w: (i64, i64) = stmt.query_row(rusqlite::params![group_id, id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?.unwrap_or((0, 0));
        oldest = Some(oldest.map_or(w, |o| o.min(w)));
    }
    Ok(oldest.unwrap_or((0, 0)))
}

/// What one stored entry is to this device.
#[derive(Debug, PartialEq, Eq)]
enum EntryRead {
    /// A wrap opened to the registered halves; `newest` is the newest epoch of such a wrap.
    Good { entry: Zeroizing<Vec<u8>>, newest: (i64, i64) },
    /// No good wrap this device can open, but wraps at epochs it holds no KEK for exist (it
    /// joined later, or nobody has re-wrapped yet): not a fault, perhaps not even a bad wrap.
    NotYet,
    /// Every wrap is at an epoch this device holds, and none opens to the registered halves (or
    /// the entry claims a later epoch than the DS's head then): a confirmed mismatch.
    Bad,
}

/// An opened entry and the epoch of the wrap it came from.
type GoodWrap = (Zeroizing<Vec<u8>>, (i64, i64));

/// Try every wrap of `e` this device holds the epoch for. A wrap that does not open, or opens to
/// other halves, is ignored: any member adds wraps, so one bad wrap spoils nothing.
fn read_entry(conn: &Connection, group_id: &str, current: Option<&Kek>, e: &pollis_api::ingest::StoredIngestEntry) -> EntryRead {
    let mut tried = false;
    // Wraps at epochs this device cannot try: one of them may well be good.
    let mut untried = e.wraps_before > 0;
    let mut good: Option<GoodWrap> = None;
    let mut late = false;
    for w in &e.wraps {
        let kek = match current {
            Some(k) if (k.generation, k.epoch) == (w.generation, w.epoch) => Some(Zeroizing::new(k.kek.to_vec())),
            _ => file_keys::kept_kek(conn, group_id, w.generation, w.epoch).map(|k| ingest_kek(&k)),
        };
        let Some(kek) = kek else {
            untried = true;
            continue;
        };
        tried = true;
        let decoded = (
            crate::commands::ds_reads::decode_b64("ingest entry", &w.wrapped),
            crate::commands::ds_reads::decode_b64("ingest entry nonce", &w.nonce),
        );
        let (Ok(wrapped), Ok(nonce)) = decoded else {
            continue;
        };
        let Ok(plain) = file_keys::open(&kek, &nonce, &wrapped) else {
            continue;
        };
        if plain.len() != INGEST_RING_ENTRY_LEN {
            continue;
        }
        let entry = Zeroizing::new(plain);
        let one = Ring(BTreeMap::from([(e.key_id, entry.clone())]));
        if !one.matches(e.key_id, &e.public_key, &e.signing_public) {
            continue;
        }
        if one.added_at(e.key_id).is_some_and(|at| at > (e.head_generation, e.head_epoch)) {
            late = true;
            continue;
        }
        let at = (w.generation, w.epoch);
        if good.as_ref().is_none_or(|(_, newest)| at > *newest) {
            good = Some((entry, at));
        }
    }
    match good {
        Some((entry, newest)) => EntryRead::Good { entry, newest },
        None if late || (tried && !untried) => EntryRead::Bad,
        None => EntryRead::NotYet,
    }
}

/// Read the DS's entries into the cache: each entry on its own, skipping what this device
/// cannot open. An entry wrapped where this device should open it, which does not open or is
/// not what was registered for it, is a confirmed mismatch: when it is the DS's newest, a
/// repair past it is owed (any later registration satisfies it). `Ok(None)`: no ring, or
/// nothing this device can open yet.
async fn adopt_from_server(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<Option<Ring>> {
    let (mut after, from) = with_conn(state, |conn| Ok((read_from(conn, group_id)?, oldest_epoch_held(conn, group_id)))).await?;
    let mut any = false;
    // Pages of entries the device lacks (one page for a device that holds the ring).
    for _ in 0..512 {
        let Some(ks) = read_keystate_page(state, group_id, user_id, Some(after), from).await? else {
            break;
        };
        any = true;
        let next = ks.next_after;
        with_conn(state, |conn| adopt_page(conn, group_id, &ks)).await?;
        match next {
            Some(n) if n > after => after = n,
            _ => break,
        }
    }
    if !any {
        return Ok(None);
    }
    with_conn(state, |conn| Ok(read_cache(conn, group_id)?.map(|c| c.ring))).await
}

fn adopt_page(conn: &Connection, group_id: &str, ks: &pollis_api::ingest::StoredIngestKeystate) -> Result<()> {
    let current = current_kek(conn, group_id);
    let mut opened = BTreeMap::new();
    let mut newest_bad = false;
    for e in &ks.entries {
        match read_entry(conn, group_id, current.as_ref(), e) {
            EntryRead::Good { entry, newest } => {
                opened.insert(e.key_id, entry);
                note_wrapped(conn, group_id, e.key_id, newest)?;
            }
            EntryRead::NotYet => {}
            EntryRead::Bad => {
                crate::diag!("[ingest-keys] {group_id}: ingest key {} is not what was registered for it", e.key_id);
                conn.execute(
                    "INSERT OR IGNORE INTO ingest_entry_bad (group_id, key_id) VALUES (?1, ?2)",
                    rusqlite::params![group_id, e.key_id],
                )?;
                newest_bad |= e.key_id == ks.key_version;
            }
        }
    }
    if let Some(newest) = ks.entries.iter().find(|e| e.key_id == ks.key_version) {
        set_registered(conn, group_id, newest.key_id, (newest.head_generation, newest.head_epoch))?;
    }
    if newest_bad && mark_repair(conn, group_id, ks.key_version, chrono::Utc::now().timestamp_millis())? {
        crate::diag!("[ingest-keys] {group_id}: the newest ingest key is unusable; rotating past it");
    }
    if opened.is_empty() {
        return Ok(());
    }
    let ring = Ring(opened);
    let merged = match read_cache(conn, group_id)? {
        Some(c) => ring.merged(&c.ring),
        None => ring,
    };
    let wrapped_at = oldest_wrapped(conn, group_id, &merged)?;
    write_cache(conn, group_id, &merged, wrapped_at)
}

async fn cached(state: &Arc<AppState>, group_id: &str) -> Result<Option<Cached>> {
    with_conn(state, |conn| read_cache(conn, group_id)).await
}

/// The group's ring: cached, adopted, or (when `mint`) freshly minted. A lost mint race
/// adopts the winner's ring.
pub(crate) async fn ensure_ring(state: &Arc<AppState>, group_id: &str, user_id: &str, mint: bool) -> Result<Option<Ring>> {
    if let Some(c) = cached(state, group_id).await? {
        return Ok(Some(c.ring));
    }
    if let Some(ring) = adopt_from_server(state, group_id, user_id).await? {
        return Ok(Some(ring));
    }
    if !mint || read_keystate(state, group_id, user_id).await?.is_some() {
        return Ok(None);
    }
    let Some(kek) = with_conn(state, |conn| Ok(current_kek(conn, group_id))).await? else {
        return Ok(None);
    };
    let ring = Ring::fresh(kek.generation, kek.epoch);
    if post_entry(state, group_id, &ring, 1, &kek, user_id, IngestKeystateOp::Mint).await? {
        with_conn(state, |conn| {
            note_wrapped(conn, group_id, 1, kek.position())?;
            write_cache(conn, group_id, &ring, kek.position())?;
            set_registered(conn, group_id, 1, kek.position())
        })
        .await?;
        return Ok(Some(ring));
    }
    adopt_from_server(state, group_id, user_id).await
}

/// The ring, after one catch-up if this device cannot open it yet (a fresh joiner).
pub(crate) async fn ring_caught_up(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<Option<Ring>> {
    if let Some(ring) = ensure_ring(state, group_id, user_id, false).await? {
        return Ok(Some(ring));
    }
    if let Err(e) = crate::commands::messages::catch_up_mls_group_interleaved(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] catch-up before re-reading the ring of {group_id} failed: {e}");
    }
    ensure_ring(state, group_id, user_id, false).await
}

/// The ring once more from the DS, for a record sealed to a key this device's copy lacks.
pub(crate) async fn refresh(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<Option<Ring>> {
    adopt_from_server(state, group_id, user_id).await
}

/// Do the rotation this device owes, if it is an admin's: a new entry above the DS's newest,
/// beside the entries it holds. Non-admin devices never rotate; what they noted is dropped.
async fn settle_owed_rotation(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    for _ in 0..3 {
        let Some(c) = cached(state, group_id).await? else {
            return Ok(());
        };
        if c.removal_owed.is_none() && c.repair_after.is_none() {
            return Ok(());
        }
        if !is_admin(state, group_id, user_id).await {
            return with_conn(state, |conn| clear_owed(conn, group_id)).await;
        }
        let removal_ok = c.removal_owed.is_none_or(|o| c.removal_satisfied(o));
        let repair_ok = c.repair_after.is_none_or(|a| repair_satisfied(a, c.ds_newest()));
        if removal_ok && repair_ok {
            return with_conn(state, |conn| clear_owed(conn, group_id)).await;
        }
        let Some(kek) = with_conn(state, |conn| Ok(current_kek(conn, group_id))).await? else {
            return Ok(());
        };
        let id = c.ds_newest() + 1;
        let rotated = c.ring.with(id, new_entry(kek.generation, kek.epoch));
        if post_entry(state, group_id, &rotated, id, &kek, user_id, IngestKeystateOp::Rotate).await? {
            with_conn(state, |conn| {
                note_wrapped(conn, group_id, id, kek.position())?;
                write_cache(conn, group_id, &rotated, c.wrapped_at)?;
                set_registered(conn, group_id, id, kek.position())?;
                clear_owed(conn, group_id)?;
                set_relay_owed(conn, group_id, Some(id))
            })
            .await?;
            if let Err(e) = notify_relay(state, group_id, user_id).await {
                crate::diag!("[ingest-keys] {group_id}: the relay has not heard of the rotation yet (will retry): {e}");
            }
            return Ok(());
        }
        // Another admin rotated first, or this device's view is old: read again.
        adopt_from_server(state, group_id, user_id).await?;
    }
    Ok(())
}

/// A removal this device committed or processed: an admin device owes a rotation past it. The
/// mark is recorded first, whether or not the ring can be read now, so a failed or empty read
/// is retried by the next re-wrap; a group without a ring clears it there.
pub async fn on_member_removed(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if !is_admin(state, group_id, user_id).await {
        return;
    }
    let marked = with_conn(state, |conn| match current_kek(conn, group_id) {
        Some(kek) => set_rotation_owed(conn, group_id, Some(kek.position())).map(|_| true),
        None => Ok(false),
    })
    .await;
    if !matches!(marked, Ok(true)) {
        return;
    }
    if let Err(e) = ensure_ring(state, group_id, user_id, false).await {
        crate::diag!("[ingest-keys] ring fetch before rotation failed for {group_id} (will retry): {e}");
        return;
    }
    if let Err(e) = settle_owed_rotation(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] rotation failed for {group_id} (will retry): {e}");
    }
}

/// Settle an owed rotation, and add wraps of the held entries at this device's epoch when the
/// DS has none there that opens. Any member's device does (a later joiner reads history with
/// no admin online); a wrap never replaces another, so a bad one spoils nothing.
pub async fn maybe_rewrap(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let owed = with_conn(state, |conn| {
        let rotation: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM ingest_rotation_owed WHERE group_id = ?1 \
                 UNION SELECT 1 FROM ingest_repair_owed WHERE group_id = ?1",
                rusqlite::params![group_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(rotation.is_some())
    })
    .await
    .unwrap_or(false);
    // An owed rotation whose ring this device has not read yet: read it first.
    if owed && cached(state, group_id).await.ok().flatten().is_none() {
        match ensure_ring(state, group_id, user_id, false).await {
            Ok(None) if read_keystate(state, group_id, user_id).await.ok().flatten().is_none() => {
                // No ring at all: nothing to rotate; the first key is minted after the removal.
                let _ = with_conn(state, |conn| clear_owed(conn, group_id)).await;
            }
            _ => {}
        }
    }
    settle_owed(state, group_id, user_id).await;
    let staged = with_conn(state, |conn| {
        let Some(c) = read_cache(conn, group_id)? else {
            return Ok(None);
        };
        Ok(file_keys::rewrap_kek_if_behind(conn, group_id, c.wrapped_at)
            .map(|k| (c.ring, Kek { kek: ingest_kek(&k.kek), generation: k.generation, epoch: k.epoch })))
    })
    .await;
    let Ok(Some((_, kek))) = staged else {
        return;
    };
    // Another device may have added them already: read again before adding ours.
    let _ = adopt_from_server(state, group_id, user_id).await;
    let Some(c) = cached(state, group_id).await.ok().flatten() else {
        return;
    };
    let ring = c.ring;
    let Ok(missing) = with_conn(state, |conn| entries_to_wrap(conn, group_id, &ring, kek.position())).await else {
        return;
    };
    // Only the entries with no good wrap at this epoch yet, a request per 64.
    for chunk in missing.chunks(pollis_api::ingest::WRAP_ENTRIES_PER_POST) {
        if let Err(e) = post_rewrap(state, group_id, &ring, chunk, &kek, user_id).await {
            crate::diag!("[ingest-keys] re-wrap failed for {group_id} (will retry): {e}");
            return;
        }
        let _ = with_conn(state, |conn| {
            for id in chunk {
                note_wrapped(conn, group_id, *id, kek.position())?;
            }
            Ok(())
        })
        .await;
    }
    let _ = with_conn(state, |conn| {
        let wrapped_at = oldest_wrapped(conn, group_id, &ring)?;
        write_cache(conn, group_id, &ring, wrapped_at)
    })
    .await;
}

async fn post_rewrap(state: &Arc<AppState>, group_id: &str, ring: &Ring, ids: &[i64], kek: &Kek, actor_id: &str) -> Result<bool> {
    let mut entries = Vec::new();
    for id in ids.iter().copied() {
        let (nonce, wrapped) = file_keys::seal(&kek.kek, ring.entry(id).unwrap_or_default())?;
        entries.push(pollis_api::ingest::IngestEntryWrap { key_id: id, wrapped: b64(&wrapped), nonce: b64(&nonce) });
    }
    let body = pollis_api::ingest::UpsertIngestKeystateBody {
        group_id: group_id.to_string(),
        wrapped_keyring: String::new(),
        nonce: String::new(),
        key_version: ring.version().max(1),
        generation: kek.generation,
        epoch: kek.epoch,
        public_key: String::new(),
        signing_public: None,
        entries,
        device_id: device_id(state).await?,
        actor_id: Some(actor_id.to_string()),
        op: IngestKeystateOp::Rewrap,
    };
    let pollis_api::ingest::IngestKeystateUpserted::Ok { updated } = crate::commands::mls::ds_post_json(state, &body).await.map_err(|e| logged(group_id, "keystate write", body.op, e))?;
    Ok(updated)
}

/// Best-effort adopt right after a Welcome or external join.
pub async fn try_adopt(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if let Err(e) = ensure_ring(state, group_id, user_id, false).await {
        crate::diag!("[ingest-keys] adopt failed for {group_id} (will retry lazily): {e}");
    }
}

/// Ask for a repair: a record sealed to the newest key does not open, so the key the relay
/// seals to is not one members hold. An admin device rotates past it; any later registration
/// satisfies it. At most one per group per [`REPAIR_EVERY_MS`].
pub(crate) async fn request_repair(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let now = chrono::Utc::now().timestamp_millis();
    let allowed = with_conn(state, |conn| {
        let after = read_cache(conn, group_id)?.map(|c| c.ds_newest()).unwrap_or(0);
        mark_repair(conn, group_id, after, now)
    })
    .await
    .unwrap_or(false);
    if !allowed {
        crate::diag!("[ingest-keys] {group_id}: a repair rotation ran within the hour; not again yet");
        return;
    }
    settle_owed(state, group_id, user_id).await;
}

/// Test harness only: rotate as a misbehaving admin would. `added_at`: what to write inside
/// the new entry instead of this device's epoch; `wrong_halves`: register public halves that
/// are not the entry's; `unopenable`: post a wrap nobody can open.
#[cfg(feature = "test-harness")]
pub async fn test_rotate_misbehaving(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    added_at: Option<(i64, i64)>,
    wrong_halves: bool,
    unopenable: bool,
) -> Result<()> {
    let ring = ensure_ring(state, group_id, user_id, false).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let ds_newest = read_keystate(state, group_id, user_id).await?.map(|k| k.key_version).unwrap_or(0);
    let kek = with_conn(state, |conn| Ok(current_kek(conn, group_id))).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let (g, e) = added_at.unwrap_or(kek.position());
    let id = ds_newest.max(ring.version()) + 1;
    let rotated = ring.with(id, new_entry(g, e));
    let shown = if wrong_halves { Ring::fresh(0, 0) } else { rotated.clone() };
    let shown_id = if wrong_halves { 1 } else { id };
    let (nonce, wrapped) = if unopenable {
        file_keys::seal(&[9u8; 32], rotated.entry(id).unwrap_or_default())?
    } else {
        file_keys::seal(&kek.kek, rotated.entry(id).unwrap_or_default())?
    };
    let key = shown.relay_key(shown_id).ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let body = pollis_api::ingest::UpsertIngestKeystateBody {
        group_id: group_id.to_string(),
        wrapped_keyring: b64(&wrapped),
        nonce: b64(&nonce),
        key_version: id,
        generation: kek.generation,
        epoch: kek.epoch,
        public_key: key["public_key"].as_str().unwrap_or_default().to_string(),
        signing_public: key["signing_public"].as_str().map(str::to_string),
        entries: Vec::new(),
        device_id: device_id(state).await?,
        actor_id: Some(user_id.to_string()),
        op: IngestKeystateOp::Rotate,
    };
    let pollis_api::ingest::IngestKeystateUpserted::Ok { updated } = crate::commands::mls::ds_post_json(state, &body).await.map_err(|e| logged(group_id, "keystate write", body.op, e))?;
    if !updated {
        return Err(Error::Other(anyhow::anyhow!("misbehaving rotation not stored")));
    }
    // The misbehaving device reports what it registered to the relay, so the relay pins it.
    let reported = serde_json::json!({ "key_id": id, "public_key": key["public_key"], "signing_public": key["signing_public"] });
    let message = rotation_message(
        group_id,
        id,
        reported["public_key"].as_str().unwrap_or_default(),
        reported["signing_public"].as_str().unwrap_or_default(),
    );
    let sigs: Vec<serde_json::Value> = signers_for(&ring.ids(), id, None)
        .into_iter()
        .filter_map(|j| ring.signing_key(j).map(|k| (j, k)))
        .map(|(j, k)| serde_json::json!({ "key_id": j, "sig": b64(&ed25519_dalek::Signer::sign(&k, &message).to_bytes()) }))
        .collect();
    let ticket = super::ticket_for(state, group_id, user_id, pollis_api::ingest::TicketPurpose::Key).await?;
    let mut body = reported;
    body["group_id"] = group_id.into();
    body["ticket"] = ticket.into();
    body["sigs"] = sigs.into();
    let _ = super::relay_post_raw(state, "/v1/moves/key", body).await;
    Ok(())
}

/// Test harness only: add a wrap nobody can open for every entry, at `(generation, epoch)`, as
/// a misbehaving member would.
#[cfg(feature = "test-harness")]
pub async fn test_post_garbage_wraps(state: &Arc<AppState>, group_id: &str, user_id: &str, at: (i64, i64)) -> Result<()> {
    let ks = read_keystate_page(state, group_id, user_id, Some(0), None).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let entries = ks
        .entries
        .iter()
        .map(|e| {
            let (nonce, wrapped) = file_keys::seal(&[0x42u8; 32], &[0u8; INGEST_RING_ENTRY_LEN])?;
            Ok(pollis_api::ingest::IngestEntryWrap { key_id: e.key_id, wrapped: b64(&wrapped), nonce: b64(&nonce) })
        })
        .collect::<Result<Vec<_>>>()?;
    let body = pollis_api::ingest::UpsertIngestKeystateBody {
        group_id: group_id.to_string(),
        wrapped_keyring: String::new(),
        nonce: String::new(),
        key_version: ks.key_version,
        generation: at.0,
        epoch: at.1,
        public_key: String::new(),
        signing_public: None,
        entries,
        device_id: device_id(state).await?,
        actor_id: Some(user_id.to_string()),
        op: IngestKeystateOp::Rewrap,
    };
    let _: pollis_api::ingest::IngestKeystateUpserted = crate::commands::mls::ds_post_json(state, &body).await?;
    Ok(())
}

/// Test harness only: one seeded entry, as the DS would store a rotation of it.
#[cfg(feature = "test-harness")]
pub struct SeededEntry {
    pub key_id: i64,
    pub public_key: Vec<u8>,
    pub signing_public: Vec<u8>,
    pub wrapped: Vec<u8>,
    pub nonce: Vec<u8>,
    pub at: (i64, i64),
}

/// Test harness only: `n` more entries after this device's newest, wrapped at its epoch and
/// held by it, for the test to store on the DS directly (a ring that rotated `n` times).
#[cfg(feature = "test-harness")]
pub async fn test_seed_entries(state: &Arc<AppState>, group_id: &str, n: i64) -> Result<Vec<SeededEntry>> {
    let c = cached(state, group_id).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let kek = with_conn(state, |conn| Ok(current_kek(conn, group_id))).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let mut ring = c.ring;
    let mut out = Vec::new();
    let first = ring.version() + 1;
    for id in first..first + n {
        ring = ring.with(id, new_entry(kek.generation, kek.epoch));
        let (nonce, wrapped) = file_keys::seal(&kek.kek, ring.entry(id).unwrap_or_default())?;
        out.push(SeededEntry {
            key_id: id,
            public_key: ring.public(id).unwrap_or_default(),
            signing_public: ring.signing_key(id).map(|k| k.verifying_key().to_bytes().to_vec()).unwrap_or_default(),
            wrapped,
            nonce,
            at: kek.position(),
        });
    }
    with_conn(state, |conn| {
        for e in &out {
            note_wrapped(conn, group_id, e.key_id, e.at)?;
        }
        write_cache(conn, group_id, &ring, kek.position())?;
        set_registered(conn, group_id, ring.version(), kek.position())
    })
    .await?;
    Ok(out)
}

/// Test harness only: this device's `(generation, epoch)` in the group.
#[cfg(feature = "test-harness")]
pub async fn test_position(state: &Arc<AppState>, group_id: &str) -> Result<Option<(i64, i64)>> {
    with_conn(state, |conn| Ok(current_kek(conn, group_id).map(|k| k.position()))).await
}

/// Test harness only: record a removal's owed rotation without reading the ring, as a device
/// whose ring read failed would.
#[cfg(feature = "test-harness")]
pub async fn test_owe_rotation(state: &Arc<AppState>, group_id: &str) -> Result<()> {
    with_conn(state, |conn| match current_kek(conn, group_id) {
        Some(kek) => set_rotation_owed(conn, group_id, Some(kek.position())),
        None => Ok(()),
    })
    .await
}

/// Test harness only: the newest ingest key id this device can open for `group_id`.
#[cfg(feature = "test-harness")]
pub async fn test_ingest_key_version(state: &Arc<AppState>, group_id: &str) -> Result<Option<i64>> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    ensure_ring(state, group_id, &user_id, false).await?;
    let _ = adopt_from_server(state, group_id, &user_id).await;
    Ok(cached(state, group_id).await?.map(|c| c.ring.version()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_summarised_from_the_ds_error_fields_only() {
        let e = crate::commands::mls::ds_client::DsRefused::error(
            "ds_post",
            "/v1/ingest/keystate",
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":"invalid_request","code":"invalid_request","message":"nonce must be 12 bytes","secret":"x"}"#.into(),
        );
        let summary = refusal_summary(&e).unwrap();
        assert_eq!(summary, "400 error=invalid_request code=invalid_request message=nonce must be 12 bytes");
        assert!(refusal_summary(&Error::Crypto("x".into())).is_none());
    }

    #[test]
    fn a_rotation_report_counts_only_when_the_relay_names_the_id_reported() {
        assert_eq!(report_step(3, 200, "", Some(3)), ReportStep::Done);
        assert!(matches!(report_step(3, 200, "", Some(2)), ReportStep::Later(_)));
        assert!(matches!(report_step(3, 200, "", None), ReportStep::Later(_)));
        for (status, code) in [(409, "key_behind"), (409, "key_mismatch"), (409, "key_unregistered"), (403, "bad_signature"), (503, "")] {
            assert!(matches!(report_step(3, status, code, Some(1)), ReportStep::Later(_)), "{code}");
        }
    }

    #[test]
    fn a_report_is_signed_by_the_newest_pinned_entries_held_within_the_cap() {
        let held: Vec<i64> = (1..=40).collect();
        let first = signers_for(&held, 41, None);
        assert_eq!(first.len(), SIG_CAP);
        assert_eq!(first[0], 40, "newest first");
        // The relay named what it pinned: only those, still newest first.
        assert_eq!(signers_for(&held, 41, Some(&[30, 3, 1, 99])), vec![30, 3, 1]);
        assert!(signers_for(&[5], 41, Some(&[3])).is_empty());
    }

    #[test]
    fn a_ring_entry_is_trusted_no_later_than_the_ds_head_at_its_registration() {
        assert_eq!(trusted_added_at((i64::MAX, i64::MAX), 2, Some((2, (0, 5)))), (0, 5));
        assert_eq!(trusted_added_at((0, 3), 2, Some((2, (0, 5)))), (0, 3));
        assert_eq!(trusted_added_at((0, 9), 2, Some((1, (0, 5)))), (0, 9));
    }

    #[test]
    fn a_repair_is_satisfied_by_any_later_registration() {
        assert!(!repair_satisfied(3, 3));
        assert!(repair_satisfied(3, 4), "another admin's rotation counts");
        assert!(repair_satisfied(3, 9));
    }

    #[test]
    fn repairs_are_at_most_hourly() {
        assert!(repair_allowed(None, 1_000));
        assert!(!repair_allowed(Some(1_000), 1_000 + REPAIR_EVERY_MS - 1));
        assert!(repair_allowed(Some(1_000), 1_000 + REPAIR_EVERY_MS));
    }

    fn wrap(entry: &[u8], kek: &Kek) -> pollis_api::ingest::StoredIngestWrap {
        let (nonce, wrapped) = file_keys::seal(&kek.kek, entry).unwrap();
        pollis_api::ingest::StoredIngestWrap { generation: kek.generation, epoch: kek.epoch, wrapped: b64(&wrapped), nonce: b64(&nonce) }
    }

    fn stored(id: i64, wraps: Vec<pollis_api::ingest::StoredIngestWrap>, reg: &Ring, reg_id: i64, head: (i64, i64)) -> pollis_api::ingest::StoredIngestEntry {
        let k = reg.relay_key(reg_id).unwrap();
        pollis_api::ingest::StoredIngestEntry {
            key_id: id,
            public_key: k["public_key"].as_str().unwrap().into(),
            signing_public: k["signing_public"].as_str().unwrap().into(),
            head_generation: head.0,
            head_epoch: head.1,
            created_at_ms: 0,
            wraps,
            wraps_before: 0,
        }
    }

    #[test]
    fn every_wrap_is_tried_and_a_bad_one_spoils_nothing() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let kek = Kek { kek: Zeroizing::new(vec![5u8; 32]), generation: 0, epoch: 4 };
        let garbage_kek = Kek { kek: Zeroizing::new(vec![6u8; 32]), generation: 0, epoch: 4 };
        let ring = Ring::fresh(0, 4);
        let entry = ring.entry(1).unwrap();
        let good = stored(1, vec![wrap(entry, &kek)], &ring, 1, (0, 4));
        assert!(matches!(read_entry(&conn, "g", Some(&kek), &good), EntryRead::Good { newest: (0, 4), .. }));
        // A member's wrap nobody can open, and one of another entry, beside the good one.
        let other = Ring::fresh(0, 4);
        let mixed = stored(1, vec![wrap(entry, &garbage_kek), wrap(other.entry(1).unwrap(), &kek), wrap(entry, &kek)], &ring, 1, (0, 4));
        assert!(matches!(read_entry(&conn, "g", Some(&kek), &mixed), EntryRead::Good { .. }), "a bad wrap spoils nothing");
        // Only bad wraps at an epoch this device holds: a confirmed mismatch.
        let bad = stored(1, vec![wrap(entry, &garbage_kek)], &ring, 1, (0, 4));
        assert_eq!(read_entry(&conn, "g", Some(&kek), &bad), EntryRead::Bad);
        // Opens, but the registered halves are another key's.
        let mismatched = stored(1, vec![wrap(entry, &kek)], &other, 1, (0, 4));
        assert_eq!(read_entry(&conn, "g", Some(&kek), &mismatched), EntryRead::Bad);
        // Claims a later epoch than the DS's head when it was registered.
        let late = Ring::fresh(i64::MAX, i64::MAX);
        let claims = stored(1, vec![wrap(late.entry(1).unwrap(), &kek)], &late, 1, (0, 4));
        assert_eq!(read_entry(&conn, "g", Some(&kek), &claims), EntryRead::Bad);
        // Only wraps at epochs this device holds no KEK for: not yet, not a fault.
        let later = Kek { kek: Zeroizing::new(vec![5u8; 32]), generation: 0, epoch: 9 };
        let not_yet = stored(1, vec![wrap(entry, &later)], &ring, 1, (0, 4));
        assert_eq!(read_entry(&conn, "g", Some(&kek), &not_yet), EntryRead::NotYet);
        // Garbage at this device's epoch, a wrap at an epoch it lacks: perhaps good, so not yet.
        let unsure = stored(1, vec![wrap(entry, &garbage_kek), wrap(entry, &later)], &ring, 1, (0, 4));
        assert_eq!(read_entry(&conn, "g", Some(&kek), &unsure), EntryRead::NotYet);
        // The same, with the older wraps left out by the DS (counted).
        let mut left_out = stored(1, vec![wrap(entry, &garbage_kek)], &ring, 1, (0, 4));
        left_out.wraps_before = 2;
        assert_eq!(read_entry(&conn, "g", Some(&kek), &left_out), EntryRead::NotYet);
    }

    #[test]
    fn a_ring_keeps_its_entries_by_id_with_gaps() {
        let ring = Ring::fresh(0, 3).with(4, new_entry(0, 7));
        assert_eq!(ring.version(), 4);
        assert_eq!(ring.ids(), vec![1, 4]);
        assert!(ring.secret(2).is_none() && ring.secret(0).is_none());
        assert_ne!(ring.public(4), ring.public(1));
        assert_eq!(ring.public(1).unwrap().len(), INGEST_PUBLIC_KEY_LEN);
        assert_eq!(ring.added_at(4), Some((0, 7)));
        let back = Ring::from_bytes(&ring.to_bytes()).unwrap();
        assert_eq!(back.ids(), vec![1, 4]);
        assert_eq!(back.secret(4).unwrap().as_slice(), ring.secret(4).unwrap().as_slice());
        let merged = Ring::fresh(0, 1).merged(&back);
        assert_eq!(merged.ids(), vec![1, 4], "nothing dropped, the newer copy of 1 kept");
    }

    #[test]
    fn the_ingest_kek_is_not_the_file_kek() {
        assert_ne!(ingest_kek(&[1u8; 32]).as_slice(), &[1u8; 32]);
        assert_ne!(ingest_kek(&[1u8; 32]).as_slice(), ingest_kek(&[2u8; 32]).as_slice());
    }

    #[test]
    fn a_ring_of_the_wrong_length_is_rejected() {
        assert!(Ring::from_bytes(&[0u8; INGEST_RING_ENTRY_LEN + 1]).is_err());
        assert!(Ring::from_bytes(&[]).is_err());
    }
}
