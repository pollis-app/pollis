//! Pinned messages (#99) — pin, unpin, list, and the pin-key lifecycle.
//!
//! (Not `pin`: `commands::pin` is the device-unlock PIN.)
//! Pin content is sealed once under a per-conversation `Kpin`; only its wrap rotates with the epoch.
//! Mints are insert-only on the DS, so devices can never fork `Kpin`.

use std::sync::Arc;

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit};
use crate::util::b64;
use rand::rngs::OsRng;
use rand::RngCore;
use openmls_traits::OpenMlsProvider;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::state::AppState;

use super::link_preview::wire::{self, LinkPreview};

use super::mls::generation::local_generation;
use super::mls::provider::{load_stored_group, GroupHead, StoredGroup};
use super::mls::PollisProvider;

/// Exporter label for the pin KEK. The exporter secret itself changes every
/// epoch, so the wrap is epoch-bound without an explicit context.
const PIN_KEK_EXPORT_LABEL: &str = "pollis-pin-kek";

const NONCE_LEN: usize = 12;
const KPIN_LEN: usize = 32;

/// One decrypted pin, ready for the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinnedMessage {
    pub id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub pinned_by: String,
    pub pinned_at: String,
    /// The pinned message's content at pin time, in the `message` table's content shape.
    pub content: String,
    pub sender_id: String,
    /// Resolved from the local `user_cache` when this device knows the name.
    pub sender_username: Option<String>,
    /// #2085: the sender's display name when this device knows one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_display_name: Option<String>,
    pub sent_at: String,
    /// #2127: the sender's link preview, re-checked against `content`; the renderers draw it as
    /// they do in the timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_preview: Option<LinkPreview>,
    /// #2430: who wrote it on another platform, for an imported or forwarded message: the pin
    /// shows that author, as the message does. This device's current copy of the message wins
    /// (so the pin follows whatever the message shows), else the origin sealed at pin time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::commands::messages::MessageOrigin>,
}

/// The sealed snapshot; ids sit inside the ciphertext so a server reshuffle shows as a mismatch.
#[derive(Debug, Serialize, Deserialize)]
struct PinSnapshot {
    v: u8,
    message_id: String,
    conversation_id: String,
    sender_id: String,
    sent_at: String,
    content: String,
    /// #2127: the message's stored preview JSON at pin time (`message.link_preview`'s shape).
    /// Absent in pins sealed before it existed; older readers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link_preview: Option<String>,
    /// #2430: the message's origin JSON at pin time (`message.forward_origin`'s shape), for an
    /// imported or forwarded message. Absent otherwise and in pins sealed before it; older
    /// readers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
}

/// The origin a pin shows (#2430): this device's copy of the message, when it holds one, so the
/// pin names whoever the message itself names; else the origin sealed with the pin. Validated
/// like every stored origin; an invalid one is no origin.
fn pin_origin(conn: &Connection, snapshot: &PinSnapshot) -> Option<crate::commands::messages::MessageOrigin> {
    let current: Option<Option<String>> = conn
        .query_row(
            "SELECT forward_origin FROM message \
             WHERE id = ?1 AND conversation_id = ?2 AND deleted_at IS NULL",
            rusqlite::params![snapshot.message_id, snapshot.conversation_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .ok()
        .flatten();
    let json = match current {
        Some(row) => row,
        None => snapshot.origin.clone(),
    }?;
    let mut origin = crate::commands::messages::MessageOrigin::from_json(json.as_bytes())?;
    // A moved group's message (#1180) names its author as they are now in the Discord server.
    if origin.author_name != crate::commands::discord_move::ingest::DELETED_USER {
        if let Ok(Some(p)) =
            crate::commands::discord_move::profiles::in_conversation(conn, &snapshot.conversation_id, &origin.author_id)
        {
            origin.author_name = p.name;
        }
    }
    Some(origin)
}

/// The preview a pin shows: the sealed one, else (a pin sealed before #2127) this device's copy
/// of the message, while its text is still what was pinned. Either way re-checked against the
/// pinned text, so a preview never names a link the body does not hold.
fn pin_link_preview(conn: &Connection, snapshot: &PinSnapshot) -> Option<LinkPreview> {
    let json = match &snapshot.link_preview {
        Some(json) => Some(json.clone()),
        None => conn
            .query_row(
                "SELECT link_preview FROM message \
                 WHERE id = ?1 AND conversation_id = ?2 AND content = ?3 \
                   AND deleted_at IS NULL",
                rusqlite::params![snapshot.message_id, snapshot.conversation_id, snapshot.content],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten(),
    }?;
    wire::from_stored(&json, &snapshot.content)
}

fn seal(key: &[u8], plaintext: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new(GenericArray::from_slice(key));
    let ct = cipher
        .encrypt(GenericArray::from_slice(&nonce), plaintext)
        .map_err(|e| Error::Crypto(format!("pin seal: {e}")))?;
    Ok((nonce.to_vec(), ct))
}

fn open(key: &[u8], nonce: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    if nonce.len() != NONCE_LEN {
        return Err(Error::Crypto(format!(
            "pin nonce has wrong length: {} (expected {NONCE_LEN})",
            nonce.len()
        )));
    }
    let cipher = Aes256Gcm::new(GenericArray::from_slice(key));
    cipher
        .decrypt(GenericArray::from_slice(nonce), ciphertext)
        .map_err(|e| Error::Crypto(format!("pin open: {e}")))
}

/// The KEK from a group's current exporter, with the `(generation, epoch)` that produced it.
pub(crate) struct PinKek {
    kek: Zeroizing<Vec<u8>>,
    generation: i64,
    epoch: i64,
}

/// The current [`PinKek`], or `None` when no local MLS group exists.
///
/// Pure sync — call inside a `local_db` guard scope; nothing here may cross
/// an await (`PollisProvider` wraps a `!Send` connection).
fn current_pin_kek(conn: &Connection, mls_conversation_id: &str) -> Option<PinKek> {
    let generation = local_generation(conn, mls_conversation_id);
    let StoredGroup::Loaded(group) = load_stored_group(conn, mls_conversation_id) else {
        return None;
    };
    let provider = PollisProvider::new(conn);
    let epoch = group.epoch().as_u64() as i64;
    let kek = group
        .export_secret(provider.crypto(), PIN_KEK_EXPORT_LABEL, &[], KPIN_LEN)
        .ok()?;
    Some(PinKek {
        kek: Zeroizing::new(kek),
        generation,
        epoch,
    })
}

/// The KEK to re-wrap a cached `Kpin` under when this device's group is past `wrapped`, the
/// position of the wrap it knows; `None` when it is not, or the group does not load.
///
/// The head is compared first (#2158), so a current wrap costs no group load or export. The
/// group is then loaded and the KEK derived and labelled in the same `local_db` guard (the
/// caller's), with the LOADED group's position, never the head's.
pub(crate) fn rewrap_kek_if_behind(
    conn: &Connection,
    mls_conversation_id: &str,
    wrapped: (i64, i64),
) -> Option<PinKek> {
    GroupHead::derive_if_past(
        conn,
        mls_conversation_id,
        wrapped,
        || current_pin_kek(conn, mls_conversation_id),
        PinKek::position,
    )
}

impl PinKek {
    /// The `(generation, epoch)` this KEK was derived at.
    pub(crate) fn position(&self) -> (i64, i64) {
        (self.generation, self.epoch)
    }
}

fn read_cache(conn: &Connection, mls_conversation_id: &str) -> Result<Option<(Vec<u8>, i64, i64)>> {
    conn.query_row(
        "SELECT kpin, wrapped_generation, wrapped_epoch FROM pin_key_cache \
         WHERE conversation_id = ?1",
        rusqlite::params![mls_conversation_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
    .map_err(|e| Error::Other(anyhow::anyhow!("pin key cache read: {e}")))
}

fn write_cache(
    conn: &Connection,
    mls_conversation_id: &str,
    kpin: &[u8],
    generation: i64,
    epoch: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO pin_key_cache \
             (conversation_id, kpin, wrapped_generation, wrapped_epoch, updated_at) \
         VALUES (?1, ?2, ?3, ?4, datetime('now')) \
         ON CONFLICT(conversation_id) DO UPDATE SET \
             kpin = excluded.kpin, \
             wrapped_generation = excluded.wrapped_generation, \
             wrapped_epoch = excluded.wrapped_epoch, \
             updated_at = excluded.updated_at",
        rusqlite::params![mls_conversation_id, kpin, generation, epoch],
    )
    .map_err(|e| Error::Other(anyhow::anyhow!("pin key cache write: {e}")))?;
    Ok(())
}

/// Wrap `kpin` under `kek.kek` and post it at `kek`'s `(generation, epoch)`.
/// Returns the DS's `updated` answer.
async fn post_keystate(
    state: &Arc<AppState>,
    mls_conversation_id: &str,
    kpin: &[u8],
    kek: &PinKek,
    actor_id: &str,
    mint: bool,
) -> Result<bool> {
    let device_id = {
        let guard = state.device_id.lock().await;
        guard
            .clone()
            .ok_or_else(|| Error::Other(anyhow::anyhow!("no device id for pin keystate")))?
    };
    let (nonce, wrapped) = seal(&kek.kek, kpin)?;
    let body = pollis_api::pins::UpsertPinKeystateBody {
        conversation_id: mls_conversation_id.to_string(),
        wrapped_kpin: b64(&wrapped),
        nonce: b64(&nonce),
        generation: kek.generation,
        epoch: kek.epoch,
        device_id,
        actor_id: Some(actor_id.to_string()),
        mint,
    };
    let resp: pollis_api::pins::PinKeystateUpserted =
        super::mls::ds_post_json(state, &body).await?;
    let pollis_api::pins::PinKeystateUpserted::Ok { updated } = resp;
    Ok(updated)
}

/// Get this conversation's `Kpin`: from the local cache, by unwrapping the
/// server's wrap, or — when `mint_if_absent` and no keystate exists — by
/// minting a fresh key (insert-only on the DS, so a lost race adopts the
/// winner's key instead of forking).
///
/// `Ok(None)`: the wrap is at another epoch and nothing is cached; heals on a member's re-wrap.
async fn ensure_kpin(
    state: &Arc<AppState>,
    mls_conversation_id: &str,
    user_id: &str,
    mint_if_absent: bool,
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    // Cache hit — the common case.
    {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
        if let Some((kpin, _, _)) = read_cache(db.conn(), mls_conversation_id)? {
            return Ok(Some(Zeroizing::new(kpin)));
        }
    }

    let resp = super::ds_reads::read_pin_keystate(state, mls_conversation_id, user_id).await?;
    match resp.keystate {
        Some(ks) => {
            let wrapped = super::ds_reads::decode_b64("pin keystate wrap", &ks.wrapped_kpin)?;
            let nonce = super::ds_reads::decode_b64("pin keystate nonce", &ks.nonce)?;
            let guard = state.local_db.lock().await;
            let db = guard
                .as_ref()
                .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
            let Some(kek) = current_pin_kek(db.conn(), mls_conversation_id) else {
                return Ok(None);
            };
            if ks.generation != kek.generation || ks.epoch != kek.epoch {
                // Wrap from another epoch: no exporter can open it; a member's re-wrap heals this.
                return Ok(None);
            }
            let kpin = open(&kek.kek, &nonce, &wrapped)?;
            if kpin.len() != KPIN_LEN {
                return Err(Error::Crypto("unwrapped Kpin has wrong length".into()));
            }
            write_cache(db.conn(), mls_conversation_id, &kpin, kek.generation, kek.epoch)?;
            Ok(Some(Zeroizing::new(kpin)))
        }
        None if mint_if_absent => {
            let mut kpin = Zeroizing::new(vec![0u8; KPIN_LEN]);
            OsRng.fill_bytes(kpin.as_mut());
            let kek = {
                let guard = state.local_db.lock().await;
                let db = guard
                    .as_ref()
                    .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
                match current_pin_kek(db.conn(), mls_conversation_id) {
                    Some(t) => t,
                    None => return Ok(None),
                }
            };
            let won = post_keystate(state, mls_conversation_id, &kpin, &kek, user_id, true).await?;
            if won {
                let guard = state.local_db.lock().await;
                let db = guard
                    .as_ref()
                    .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
                write_cache(db.conn(), mls_conversation_id, &kpin, kek.generation, kek.epoch)?;
                return Ok(Some(kpin));
            }
            // Lost the mint race: a row landed between our read and our
            // insert. Adopt the winner's key — one refetch, no second mint.
            let resp =
                super::ds_reads::read_pin_keystate(state, mls_conversation_id, user_id).await?;
            let Some(ks) = resp.keystate else {
                return Ok(None);
            };
            let wrapped = super::ds_reads::decode_b64("pin keystate wrap", &ks.wrapped_kpin)?;
            let nonce = super::ds_reads::decode_b64("pin keystate nonce", &ks.nonce)?;
            let guard = state.local_db.lock().await;
            let db = guard
                .as_ref()
                .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
            let Some(kek) = current_pin_kek(db.conn(), mls_conversation_id) else {
                return Ok(None);
            };
            if ks.generation != kek.generation || ks.epoch != kek.epoch {
                return Ok(None);
            }
            let kpin = open(&kek.kek, &nonce, &wrapped)?;
            if kpin.len() != KPIN_LEN {
                return Err(Error::Crypto("unwrapped Kpin has wrong length".into()));
            }
            write_cache(db.conn(), mls_conversation_id, &kpin, kek.generation, kek.epoch)?;
            Ok(Some(Zeroizing::new(kpin)))
        }
        None => Ok(None),
    }
}

/// Re-wrap the cached `Kpin` under the current exporter if this device is behind.
///
/// Steady state is one local SELECT. Best-effort; the next pass retries.
pub async fn maybe_rewrap_pin_key(state: &Arc<AppState>, mls_conversation_id: &str) {
    let staged: Option<(Zeroizing<Vec<u8>>, PinKek)> = {
        let guard = state.local_db.lock().await;
        let Some(db) = guard.as_ref() else {
            return;
        };
        let cached = match read_cache(db.conn(), mls_conversation_id) {
            Ok(c) => c,
            Err(e) => {
                crate::diag!("[pins] key cache read failed for {mls_conversation_id}: {e}");
                return;
            }
        };
        let Some((kpin, wrapped_generation, wrapped_epoch)) = cached else {
            return;
        };
        let kek = rewrap_kek_if_behind(db.conn(), mls_conversation_id, (wrapped_generation, wrapped_epoch));
        kek.map(|kek| (Zeroizing::new(kpin), kek))
    };
    let Some((kpin, kek)) = staged else {
        return;
    };

    let user_id = match super::mls::current_user_id(state).await {
        Ok(u) => u,
        Err(_) => return,
    };
    match post_keystate(state, mls_conversation_id, &kpin, &kek, &user_id, false).await {
        // `updated == false` means somebody newer-or-equal already covered
        // this epoch — either way the server is current, so stop retrying.
        Ok(_) => {
            let guard = state.local_db.lock().await;
            let Some(db) = guard.as_ref() else {
                return;
            };
            if let Err(e) =
                conn_update_markers(db.conn(), mls_conversation_id, kek.generation, kek.epoch)
            {
                crate::diag!("[pins] cache marker update failed for {mls_conversation_id}: {e}");
            }
        }
        Err(e) => {
            crate::diag!("[pins] re-wrap failed for {mls_conversation_id} (will retry on the next pass): {e}");
        }
    }
}

fn conn_update_markers(
    conn: &Connection,
    mls_conversation_id: &str,
    generation: i64,
    epoch: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE pin_key_cache SET wrapped_generation = ?2, wrapped_epoch = ?3, \
             updated_at = datetime('now') \
         WHERE conversation_id = ?1",
        rusqlite::params![mls_conversation_id, generation, epoch],
    )
    .map_err(|e| Error::Other(anyhow::anyhow!("pin key cache marker update: {e}")))?;
    Ok(())
}

/// Best-effort adopt of the pin key right after a Welcome or external join, when the wrap likely matches.
pub async fn try_adopt_pin_key(state: &Arc<AppState>, mls_conversation_id: &str) {
    let user_id = match super::mls::current_user_id(state).await {
        Ok(u) => u,
        Err(_) => return,
    };
    match ensure_kpin(state, mls_conversation_id, &user_id, false).await {
        Ok(Some(_)) => {}
        Ok(None) => {}
        Err(e) => {
            crate::diag!("[pins] pin-key adopt failed for {mls_conversation_id} (will retry lazily): {e}");
        }
    }
}

/// Mint the pin key at group creation. Best-effort: the first pin mints otherwise.
pub async fn mint_pin_key_for_new_group(state: &Arc<AppState>, conversation_id: &str) {
    let user_id = match super::mls::current_user_id(state).await {
        Ok(u) => u,
        Err(_) => return,
    };
    if let Err(e) = ensure_kpin(state, conversation_id, &user_id, true).await {
        crate::diag!("[pins] create-time key mint failed for {conversation_id} (first pin will mint): {e}");
    }
}

/// Pin a message: seal a snapshot under `Kpin` and store it via the DS. Idempotent.
pub async fn pin_message(
    conversation_id: String,
    message_id: String,
    user_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    pin_message_for(conversation_id, message_id, user_id, None, state).await
}

/// [`pin_message`], for a Discord pin (#1180) when `ingest_pin_id` names it: the DS pins only
/// while that pin is still unapplied.
pub(crate) async fn pin_message_for(
    conversation_id: String,
    message_id: String,
    user_id: String,
    ingest_pin_id: Option<String>,
    state: &Arc<AppState>,
) -> Result<()> {
    // The group from the memo (#2141), not a catch-up read: `/v1/pins/pin` checks membership.
    let mls_id = super::ds_reads::mls_group_of(state, &conversation_id).await?;

    // The snapshot comes from this device's own decrypted copy — a message
    // this device cannot read is a message it cannot pin.
    let (content, sender_id, sent_at, link_preview, origin): (String, String, String, Option<String>, Option<String>) = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;
        db.conn()
            .query_row(
                "SELECT content, sender_id, sent_at, link_preview, forward_origin FROM message \
                 WHERE id = ?1 AND conversation_id = ?2 AND deleted_at IS NULL \
                   AND content IS NOT NULL",
                rusqlite::params![message_id, conversation_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()
            .map_err(|e| Error::Other(anyhow::anyhow!("pin snapshot lookup: {e}")))?
            .ok_or_else(|| crate::error::Error::UserDetail(crate::error::UserError::PinUnavailable, "message not available to pin".into()))?
    };

    let kpin = ensure_kpin(state, &mls_id, &user_id, true)
        .await?
        .ok_or_else(|| {
            Error::Other(anyhow::anyhow!(
                "pin key not yet available on this device — try again after the \
                 conversation syncs"
            ))
        })?;

    let snapshot = PinSnapshot {
        v: 1,
        message_id: message_id.clone(),
        conversation_id: conversation_id.clone(),
        sender_id,
        sent_at,
        content,
        link_preview,
        origin,
    };
    let json = serde_json::to_vec(&snapshot)
        .map_err(|e| Error::Other(anyhow::anyhow!("serialize pin snapshot: {e}")))?;
    // Same size-bucket padding messages use, so a pin's length does not count
    // its words for the server.
    let padded = super::messages::framing::pad(&json);
    let (nonce, ct) = seal(&kpin, &padded)?;

    let body = pollis_api::pins::PinMessageBody {
        id: ulid::Ulid::new().to_string(),
        conversation_id,
        message_id,
        pinned_by: Some(user_id),
        encrypted_content: b64(&ct),
        nonce: b64(&nonce),
        ingest_pin_id,
    };
    super::mls::ds_post_ok(state, &body).await
}

/// Remove a pin. Any current member may unpin; unpinning something already
/// unpinned is a no-op.
pub async fn unpin_message(
    conversation_id: String,
    message_id: String,
    user_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    unpin_message_for(conversation_id, message_id, user_id, None, state).await
}

/// [`unpin_message`], for a Discord unpin (#1180), as [`pin_message_for`].
pub(crate) async fn unpin_message_for(
    conversation_id: String,
    message_id: String,
    user_id: String,
    ingest_pin_id: Option<String>,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::pins::UnpinMessageBody {
        conversation_id,
        message_id,
        actor_id: Some(user_id),
        ingest_pin_id,
    };
    super::mls::ds_post_ok(state, &body).await
}

/// One conversation's pins, newest first, decrypted.
///
/// Snapshots that fail to open, or name a different message or conversation, are skipped.
pub async fn list_pinned_messages(
    conversation_id: String,
    user_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<PinnedMessage>> {
    let resp = super::ds_reads::read_pins(state, &conversation_id, &user_id).await?;
    if resp.pins.is_empty() {
        return Ok(Vec::new());
    }

    // The group from the memo (#2141): `read_pins` above already checked membership.
    let mls_id = super::ds_reads::mls_group_of(state, &conversation_id).await?;
    let kpin = ensure_kpin(state, &mls_id, &user_id, false)
        .await?
        .ok_or_else(|| {
            Error::Other(anyhow::anyhow!(
                "pin key not yet available on this device — pins will appear \
                 after another member syncs"
            ))
        })?;

    let guard = state.local_db.lock().await;
    let db = guard
        .as_ref()
        .ok_or_else(|| Error::User(crate::error::UserError::NotSignedIn))?;

    let mut out = Vec::with_capacity(resp.pins.len());
    for pin in resp.pins {
        let ct = super::ds_reads::decode_b64("pin content", &pin.encrypted_content)?;
        let nonce = super::ds_reads::decode_b64("pin nonce", &pin.nonce)?;
        let padded = match open(&kpin, &nonce, &ct) {
            Ok(p) => p,
            Err(e) => {
                crate::diag!("[pins] undecryptable pin {} skipped: {e}", pin.id);
                continue;
            }
        };
        let json = super::messages::framing::strip(&padded);
        let snapshot: PinSnapshot = match serde_json::from_slice(&json) {
            Ok(s) => s,
            Err(e) => {
                crate::diag!("[pins] unparseable pin {} skipped: {e}", pin.id);
                continue;
            }
        };
        if snapshot.message_id != pin.message_id || snapshot.conversation_id != conversation_id {
            crate::diag!(
                "[pins] pin {} names a different message/conversation inside its \
                 ciphertext — skipped (possible row splice)",
                pin.id
            );
            continue;
        }
        let sender = crate::commands::user_cache::cached_one(db.conn(), &snapshot.sender_id);
        let sender_username = sender.as_ref().map(|n| n.username.clone());
        let sender_display_name = sender.and_then(|n| n.display_name);
        let link_preview = pin_link_preview(db.conn(), &snapshot);
        let origin = pin_origin(db.conn(), &snapshot);
        out.push(PinnedMessage {
            id: pin.id,
            conversation_id: pin.conversation_id,
            message_id: pin.message_id,
            pinned_by: pin.pinned_by,
            pinned_at: pin.pinned_at,
            content: snapshot.content,
            sender_id: snapshot.sender_id,
            sender_username,
            sender_display_name,
            sent_at: snapshot.sent_at,
            link_preview,
            origin,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8; 32] = b"0123456789abcdef0123456789abcdef";

    /// Ids are long so the plaintext-search test is a real leak detector.
    fn snapshot() -> PinSnapshot {
        PinSnapshot {
            v: 1,
            message_id: "msg-01M2PINNEDSNAPSHOT".into(),
            conversation_id: "conv-01M2PINNEDSNAPSHOT".into(),
            sender_id: "user-01M2PINNEDSNAPSHOT".into(),
            sent_at: "2026-01-01T00:00:00Z".into(),
            content: "the pinned words".into(),
            link_preview: None,
            origin: None,
        }
    }

    const ORIGIN_JSON: &str =
        r#"{"source":"discord","author_id":"1","author_name":"Ash","message_id":"9","sent_at":1764000000000}"#;

    fn conn_with_origin(origin: Option<&str>) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE message (id TEXT, conversation_id TEXT, deleted_at TEXT, forward_origin TEXT)")
            .unwrap();
        if let Some(origin) = origin {
            conn.execute(
                "INSERT INTO message VALUES (?1, ?2, NULL, ?3)",
                rusqlite::params!["msg-01M2PINNEDSNAPSHOT", "conv-01M2PINNEDSNAPSHOT", origin],
            )
            .unwrap();
        }
        conn
    }

    /// #2430: the pin names whoever the message names: this device's copy when it has one,
    /// else the origin sealed with the pin; an invalid origin is none.
    #[test]
    fn a_pin_takes_the_message_s_origin_else_the_sealed_one() {
        let sealed = PinSnapshot { origin: Some(ORIGIN_JSON.into()), ..snapshot() };
        let none = conn_with_origin(None);
        assert_eq!(pin_origin(&none, &sealed).map(|o| o.author_name), Some("Ash".to_string()), "no local copy");
        let relabelled = ORIGIN_JSON.replace("Ash", "Ash K");
        assert_eq!(
            pin_origin(&conn_with_origin(Some(&relabelled)), &sealed).map(|o| o.author_name),
            Some("Ash K".to_string()),
            "the message's current origin wins"
        );
        let bad = PinSnapshot { origin: Some(r#"{"source":"irc"}"#.into()), ..snapshot() };
        assert!(pin_origin(&none, &bad).is_none());
        // Older readers ignore the field; a snapshot without it serializes without it.
        let back: PinSnapshot = serde_json::from_str(&serde_json::to_string(&sealed).unwrap()).unwrap();
        assert_eq!(back.origin.as_deref(), Some(ORIGIN_JSON));
        assert!(!serde_json::to_string(&snapshot()).unwrap().contains("origin"));
    }

    const PREVIEW_JSON: &str = r#"{"url":"https://example.com/page","title":"Example page"}"#;

    fn conn_with_message(content: &str, preview: Option<&str>) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE message (id TEXT, conversation_id TEXT, content TEXT, \
             deleted_at TEXT, link_preview TEXT)",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message VALUES (?1, ?2, ?3, NULL, ?4)",
            rusqlite::params!["msg-01M2PINNEDSNAPSHOT", "conv-01M2PINNEDSNAPSHOT", content, preview],
        )
        .unwrap();
        conn
    }

    fn linked() -> PinSnapshot {
        PinSnapshot {
            content: "see https://example.com/page".into(),
            ..snapshot()
        }
    }

    /// #2127: a pin carries the message's preview, re-checked against the pinned text.
    #[test]
    fn a_sealed_preview_comes_back_with_the_pin() {
        let snap = PinSnapshot {
            link_preview: Some(PREVIEW_JSON.into()),
            ..linked()
        };
        let conn = conn_with_message("unrelated", None);
        let preview = pin_link_preview(&conn, &snap).expect("preview");
        assert_eq!(preview.url, "https://example.com/page");
        assert_eq!(preview.title, "Example page");
    }

    /// A sealed preview naming a link the pinned text does not hold is never shown.
    #[test]
    fn a_preview_for_a_link_not_in_the_pin_is_dropped() {
        let snap = PinSnapshot {
            link_preview: Some(PREVIEW_JSON.into()),
            ..snapshot()
        };
        let conn = conn_with_message("unrelated", None);
        assert!(pin_link_preview(&conn, &snap).is_none());
    }

    /// A pin sealed before #2127 shows this device's preview while the text still matches.
    #[test]
    fn an_older_pin_uses_the_local_preview_of_the_same_text() {
        let snap = linked();
        let conn = conn_with_message(&snap.content, Some(PREVIEW_JSON));
        assert!(pin_link_preview(&conn, &snap).is_some());
        let edited = conn_with_message("edited, see https://example.com/page", Some(PREVIEW_JSON));
        assert!(pin_link_preview(&edited, &snap).is_none());
    }

    /// Older readers parse a snapshot with a preview; newer ones parse one without.
    #[test]
    fn the_preview_field_is_additive() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OldSnapshot {
            v: u8,
            message_id: String,
            conversation_id: String,
            sender_id: String,
            sent_at: String,
            content: String,
        }
        let with = PinSnapshot {
            link_preview: Some(PREVIEW_JSON.into()),
            ..linked()
        };
        let json = serde_json::to_vec(&with).unwrap();
        assert!(serde_json::from_slice::<OldSnapshot>(&json).is_ok());
        let without = serde_json::to_vec(&snapshot()).unwrap();
        assert!(!String::from_utf8_lossy(&without).contains("link_preview"));
        let back: PinSnapshot = serde_json::from_slice(&without).unwrap();
        assert!(back.link_preview.is_none());
    }

    #[test]
    fn a_sealed_snapshot_opens_back_to_itself() {
        let snap = snapshot();
        let json = serde_json::to_vec(&snap).unwrap();
        let padded = crate::commands::messages::framing::pad(&json);
        let (nonce, ct) = seal(KEY, &padded).unwrap();
        let opened = open(KEY, &nonce, &ct).unwrap();
        let stripped = crate::commands::messages::framing::strip(&opened);
        let back: PinSnapshot = serde_json::from_slice(&stripped).unwrap();
        assert_eq!(back.content, snap.content);
        assert_eq!(back.message_id, snap.message_id);
        assert_eq!(back.conversation_id, snap.conversation_id);
        assert_eq!(back.sender_id, snap.sender_id);
    }

    /// What the DS stores must not carry the pin's words or ids.
    ///
    /// Every needle must be long enough that finding one is evidence, not coincidence.
    #[test]
    fn the_stored_bytes_do_not_contain_the_plaintext() {
        let snap = snapshot();
        let json = serde_json::to_vec(&snap).unwrap();
        let padded = crate::commands::messages::framing::pad(&json);
        let (_, ct) = seal(KEY, &padded).unwrap();
        for needle in [
            snap.content.as_bytes(),
            snap.message_id.as_bytes(),
            snap.conversation_id.as_bytes(),
            snap.sender_id.as_bytes(),
            b"message_id".as_slice(),
        ] {
            assert!(
                needle.len() >= 8,
                "a needle shorter than 8 bytes cannot distinguish a leak from a \
                 coincidence: {:?}",
                String::from_utf8_lossy(needle)
            );
            assert!(
                !ct.windows(needle.len()).any(|w| w == needle),
                "plaintext leaked into the stored pin bytes: {:?}",
                String::from_utf8_lossy(needle)
            );
        }
    }

    #[test]
    fn a_wrong_key_cannot_open_a_pin() {
        let (nonce, ct) = seal(KEY, b"snapshot").unwrap();
        let other = b"ffffffffffffffffffffffffffffffff";
        assert!(open(other, &nonce, &ct).is_err());
    }

    #[test]
    fn a_tampered_pin_is_rejected() {
        let (nonce, mut ct) = seal(KEY, b"snapshot").unwrap();
        ct[0] ^= 1;
        assert!(open(KEY, &nonce, &ct).is_err());
    }

    /// Two pins of identical content produce different bytes — fresh nonce
    /// every seal, and no equality oracle for the server.
    #[test]
    fn two_seals_of_the_same_content_differ() {
        let (n1, c1) = seal(KEY, b"same").unwrap();
        let (n2, c2) = seal(KEY, b"same").unwrap();
        assert_ne!(n1, n2);
        assert_ne!(c1, c2);
    }

    /// Padding puts short pins in one bucket, so pin length does not count
    /// words for the server.
    #[test]
    fn short_pins_share_a_size_bucket() {
        let a = crate::commands::messages::framing::pad(b"hi");
        let b = crate::commands::messages::framing::pad(b"a somewhat longer pin body");
        assert_eq!(a.len(), b.len());
    }

    /// The wrap-format round trip the keystate row depends on: KEK wraps the
    /// 32-byte Kpin, and the wrapped blob stays small enough for the DS bound.
    #[test]
    fn kpin_wrap_round_trips_and_stays_small() {
        let mut kpin = [0u8; KPIN_LEN];
        OsRng.fill_bytes(&mut kpin);
        let (nonce, wrapped) = seal(KEY, &kpin).unwrap();
        assert!(wrapped.len() <= 64, "wrap unexpectedly large: {}", wrapped.len());
        assert_eq!(open(KEY, &nonce, &wrapped).unwrap(), kpin);
    }
}
