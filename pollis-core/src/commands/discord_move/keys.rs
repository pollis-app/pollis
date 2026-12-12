//! The group's ingest key ring (#1180), modelled on the attachment key ring (`file_keys`).
//!
//! Each entry is a hybrid key pair, X25519 and ML-KEM-768 (the secret is the X25519 secret
//! and the ML-KEM seed, as history transfer keeps it), with the `(generation, epoch)` it was
//! added at. The Discord relay seals every record to the newest entry's public half; members
//! hold the ring and open records sealed to any entry.
//!
//! - The relay never learns a key from the DS, which could swap it. The admin's device gives
//!   the first public key to the relay inside the ticketed begin (tied to the Discord step that
//!   admin's own browser completes); a rotation is reported by the rotating member's device,
//!   with a member ticket and signed by the previous entry's Ed25519 key, which only members
//!   hold ([`rotation_message`]).
//! - On the DS the ring is only ever wrapped (AES-256-GCM) under a KEK derived from the
//!   epoch's file KEK, so every device's kept-epoch history (`file_kek_history`) opens a wrap
//!   from any epoch it was a member at. The newest public key travels in clear beside it.
//! - An admin's device mints it when a move starts. A member removal appends a fresh entry at
//!   the post-removal epoch, from the device that processed the removal, with the same durable
//!   "owed" mark the file ring uses. Members re-wrap it as the epoch moves, so later joiners
//!   open it.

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

/// An entry's secret: the KEM secret, then the Ed25519 seed that signs the next entry.
const ENTRY_SECRET_LEN: usize = KEM_SECRET_LEN + 32;
const _: () = assert!(ENTRY_SECRET_LEN + 16 == INGEST_RING_ENTRY_LEN);

/// What the previous entry's Ed25519 key signs when the ring rotates: the relay accepts the new
/// key only with it, so neither the DS nor a removed member (who has no member ticket) can
/// choose the key the relay seals to.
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

/// A decoded ring. Entry `i` is key id `i + 1`.
#[derive(Clone)]
pub(crate) struct Ring(Zeroizing<Vec<u8>>);

impl Ring {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Result<Ring> {
        if bytes.is_empty() || bytes.len() % INGEST_RING_ENTRY_LEN != 0 {
            return Err(Error::Crypto(format!("ingest key ring has invalid length {}", bytes.len())));
        }
        Ok(Ring(Zeroizing::new(bytes)))
    }

    pub(crate) fn version(&self) -> i64 {
        (self.0.len() / INGEST_RING_ENTRY_LEN) as i64
    }

    /// The secret of key `id` (X25519 secret ‖ ML-KEM seed).
    pub(crate) fn secret(&self, id: i64) -> Option<Zeroizing<Vec<u8>>> {
        if id < 1 || id > self.version() {
            return None;
        }
        let start = (id as usize - 1) * INGEST_RING_ENTRY_LEN;
        Some(Zeroizing::new(self.0[start..start + KEM_SECRET_LEN].to_vec()))
    }

    /// The Ed25519 key of entry `id`, which signs entry `id + 1` for the relay.
    pub(crate) fn signing_key(&self, id: i64) -> Option<ed25519_dalek::SigningKey> {
        if id < 1 || id > self.version() {
            return None;
        }
        let start = (id as usize - 1) * INGEST_RING_ENTRY_LEN + KEM_SECRET_LEN;
        let seed: [u8; 32] = self.0[start..start + 32].try_into().ok()?;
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

    fn newest_added_at(&self) -> (i64, i64) {
        let start = (self.version() as usize - 1) * INGEST_RING_ENTRY_LEN + ENTRY_SECRET_LEN;
        let g = i64::from_be_bytes(self.0[start..start + 8].try_into().expect("8 bytes"));
        let e = i64::from_be_bytes(self.0[start + 8..start + 16].try_into().expect("8 bytes"));
        (g, e)
    }

    fn with_new_key(&self, generation: i64, epoch: i64) -> Ring {
        let mut bytes = Zeroizing::new(Vec::with_capacity(self.0.len() + INGEST_RING_ENTRY_LEN));
        bytes.extend_from_slice(&self.0);
        push_entry(&mut bytes, generation, epoch);
        Ring(bytes)
    }

    pub(crate) fn fresh(generation: i64, epoch: i64) -> Ring {
        let mut bytes = Zeroizing::new(Vec::with_capacity(INGEST_RING_ENTRY_LEN));
        push_entry(&mut bytes, generation, epoch);
        Ring(bytes)
    }
}

fn push_entry(bytes: &mut Vec<u8>, generation: i64, epoch: i64) {
    let mut secret = Zeroizing::new([0u8; ENTRY_SECRET_LEN]);
    rand::rngs::OsRng.fill_bytes(secret.as_mut());
    bytes.extend_from_slice(secret.as_ref());
    bytes.extend_from_slice(&generation.to_be_bytes());
    bytes.extend_from_slice(&epoch.to_be_bytes());
}

struct Cached {
    ring: Ring,
    wrapped_at: (i64, i64),
    rotation_owed: Option<(i64, i64)>,
    /// The DS's head when the newest entry was registered: `(key_id, (generation, epoch))`.
    registered: Option<(i64, (i64, i64))>,
}

impl Cached {
    /// When the newest entry was added, as far as this device can trust it: the smaller of the
    /// ring's own word (written by whichever member rotated) and the DS's head at registration.
    fn newest_added_at(&self) -> (i64, i64) {
        trusted_added_at(self.ring.newest_added_at(), self.ring.version(), self.registered)
    }
}

fn trusted_added_at(ring_says: (i64, i64), version: i64, registered: Option<(i64, (i64, i64))>) -> (i64, i64) {
    match registered {
        Some((id, head)) if id == version => ring_says.min(head),
        _ => ring_says,
    }
}

/// Whether the newest entry, as the DS registered it, is not this ring's: other public halves,
/// or a ring claiming a later `(generation, epoch)` than the DS's head at registration. Either
/// way the relay cannot seal to a key members hold, or a removal would not rotate it: repair.
fn registration_mismatch(ring: &Ring, reg: &pollis_api::ingest::RegisteredIngestKey) -> bool {
    if reg.key_id != ring.version() {
        return false;
    }
    let ours = ring.relay_key(ring.version());
    let halves_differ = ours.as_ref().is_none_or(|k| k["public_key"] != reg.public_key.as_str() || k["signing_public"] != reg.signing_public.as_str());
    halves_differ || ring.newest_added_at() > (reg.head_generation, reg.head_epoch)
}

type CacheRow = (Vec<u8>, i64, i64, Option<i64>, Option<i64>);

fn read_cache(conn: &Connection, group_id: &str) -> Result<Option<Cached>> {
    let row: Option<CacheRow> = conn
        .query_row(
            "SELECT c.keyring, c.wrapped_generation, c.wrapped_epoch, o.generation, o.epoch \
             FROM ingest_key_cache c LEFT JOIN ingest_rotation_owed o ON o.group_id = c.group_id \
             WHERE c.group_id = ?1",
            rusqlite::params![group_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()?;
    let Some((bytes, wg, we, og, oe)) = row else {
        return Ok(None);
    };
    let registered: Option<(i64, i64, i64)> = conn
        .query_row(
            "SELECT key_id, generation, epoch FROM ingest_registered WHERE group_id = ?1",
            rusqlite::params![group_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(Some(Cached {
        ring: Ring::from_bytes(bytes)?,
        wrapped_at: (wg, we),
        rotation_owed: og.zip(oe),
        registered: registered.map(|(k, g, e)| (k, (g, e))),
    }))
}

/// Never shrinks the cached ring: a stale server row must not undo a rotation.
fn write_cache(conn: &Connection, group_id: &str, ring: &Ring, g: i64, e: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_key_cache (group_id, keyring, wrapped_generation, wrapped_epoch, updated_at) \
         VALUES (?1, ?2, ?3, ?4, datetime('now')) \
         ON CONFLICT(group_id) DO UPDATE SET keyring = excluded.keyring, \
             wrapped_generation = excluded.wrapped_generation, wrapped_epoch = excluded.wrapped_epoch, \
             updated_at = excluded.updated_at \
         WHERE length(excluded.keyring) >= length(ingest_key_cache.keyring)",
        rusqlite::params![group_id, ring.0.as_slice(), g, e],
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

fn set_registered(conn: &Connection, group_id: &str, key_id: i64, at: (i64, i64)) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_registered (group_id, key_id, generation, epoch) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(group_id) DO UPDATE SET key_id = excluded.key_id, generation = excluded.generation, epoch = excluded.epoch \
         WHERE excluded.key_id >= ingest_registered.key_id",
        rusqlite::params![group_id, key_id, at.0, at.1],
    )?;
    Ok(())
}

/// Mark a repair rotation owed, at most once per group per [`REPAIR_EVERY_MS`]. `true`: marked.
fn mark_repair(conn: &Connection, group_id: &str, now: i64) -> Result<bool> {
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
    set_rotation_owed(conn, group_id, Some(REPAIR))?;
    Ok(true)
}

/// The least time between two repair rotations of one group.
pub(crate) const REPAIR_EVERY_MS: i64 = 60 * 60 * 1000;

fn repair_allowed(last_ms: Option<i64>, now_ms: i64) -> bool {
    last_ms.is_none_or(|l| now_ms - l >= REPAIR_EVERY_MS || now_ms < l)
}

/// A repair: the ring's newest key is not the one registered for it, so it rotates whatever
/// epoch its newest key was added at.
const REPAIR: (i64, i64) = (i64::MAX, i64::MAX);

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

/// Tell the relay the ring's newest key, with a member ticket and a signature by every older
/// entry: the relay takes it (skipping any entry it missed) when it is the DS's newest
/// registered key and one signature is by an entry it pinned before. Cleared once the relay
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
    let sigs: Vec<serde_json::Value> = (1..id)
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
        ReportStep::Done => with_conn(state, |conn| set_relay_owed(conn, group_id, None)).await,
        ReportStep::Later(why) => Err(Error::Other(anyhow::anyhow!("relay key report: {why} ({status})"))),
    }
}

/// Read the ring and its registration from the DS again; a registration that is not the
/// ring's marks a repair, which is settled here.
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

async fn post_ring(
    state: &Arc<AppState>,
    group_id: &str,
    ring: &Ring,
    kek: &Kek,
    actor_id: &str,
    op: IngestKeystateOp,
) -> Result<bool> {
    let device_id = state
        .device_id
        .lock()
        .await
        .clone()
        .ok_or_else(|| Error::Other(anyhow::anyhow!("no device id for ingest keystate")))?;
    let (nonce, wrapped) = file_keys::seal(&kek.kek, &ring.0)?;
    let public = ring.public(ring.version()).ok_or_else(|| Error::Crypto("ingest key has no public half".into()))?;
    let signing = ring.signing_key(ring.version()).ok_or_else(|| Error::Crypto("ingest key has no signing half".into()))?;
    let body = pollis_api::ingest::UpsertIngestKeystateBody {
        group_id: group_id.to_string(),
        wrapped_keyring: b64(&wrapped),
        nonce: b64(&nonce),
        key_version: ring.version(),
        generation: kek.generation,
        epoch: kek.epoch,
        public_key: b64(&public),
        signing_public: Some(b64(&signing.verifying_key().to_bytes())),
        device_id,
        actor_id: Some(actor_id.to_string()),
        op,
    };
    let pollis_api::ingest::IngestKeystateUpserted::Ok { updated } =
        crate::commands::mls::ds_post_json(state, &body).await?;
    Ok(updated)
}

async fn read_keystate(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
) -> Result<Option<pollis_api::ingest::StoredIngestKeystate>> {
    let body = pollis_api::ingest::IngestKeystateBody { group_id: group_id.to_string(), user_id: Some(user_id.to_string()) };
    let resp: pollis_api::ingest::IngestKeystateResponse = crate::commands::mls::ds_post_json(state, &body).await?;
    Ok(resp.keystate)
}

/// Unwrap the DS's ring into the cache when this device is at its wrap epoch or kept that
/// epoch's KEK. `Ok(None)` otherwise, or when there is none.
async fn adopt_from_server(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<Option<Ring>> {
    let Some(ks) = read_keystate(state, group_id, user_id).await? else {
        return Ok(None);
    };
    let wrapped = crate::commands::ds_reads::decode_b64("ingest keystate wrap", &ks.wrapped_keyring)?;
    let nonce = crate::commands::ds_reads::decode_b64("ingest keystate nonce", &ks.nonce)?;
    with_conn(state, |conn| {
        let kek = match current_kek(conn, group_id) {
            Some(k) if (k.generation, k.epoch) == (ks.generation, ks.epoch) => k.kek,
            _ => match file_keys::kept_kek(conn, group_id, ks.generation, ks.epoch) {
                Some(k) => ingest_kek(&k),
                None => return Ok(None),
            },
        };
        let ring = Ring::from_bytes(file_keys::open(&kek, &nonce, &wrapped)?)?;
        if ring.version() != ks.key_version {
            return Err(Error::Crypto("ingest key ring length disagrees with key_version".into()));
        }
        // The newest entry as the member device that wrote it registered it on the DS. When it
        // is not this ring's entry (other halves, or a ring claiming a later epoch than the
        // DS's head then), the move cannot go on with it: rotate past it (at most hourly).
        if let Some(reg) = ks.newest_registered.as_ref() {
            if registration_mismatch(&ring, reg) && mark_repair(conn, group_id, chrono::Utc::now().timestamp_millis())? {
                crate::diag!("[ingest-keys] {group_id}: the newest key's registration is not the ring's; rotating past it");
            }
            set_registered(conn, group_id, reg.key_id, (reg.head_generation, reg.head_epoch))?;
        }
        write_cache(conn, group_id, &ring, ks.generation, ks.epoch)?;
        Ok(read_cache(conn, group_id)?.map(|c| c.ring))
    })
    .await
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
    if post_ring(state, group_id, &ring, &kek, user_id, IngestKeystateOp::Mint).await? {
        with_conn(state, |conn| {
            write_cache(conn, group_id, &ring, kek.generation, kek.epoch)?;
            set_registered(conn, group_id, 1, (kek.generation, kek.epoch))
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

async fn settle_owed_rotation(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    for _ in 0..3 {
        let Some(c) = cached(state, group_id).await? else {
            return Ok(());
        };
        let Some(owed) = c.rotation_owed else {
            return Ok(());
        };
        if c.newest_added_at() >= owed {
            return with_conn(state, |conn| set_rotation_owed(conn, group_id, None)).await;
        }
        let Some(kek) = with_conn(state, |conn| Ok(current_kek(conn, group_id))).await? else {
            return Ok(());
        };
        let rotated = c.ring.with_new_key(kek.generation, kek.epoch);
        if post_ring(state, group_id, &rotated, &kek, user_id, IngestKeystateOp::Rotate).await? {
            with_conn(state, |conn| {
                write_cache(conn, group_id, &rotated, kek.generation, kek.epoch)?;
                set_registered(conn, group_id, rotated.version(), (kek.generation, kek.epoch))?;
                set_rotation_owed(conn, group_id, None)?;
                set_relay_owed(conn, group_id, Some(rotated.version()))
            })
            .await?;
            if let Err(e) = notify_relay(state, group_id, user_id).await {
                crate::diag!("[ingest-keys] {group_id}: the relay has not heard of the rotation yet (will retry): {e}");
            }
            return Ok(());
        }
        if adopt_from_server(state, group_id, user_id).await?.is_none() {
            return Ok(());
        }
    }
    Ok(())
}

/// A committed member removal: rotate the group's ingest ring. The owed mark is recorded first,
/// whether or not the ring can be read now, so a failed or empty read is retried by the next
/// re-wrap; a group without a ring clears it there (its first key is minted after it).
pub async fn on_member_removed(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let marked = with_conn(state, |conn| match current_kek(conn, group_id) {
        Some(kek) => set_rotation_owed(conn, group_id, Some((kek.generation, kek.epoch))).map(|_| true),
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

/// Settle an owed rotation and re-wrap the cached ring when this device is past its wrap.
pub async fn maybe_rewrap(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let owed = with_conn(state, |conn| {
        let rotation: Option<i64> = conn
            .query_row("SELECT 1 FROM ingest_rotation_owed WHERE group_id = ?1", rusqlite::params![group_id], |r| r.get(0))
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
                let _ = with_conn(state, |conn| set_rotation_owed(conn, group_id, None)).await;
            }
            _ => {}
        }
    }
    if let Err(e) = settle_owed_rotation(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] owed rotation failed for {group_id} (will retry): {e}");
    }
    if let Err(e) = notify_relay(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] {group_id}: the relay has not heard of the rotation yet (will retry): {e}");
    }
    let staged = with_conn(state, |conn| {
        let Some(c) = read_cache(conn, group_id)? else {
            return Ok(None);
        };
        Ok(file_keys::rewrap_kek_if_behind(conn, group_id, c.wrapped_at)
            .map(|k| (c.ring, Kek { kek: ingest_kek(&k.kek), generation: k.generation, epoch: k.epoch })))
    })
    .await;
    let Ok(Some((ring, kek))) = staged else {
        return;
    };
    match post_ring(state, group_id, &ring, &kek, user_id, IngestKeystateOp::Rewrap).await {
        Ok(true) => {
            let _ = with_conn(state, |conn| write_cache(conn, group_id, &ring, kek.generation, kek.epoch)).await;
        }
        Ok(false) => {
            let _ = adopt_from_server(state, group_id, user_id).await;
        }
        Err(e) => crate::diag!("[ingest-keys] re-wrap failed for {group_id} (will retry): {e}"),
    }
}

/// Best-effort adopt right after a Welcome or external join.
pub async fn try_adopt(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if let Err(e) = ensure_ring(state, group_id, user_id, false).await {
        crate::diag!("[ingest-keys] adopt failed for {group_id} (will retry lazily): {e}");
    }
}

/// Ask for a repair: a record sealed to this ring's newest key does not open, so the key the
/// relay seals to is not this ring's. Rotating replaces it at the relay.
///
/// At most one per group per [`REPAIR_EVERY_MS`], so nothing the server sends can make this
/// device rotate again and again.
pub(crate) async fn request_repair(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let now = chrono::Utc::now().timestamp_millis();
    let allowed = with_conn(state, |conn| mark_repair(conn, group_id, now)).await.unwrap_or(false);
    if !allowed {
        crate::diag!("[ingest-keys] {group_id}: a repair rotation ran within the hour; not again yet");
        return;
    }
    if let Err(e) = settle_owed_rotation(state, group_id, user_id).await {
        crate::diag!("[ingest-keys] repair rotation failed for {group_id} (will retry): {e}");
    }
}

/// Test harness only: rotate as a misbehaving member would. `added_at`: what to write inside
/// the new entry instead of this device's epoch; `wrong_halves`: register public halves that
/// are not the entry's.
#[cfg(feature = "test-harness")]
pub async fn test_rotate_misbehaving(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    added_at: Option<(i64, i64)>,
    wrong_halves: bool,
) -> Result<()> {
    let ring = ensure_ring(state, group_id, user_id, false).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let kek = with_conn(state, |conn| Ok(current_kek(conn, group_id))).await?.ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let (g, e) = added_at.unwrap_or((kek.generation, kek.epoch));
    let rotated = ring.with_new_key(g, e);
    let shown = if wrong_halves { Ring::fresh(0, 0) } else { rotated.clone() };
    let device_id = state.device_id.lock().await.clone().ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let (nonce, wrapped) = file_keys::seal(&kek.kek, &rotated.0)?;
    let key = shown.relay_key(shown.version()).ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let body = pollis_api::ingest::UpsertIngestKeystateBody {
        group_id: group_id.to_string(),
        wrapped_keyring: b64(&wrapped),
        nonce: b64(&nonce),
        key_version: rotated.version(),
        generation: kek.generation,
        epoch: kek.epoch,
        public_key: key["public_key"].as_str().unwrap_or_default().to_string(),
        signing_public: key["signing_public"].as_str().map(str::to_string),
        device_id,
        actor_id: Some(user_id.to_string()),
        op: IngestKeystateOp::Rotate,
    };
    let pollis_api::ingest::IngestKeystateUpserted::Ok { updated } = crate::commands::mls::ds_post_json(state, &body).await?;
    if !updated {
        return Err(Error::Other(anyhow::anyhow!("misbehaving rotation not stored")));
    }
    with_conn(state, |conn| write_cache(conn, group_id, &rotated, kek.generation, kek.epoch)).await
}

/// Test harness only: record a removal's owed rotation without reading the ring, as a device
/// whose ring read failed would.
#[cfg(feature = "test-harness")]
pub async fn test_owe_rotation(state: &Arc<AppState>, group_id: &str) -> Result<()> {
    with_conn(state, |conn| match current_kek(conn, group_id) {
        Some(kek) => set_rotation_owed(conn, group_id, Some((kek.generation, kek.epoch))),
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
    fn a_rotation_report_counts_only_when_the_relay_names_the_id_reported() {
        assert_eq!(report_step(3, 200, "", Some(3)), ReportStep::Done);
        assert!(matches!(report_step(3, 200, "", Some(2)), ReportStep::Later(_)));
        assert!(matches!(report_step(3, 200, "", None), ReportStep::Later(_)));
        for (status, code) in [(409, "key_behind"), (409, "key_mismatch"), (409, "key_unregistered"), (403, "bad_signature"), (503, "")] {
            assert!(matches!(report_step(3, status, code, Some(1)), ReportStep::Later(_)), "{code}");
        }
    }

    #[test]
    fn a_ring_entry_is_trusted_no_later_than_the_ds_head_at_its_registration() {
        // A member wrote (MAX, MAX) into its entry: the DS's head at registration bounds it.
        assert_eq!(trusted_added_at((i64::MAX, i64::MAX), 2, Some((2, (0, 5)))), (0, 5));
        assert_eq!(trusted_added_at((0, 3), 2, Some((2, (0, 5)))), (0, 3));
        // A registration of another entry says nothing about this one.
        assert_eq!(trusted_added_at((0, 9), 2, Some((1, (0, 5)))), (0, 9));
        let ring = Ring::fresh(0, 3);
        let k = ring.relay_key(1).unwrap();
        let reg = |pk: &str, sp: &str, head: (i64, i64)| pollis_api::ingest::RegisteredIngestKey {
            key_id: 1,
            public_key: pk.into(),
            signing_public: sp.into(),
            head_generation: head.0,
            head_epoch: head.1,
        };
        let (pk, sp) = (k["public_key"].as_str().unwrap(), k["signing_public"].as_str().unwrap());
        assert!(!registration_mismatch(&ring, &reg(pk, sp, (0, 3))));
        assert!(registration_mismatch(&ring, &reg(pk, sp, (0, 2))), "the ring claims a later epoch than the DS's head");
        assert!(registration_mismatch(&ring, &reg("AAAA", sp, (0, 3))), "other public key");
        assert!(registration_mismatch(&ring, &reg(pk, "AAAA", (0, 3))), "other signing key");
    }

    #[test]
    fn repairs_are_at_most_hourly() {
        assert!(repair_allowed(None, 1_000));
        assert!(!repair_allowed(Some(1_000), 1_000 + REPAIR_EVERY_MS - 1));
        assert!(repair_allowed(Some(1_000), 1_000 + REPAIR_EVERY_MS));
    }

    #[test]
    fn a_rotation_appends_a_fresh_key_pair_and_keeps_the_old_ones() {
        let ring = Ring::fresh(0, 3);
        let rotated = ring.with_new_key(0, 7);
        assert_eq!(rotated.version(), 2);
        assert_eq!(rotated.secret(1).unwrap().as_slice(), ring.secret(1).unwrap().as_slice());
        assert_ne!(rotated.public(2), rotated.public(1));
        assert_eq!(rotated.public(1).unwrap().len(), INGEST_PUBLIC_KEY_LEN);
        assert_eq!(rotated.newest_added_at(), (0, 7));
        assert!(rotated.secret(3).is_none() && rotated.secret(0).is_none());
    }

    #[test]
    fn the_ingest_kek_is_not_the_file_kek() {
        assert_ne!(ingest_kek(&[1u8; 32]).as_slice(), &[1u8; 32]);
        assert_ne!(ingest_kek(&[1u8; 32]).as_slice(), ingest_kek(&[2u8; 32]).as_slice());
    }

    #[test]
    fn a_ring_of_the_wrong_length_is_rejected() {
        assert!(Ring::from_bytes(vec![0u8; INGEST_RING_ENTRY_LEN + 1]).is_err());
        assert!(Ring::from_bytes(Vec::new()).is_err());
    }
}
