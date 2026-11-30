//! PIN-wrapped per-user key storage.
//!
//! The 4-digit PIN is a *local unlock* factor, not a server credential.
//! Entropy is ~13 bits, so on-disk material is protected by Argon2id
//! (memory-hard, tuned ~250ms/op) + XChaCha20-Poly1305.
//! `pin_meta` holds KDF params, salt, verifier and attempt counter; both wrapped keys reuse its
//! KEK (one Argon2 per unlock). `set_pin` migrates legacy unwrapped slots (#951).

use aes_gcm::aead::OsRng as AeadOsRng;
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::state::AppState;

const PIN_META_SLOT: &str = "pin_meta";
const DB_KEY_WRAPPED_SLOT: &str = "db_key_wrapped";
const ACCOUNT_ID_KEY_WRAPPED_SLOT: &str = "account_id_key_wrapped";
const DB_KEY_SLOT_LEGACY: &str = "db_key";
const ACCOUNT_ID_KEY_SLOT_LEGACY: &str = "account_id_key";
/// Legacy pre-PIN `session_{user_id}` blob; `set_pin` deletes it (#184).
const SESSION_SLOT_LEGACY: &str = "session";

// Target ~250ms; `pin_meta` carries its own params, so bumps need no migration.

const ARGON2_M_COST_KIB: u32 = 64 * 1024; // 64 MiB
const ARGON2_T_COST: u32 = 3;
const ARGON2_P_COST: u32 = 1;
pub(crate) const KEK_LEN: usize = 32;
const SALT_LEN: usize = 16;
const VERIFIER_PLAINTEXT: &[u8; 16] = b"pollis-pin-ok\0\0\0";

/// Wrong attempts before the wrapped blobs are wiped; Argon2id cost is the real defense.
pub const MAX_FAILED_ATTEMPTS: u32 = 10;

// pin_meta: fixed layout, version-prefixed:
//   version (1) = 1
//   m_cost_kib (4, big-endian)
//   t_cost (1)
//   p_cost (1)
//   salt (16)
//   nonce (24)
//   verifier_ct_len (2, big-endian) — always 32 (16 plaintext + 16 tag)
//   verifier_ct||tag (32)
//   failed_attempts (4, big-endian)
//   last_attempt_unix (8, big-endian)
// 93 bytes. Counters sit outside the ciphertext: the attacker can count anyway.

const PIN_META_VERSION: u8 = 1;

#[derive(Debug, Clone)]
struct PinMeta {
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
    salt: [u8; SALT_LEN],
    verifier_nonce: [u8; 24],
    verifier_ct: Vec<u8>, // 32 bytes
    failed_attempts: u32,
    last_attempt_unix: u64,
}

impl PinMeta {
    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(93);
        out.push(PIN_META_VERSION);
        out.extend_from_slice(&self.m_cost_kib.to_be_bytes());
        out.push(self.t_cost as u8);
        out.push(self.p_cost as u8);
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.verifier_nonce);
        out.extend_from_slice(&(self.verifier_ct.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.verifier_ct);
        out.extend_from_slice(&self.failed_attempts.to_be_bytes());
        out.extend_from_slice(&self.last_attempt_unix.to_be_bytes());
        out
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        // 1 + 4 + 1 + 1 + 16 + 24 + 2 + ct + 4 + 8; minimum with 0-byte ct = 61
        if bytes.len() < 61 {
            return Err(Error::Crypto("pin_meta: short blob".into()));
        }
        let mut cur = 0usize;
        let version = bytes[cur];
        cur += 1;
        if version != PIN_META_VERSION {
            return Err(Error::Crypto(format!(
                "pin_meta: unknown version {version}"
            )));
        }
        let m_cost_kib = u32::from_be_bytes(bytes[cur..cur + 4].try_into().unwrap());
        cur += 4;
        let t_cost = bytes[cur] as u32;
        cur += 1;
        let p_cost = bytes[cur] as u32;
        cur += 1;
        let mut salt = [0u8; SALT_LEN];
        salt.copy_from_slice(&bytes[cur..cur + SALT_LEN]);
        cur += SALT_LEN;
        let mut verifier_nonce = [0u8; 24];
        verifier_nonce.copy_from_slice(&bytes[cur..cur + 24]);
        cur += 24;
        let ct_len = u16::from_be_bytes(bytes[cur..cur + 2].try_into().unwrap()) as usize;
        cur += 2;
        if bytes.len() < cur + ct_len + 12 {
            return Err(Error::Crypto("pin_meta: truncated".into()));
        }
        let verifier_ct = bytes[cur..cur + ct_len].to_vec();
        cur += ct_len;
        let failed_attempts =
            u32::from_be_bytes(bytes[cur..cur + 4].try_into().unwrap());
        cur += 4;
        let last_attempt_unix =
            u64::from_be_bytes(bytes[cur..cur + 8].try_into().unwrap());
        Ok(Self {
            m_cost_kib,
            t_cost,
            p_cost,
            salt,
            verifier_nonce,
            verifier_ct,
            failed_attempts,
            last_attempt_unix,
        })
    }
}

// Wrapped-key blob:
//   version (1) = 1
//   nonce (24)
//   ct_len (2, BE)
//   ct||tag

const WRAPPED_VERSION: u8 = 1;

pub(crate) fn wrap_bytes(kek: &[u8; KEK_LEN], plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(kek.into());
    let nonce = XChaCha20Poly1305::generate_nonce(&mut AeadOsRng);
    let ct = cipher
        .encrypt(&nonce, plaintext)
        .map_err(|e| Error::Crypto(format!("wrap: {e}")))?;

    let mut out = Vec::with_capacity(1 + 24 + 2 + ct.len());
    out.push(WRAPPED_VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&(ct.len() as u16).to_be_bytes());
    out.extend_from_slice(&ct);
    Ok(out)
}

pub(crate) fn unwrap_bytes(kek: &[u8; KEK_LEN], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if blob.len() < 1 + 24 + 2 {
        return Err(Error::Crypto("wrapped: short blob".into()));
    }
    if blob[0] != WRAPPED_VERSION {
        return Err(Error::Crypto(format!(
            "wrapped: unknown version {}",
            blob[0]
        )));
    }
    let nonce = XNonce::from_slice(&blob[1..25]);
    let ct_len = u16::from_be_bytes(blob[25..27].try_into().unwrap()) as usize;
    if blob.len() < 27 + ct_len {
        return Err(Error::Crypto("wrapped: truncated".into()));
    }
    let ct = &blob[27..27 + ct_len];
    let cipher = XChaCha20Poly1305::new(kek.into());
    let pt = cipher
        .decrypt(nonce, ct)
        .map_err(|_| Error::Crypto("wrapped: decrypt failed".into()))?;
    Ok(Zeroizing::new(pt))
}

fn derive_kek(
    pin: &str,
    salt: &[u8; SALT_LEN],
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<Zeroizing<[u8; KEK_LEN]>> {
    let params = Params::new(m_cost_kib, t_cost, p_cost, Some(KEK_LEN))
        .map_err(|e| Error::Crypto(format!("argon2 params: {e}")))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; KEK_LEN]);
    argon
        .hash_password_into(pin.as_bytes(), salt, &mut *out)
        .map_err(|e| Error::Crypto(format!("argon2 hash: {e}")))?;
    Ok(out)
}

fn validate_pin(pin: &str) -> Result<()> {
    if pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::Crypto("PIN must be 4 digits".into()));
    }
    Ok(())
}

async fn load_pin_meta(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
) -> Result<Option<PinMeta>> {
    match keystore.load_for_user(PIN_META_SLOT, user_id).await? {
        None => Ok(None),
        Some(bytes) => Ok(Some(PinMeta::from_bytes(&bytes)?)),
    }
}

async fn store_pin_meta(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    meta: &PinMeta,
) -> Result<()> {
    keystore
        .store_for_user(PIN_META_SLOT, user_id, &meta.to_bytes())
        .await
}

async fn nuke_wrapped(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
) -> Result<()> {
    let _ = keystore.delete_for_user(PIN_META_SLOT, user_id).await;
    let _ = keystore
        .delete_for_user(DB_KEY_WRAPPED_SLOT, user_id)
        .await;
    let _ = keystore
        .delete_for_user(ACCOUNT_ID_KEY_WRAPPED_SLOT, user_id)
        .await;
    // The notification escrow is the same key unwrapped (#1599); a lockout must take it too.
    let _ = crate::notify::escrow::delete_escrow(keystore, user_id).await;
    // So must the biometric slots (#1685): they wrap the same keys.
    crate::commands::device_unlock::delete_slots(keystore, user_id).await;
    Ok(())
}

/// The PIN gate every other unlock path passes first (#1685): the user has a PIN, and it is not
/// locked out. At the lockout threshold this nukes, exactly as a wrong PIN would. Never writes
/// `pin_meta` otherwise, so the attempt counter is the PIN's alone.
pub(crate) async fn require_pin_not_locked_out(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
) -> Result<()> {
    let meta = load_pin_meta(keystore, user_id)
        .await?
        .ok_or_else(|| Error::Other(anyhow::anyhow!("PIN not set for user {user_id}")))?;
    if meta.failed_attempts >= MAX_FAILED_ATTEMPTS {
        nuke_wrapped(keystore, user_id).await?;
        return Err(Error::Other(anyhow::anyhow!(
            "pin locked out; use Secret Key recovery"
        )));
    }
    Ok(())
}

/// How long a PIN typed at unlock also counts as the PIN for turning on biometric unlock
/// (#1685), so the one-time offer right after a PIN unlock asks for nothing more.
pub(crate) const PIN_PROOF_WINDOW: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Record that `user_id` just typed the right PIN. Only the PIN paths call this; a biometric
/// unlock never does.
async fn record_pin_proof(state: &Arc<AppState>, user_id: &str) {
    *state.pin_proof.lock().await = Some((user_id.to_string(), std::time::Instant::now()));
}

/// Spend the PIN proof [`record_pin_proof`] left, if it is `user_id`'s and fresh. One use.
pub(crate) async fn take_pin_proof(state: &Arc<AppState>, user_id: &str) -> bool {
    let taken = state.pin_proof.lock().await.take();
    matches!(taken, Some((uid, at)) if uid == user_id && at.elapsed() <= PIN_PROOF_WINDOW)
}

/// Per-user in-memory unlock snapshot. Zeroized on drop.
pub struct UnlockState {
    pub user_id: String,
    pub db_key: Zeroizing<Vec<u8>>,
    pub account_id_key: Zeroizing<Vec<u8>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UnlockStateSnapshot {
    pub last_active_user: Option<String>,
    pub is_unlocked: bool,
    /// Whether `last_active_user` has a PIN (enter vs. set PIN).
    pub pin_set: bool,
    /// Whether biometric unlock is on for `last_active_user` (#1685): confirmed slots exist.
    /// Never true without `pin_set`.
    pub device_unlock: bool,
}

/// Set the PIN for the currently-active user.
///
/// `old_pin` `None` = first-time setup (keys from `AppState.unlock`, else legacy slots);
/// `Some` = change PIN. [`install_wrapped_slots`] owns the write ordering.
pub async fn set_pin(
    state: &Arc<AppState>,
    old_pin: Option<String>,
    new_pin: String,
) -> Result<()> {
    validate_pin(&new_pin)?;

    let user_id = crate::accounts::read_accounts_index()
        .unwrap_or_default()
        .last_active_user
        .ok_or_else(|| Error::Other(anyhow::anyhow!("no active user; call verify_otp first")))?;

    let keystore = state.keystore.as_ref();

    let (db_key, account_id_key): (Zeroizing<Vec<u8>>, Zeroizing<Vec<u8>>) = match old_pin {
        Some(ref old) => {
            validate_pin(old)?;
            let unlocked = unlock_inner(keystore, &user_id, old, Some(&state.local_data_dir())).await?;
            (unlocked.db_key, unlocked.account_id_key)
        }
        None => source_initial_keys(state, &user_id).await?,
    };

    let mut salt = [0u8; SALT_LEN];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    let kek = derive_kek(
        &new_pin,
        &salt,
        ARGON2_M_COST_KIB,
        ARGON2_T_COST,
        ARGON2_P_COST,
    )?;

    // Verifier: rejects a wrong PIN without unwrapping the big keys.
    let verifier_nonce_raw = XChaCha20Poly1305::generate_nonce(&mut AeadOsRng);
    let verifier_nonce: [u8; 24] = verifier_nonce_raw.into();
    let verifier_cipher = XChaCha20Poly1305::new((&*kek).into());
    let verifier_ct = verifier_cipher
        .encrypt(&verifier_nonce_raw, VERIFIER_PLAINTEXT.as_slice())
        .map_err(|e| Error::Crypto(format!("verifier encrypt: {e}")))?;

    let meta = PinMeta {
        m_cost_kib: ARGON2_M_COST_KIB,
        t_cost: ARGON2_T_COST,
        p_cost: ARGON2_P_COST,
        salt,
        verifier_nonce,
        verifier_ct,
        failed_attempts: 0,
        last_attempt_unix: crate::util::now_unix(),
    };

    install_wrapped_slots(
        keystore,
        &user_id,
        &kek,
        &meta,
        &db_key,
        &account_id_key,
        old_pin.is_none(),
    )
    .await?;

    // First set (or a re-set after recovery) may install different keys: biometric slots wrapping
    // the old ones must go (#1685). A PIN change wraps the same keys, so they stay.
    if old_pin.is_none() {
        crate::commands::device_unlock::delete_slots(keystore, &user_id).await;
    }

    // #2225: the unlock write and the DB open below change together under one hold, so a lock
    // landing mid-change can never leave unlock state with the DB closed.
    let session = state.unlock_session.lock().await;

    // #2185: a PIN change while unlocked rewraps the SAME db_key, so the DB already open for this
    // account stays open. Reopening it would end the open this login's background work (the
    // cert heal, the deferred KeyPackage rotation) is scoped to, and stand that work down.
    let same_unlock = state
        .unlock
        .lock()
        .await
        .as_ref()
        .is_some_and(|u| u.user_id == user_id && u.db_key.as_slice() == db_key.as_slice());

    *state.unlock.lock().await = Some(UnlockState {
        user_id: user_id.clone(),
        db_key: db_key.clone(),
        account_id_key,
    });
    record_pin_proof(state, &user_id).await;

    // Purge another user's unreadable media. Name `user_id`: the cache scope isn't set yet.
    crate::commands::r2::clear_media_cache(crate::commands::r2::CacheScope::User(&user_id));

    // Rotate the media token so the previous session's URLs die.
    *state.media_server_token.lock().await =
        Some(crate::media_server::fresh_token());

    let already_open = same_unlock && state.local_db.lock().await.is_some();
    let mls_was_empty = if already_open {
        false
    } else {
        open_db_or_relock(state, &user_id, &db_key).await?
    };
    drop(session);
    // Rich notifications (#1599): escrow or drop the key per the setting. Mobile only.
    crate::notify::escrow::refresh_after_unlock(state, &user_id, &db_key).await;

    // Bind first: an `if let` scrutinee guard would hold `device_id` across awaits.
    let device_id = state.device_id.lock().await.clone();
    if let Some(device_id) = device_id {
        if let Err(e) =
            crate::commands::mls::ensure_device_cert(state, &user_id, &device_id).await
        {
            crate::diag!("[pin] set_pin: ensure_device_cert failed (non-fatal): {e}");
        }
    }

    // Fresh local DB: re-arm Welcome delivery after `ensure_device_cert`, so the reset authenticates.
    if mls_was_empty {
        if let Err(e) = crate::commands::mls::reset_welcome_delivery(state, &user_id).await {
            crate::diag!("[pin] set_pin: reset_welcome_delivery failed (non-fatal): {e}");
        }
    }

    Ok(())
}

/// Write the three PIN-protected slots, prove they are readable, and only then
/// remove the unwrapped legacy originals.
///
/// The legacy slots may be the only copy of the account key (#951), so deletion waits on a real
/// read-back: a keychain `Ok(())` is not evidence (#184). Failures leave them untouched.
#[allow(clippy::too_many_arguments)]
async fn install_wrapped_slots(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    kek: &Zeroizing<[u8; KEK_LEN]>,
    meta: &PinMeta,
    db_key: &[u8],
    account_id_key: &[u8],
    drop_legacy_session: bool,
) -> Result<()> {
    // 1. Write the new state.
    keystore
        .store_for_user(DB_KEY_WRAPPED_SLOT, user_id, &wrap_bytes(kek, db_key)?)
        .await?;
    keystore
        .store_for_user(
            ACCOUNT_ID_KEY_WRAPPED_SLOT,
            user_id,
            &wrap_bytes(kek, account_id_key)?,
        )
        .await?;
    store_pin_meta(keystore, user_id, meta).await?;

    // 2. Prove the new state is real before discarding the old one.
    verify_wrapped_slots(keystore, user_id, kek, db_key, account_id_key).await?;

    // 3. Wrapped blobs are durable and readable; delete the unwrapped slots.
    let _ = keystore.delete_for_user(DB_KEY_SLOT_LEGACY, user_id).await;
    let _ = keystore
        .delete_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, user_id)
        .await;
    if drop_legacy_session {
        let _ = keystore.delete_for_user(SESSION_SLOT_LEGACY, user_id).await;
    }
    Ok(())
}

/// Read back the triple `install_wrapped_slots` just wrote and unwrap it under
/// the same KEK, checking it reproduces the supplied key material.
async fn verify_wrapped_slots(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    kek: &Zeroizing<[u8; KEK_LEN]>,
    db_key: &[u8],
    account_id_key: &[u8],
) -> Result<()> {
    let fail = |what: &str| {
        Error::Crypto(format!(
            "PIN setup could not verify {what} after writing it; the device \
             keystore accepted the write but did not return it. Your existing \
             keys have been left in place — try again."
        ))
    };

    let meta = load_pin_meta(keystore, user_id)
        .await?
        .ok_or_else(|| fail("pin_meta"))?;
    let verifier_ok = XChaCha20Poly1305::new((&**kek).into())
        .decrypt(
            XNonce::from_slice(&meta.verifier_nonce),
            meta.verifier_ct.as_slice(),
        )
        .ok()
        .map(|pt| pt.as_slice() == VERIFIER_PLAINTEXT.as_slice())
        .unwrap_or(false);
    if !verifier_ok {
        return Err(fail("the PIN verifier"));
    }

    for (slot, expected) in [
        (DB_KEY_WRAPPED_SLOT, db_key),
        (ACCOUNT_ID_KEY_WRAPPED_SLOT, account_id_key),
    ] {
        let blob = keystore
            .load_for_user(slot, user_id)
            .await?
            .ok_or_else(|| fail(slot))?;
        let got = unwrap_bytes(kek, &blob).map_err(|_| fail(slot))?;
        if *got != *expected {
            return Err(fail(slot));
        }
    }
    Ok(())
}

/// Source the raw `(db_key, account_id_key)` for the initial-set path.
///
/// `AppState.unlock` first, else legacy pre-PIN slots. Both or neither; errors are non-destructive.
async fn source_initial_keys(
    state: &Arc<AppState>,
    user_id: &str,
) -> Result<(Zeroizing<Vec<u8>>, Zeroizing<Vec<u8>>)> {
    {
        let guard = state.unlock.lock().await;
        if let Some(u) = guard.as_ref() {
            if u.user_id == user_id {
                return Ok((u.db_key.clone(), u.account_id_key.clone()));
            }
        }
    }

    let keystore = state.keystore.as_ref();
    let legacy_db_key = keystore.load_for_user(DB_KEY_SLOT_LEGACY, user_id).await?;
    let legacy_account_id_key = keystore
        .load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, user_id)
        .await?;

    match (legacy_db_key, legacy_account_id_key) {
        (Some(dk), Some(aik)) => Ok((Zeroizing::new(dk), Zeroizing::new(aik))),
        _ => Err(Error::Other(anyhow::anyhow!(
            "no key material to wrap; sign in again"
        ))),
    }
}

#[derive(Debug, Serialize)]
pub struct UnlockOutcome {
    pub user_id: String,
    pub attempts_remaining: Option<u32>,
}

/// Verify a PIN, populate `AppState.unlock`, open the local DB.
pub async fn unlock(
    state: &Arc<AppState>,
    user_id: String,
    pin: String,
) -> Result<UnlockOutcome> {
    validate_pin(&pin)?;
    let unlocked = unlock_inner(state.keystore.as_ref(), &user_id, &pin, Some(&state.local_data_dir())).await?;
    let outcome = finish_unlock(state, unlocked).await?;
    record_pin_proof(state, &outcome.user_id).await;
    Ok(outcome)
}

/// Everything an unlock does once the keys are unwrapped, whichever factor unwrapped them: the
/// PIN ([`unlock`]) or biometrics (`device_unlock::unlock_with_device_key`, #1685). One path, so
/// both open the DB, refresh the notification escrow and start the same background work.
pub(crate) async fn finish_unlock(
    state: &Arc<AppState>,
    unlocked: UnlockState,
) -> Result<UnlockOutcome> {
    let keystore = state.keystore.as_ref();
    let user_id = unlocked.user_id.clone();
    let db_key = unlocked.db_key.clone();
    // #2225: as in `set_pin`, the unlock write and the DB open change together.
    let session = state.unlock_session.lock().await;
    *state.unlock.lock().await = Some(UnlockState {
        user_id: unlocked.user_id.clone(),
        db_key: unlocked.db_key,
        account_id_key: unlocked.account_id_key,
    });

    // Wipe the media cache on unlock, as in `set_pin`.
    crate::commands::r2::clear_media_cache(crate::commands::r2::CacheScope::User(
        &unlocked.user_id,
    ));

    // Rotate the media token, as in `set_pin`.
    *state.media_server_token.lock().await =
        Some(crate::media_server::fresh_token());

    // Drop #195-vintage plaintext duplicates of the wrapped blobs.
    let _ = keystore
        .delete_for_user(DB_KEY_SLOT_LEGACY, &user_id)
        .await;
    let _ = keystore
        .delete_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, &user_id)
        .await;

    let mls_was_empty = open_db_or_relock(state, &user_id, &db_key).await?;
    drop(session);
    // Rich notifications (#1599): escrow or drop the key per the setting. Mobile only.
    crate::notify::escrow::refresh_after_unlock(state, &user_id, &db_key).await;

    // Bind, re-arm Welcome delivery on a fresh DB, and re-sign stale sibling certs (#2185):
    // inline unless this device provably published exactly these keys before, else in the
    // background behind a handle every leaf-changing MLS step waits for (`mls::cert_heal`).
    crate::commands::mls::cert_heal::run_for_unlock(state, &user_id, mls_was_empty).await;

    // Declare the attachment references sends before #1330 could not. Background.
    crate::commands::messages::spawn_attachment_ref_backfill(state, &user_id);

    // Flush the outbox (#1335) in the background.
    crate::commands::messages::spawn_outbox_flush(state);

    // Resume open history transfers (#1735) in the background.
    crate::commands::history_transfer::spawn_resume_all(state);

    Ok(UnlockOutcome {
        user_id: unlocked.user_id,
        attempts_remaining: None,
    })
}

/// Re-verify the PIN of an unlocked device for a keyboard-present action (#1207).
pub(crate) async fn verify_pin(state: &Arc<AppState>, user_id: &str, pin: &str) -> Result<()> {
    validate_pin(pin)?;
    unlock_inner(state.keystore.as_ref(), user_id, pin, Some(&state.local_data_dir())).await.map(|_| ())
}

/// Shared core for verify-and-unwrap, used by both `unlock` and the
/// `set_pin(Some(old), ...)` change flow.
async fn unlock_inner(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    pin: &str,
    lock_dir: Option<&std::path::Path>,
) -> Result<UnlockState> {
    match check_pin(keystore, user_id, pin, lock_dir).await? {
        PinCheck::Unlocked(unlocked) => Ok(unlocked),
        PinCheck::Incorrect { attempts_remaining } => Err(Error::Other(anyhow::anyhow!(
            "pin incorrect; {attempts_remaining} attempts remaining"
        ))),
        PinCheck::LockedOut => Err(Error::Other(anyhow::anyhow!(
            "pin locked out; use Secret Key recovery"
        ))),
    }
}

/// What a PIN attempt came to, typed for a host that is not the app (#2100: the iOS share
/// extension draws its own keypad).
pub(crate) enum PinCheck {
    Unlocked(UnlockState),
    Incorrect { attempts_remaining: u32 },
    /// At the threshold; the wrapped keys are gone (Secret Key recovery is untouched).
    LockedOut,
}

/// Serializes the attempt counter's read-modify-write inside this process; [`pin_file_lock`]
/// does it across the app and its extensions.
static PIN_COUNTER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Longest a PIN attempt waits for another process's counter update.
const PIN_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The cross-process lock on `pin_meta`'s counter: `pin.lock` in the data directory the app and
/// its extensions share. Held only around a counter update (never across the key derivation),
/// so nothing holds it long enough to be suspended with it.
#[cfg(unix)]
async fn pin_file_lock(dir: &std::path::Path) -> Result<std::fs::File> {
    crate::private_fs::create_dir_all(dir).map_err(|e| Error::Other(anyhow::anyhow!("create {}: {e}", dir.display())))?;
    let path = dir.join("pin.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| Error::Other(anyhow::anyhow!("open {}: {e}", path.display())))?;
    let deadline = std::time::Instant::now() + PIN_LOCK_WAIT;
    loop {
        let got = crate::notify::lock::try_lock_exclusive(&file)
            .map_err(|e| Error::Other(anyhow::anyhow!("lock {}: {e}", path.display())))?;
        if got {
            return Ok(file);
        }
        if std::time::Instant::now() >= deadline {
            return Err(Error::Other(anyhow::anyhow!("the PIN is being checked in another process")));
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Windows runs one Pollis process per data dir; nothing else counts attempts there.
#[cfg(not(unix))]
async fn pin_file_lock(_dir: &std::path::Path) -> Result<()> {
    Ok(())
}

/// What one locked counter update found.
enum Counted {
    /// The attempt is counted; the meta as it was before, to verify against.
    Counted(PinMeta),
    /// Already at the threshold: the wrapped keys are wiped.
    LockedOut,
}

/// Count an attempt BEFORE verifying it, under the counter lock, so attempts made at once (the
/// app's keypad and the share extension's, side by side) each count.
async fn count_attempt(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    lock_dir: Option<&std::path::Path>,
) -> Result<Counted> {
    let _in_process = PIN_COUNTER.lock().await;
    let _file = match lock_dir {
        Some(dir) => Some(pin_file_lock(dir).await?),
        None => None,
    };
    let meta = load_pin_meta(keystore, user_id)
        .await?
        .ok_or_else(|| Error::Other(anyhow::anyhow!("PIN not set for user {user_id}")))?;
    if meta.failed_attempts >= MAX_FAILED_ATTEMPTS {
        // Defense-in-depth lockout nuke; Secret Key recovery is untouched.
        nuke_wrapped(keystore, user_id).await?;
        return Ok(Counted::LockedOut);
    }
    let mut counted = meta.clone();
    counted.failed_attempts += 1;
    counted.last_attempt_unix = crate::util::now_unix();
    store_pin_meta(keystore, user_id, &counted).await?;
    Ok(Counted::Counted(meta))
}

/// After a wrong PIN (already counted): what is left, wiping at the threshold.
async fn after_wrong_pin(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    lock_dir: Option<&std::path::Path>,
) -> Result<PinCheck> {
    let _in_process = PIN_COUNTER.lock().await;
    let _file = match lock_dir {
        Some(dir) => Some(pin_file_lock(dir).await?),
        None => None,
    };
    let Some(meta) = load_pin_meta(keystore, user_id).await? else {
        // A lockout elsewhere already wiped it.
        return Ok(PinCheck::LockedOut);
    };
    if meta.failed_attempts >= MAX_FAILED_ATTEMPTS {
        nuke_wrapped(keystore, user_id).await?;
        return Ok(PinCheck::LockedOut);
    }
    Ok(PinCheck::Incorrect {
        attempts_remaining: MAX_FAILED_ATTEMPTS.saturating_sub(meta.failed_attempts),
    })
}

/// The right PIN: the counter starts again from zero.
async fn reset_attempts(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    lock_dir: Option<&std::path::Path>,
) -> Result<()> {
    let _in_process = PIN_COUNTER.lock().await;
    let _file = match lock_dir {
        Some(dir) => Some(pin_file_lock(dir).await?),
        None => None,
    };
    if let Some(mut meta) = load_pin_meta(keystore, user_id).await? {
        if meta.failed_attempts != 0 {
            meta.failed_attempts = 0;
            meta.last_attempt_unix = crate::util::now_unix();
            store_pin_meta(keystore, user_id, &meta).await?;
        }
    }
    Ok(())
}

/// Verify `pin` against `user_id`'s slots and unwrap the keys. The ONE attempt counter: every
/// caller (the app's unlock, a PIN change, the share extension's unlock) counts against
/// `pin_meta`, so a wrong PIN anywhere brings the same lockout nearer, and the 10th wipes.
///
/// The attempt is counted before the PIN is checked, under a lock (`lock_dir`: the data
/// directory the app and its extensions share), so parallel guesses cannot share one count and
/// a process killed mid-check has still spent the attempt.
pub(crate) async fn check_pin(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
    pin: &str,
    lock_dir: Option<&std::path::Path>,
) -> Result<PinCheck> {
    validate_pin(pin)?;
    let meta = match count_attempt(keystore, user_id, lock_dir).await? {
        Counted::Counted(meta) => meta,
        Counted::LockedOut => return Ok(PinCheck::LockedOut),
    };

    let kek = derive_kek(
        pin,
        &meta.salt,
        meta.m_cost_kib,
        meta.t_cost,
        meta.p_cost,
    )?;

    // Check the verifier first: cheap rejection of a wrong PIN.
    let verifier_cipher = XChaCha20Poly1305::new((&*kek).into());
    let verifier_nonce = XNonce::from_slice(&meta.verifier_nonce);
    let verifier_ok = verifier_cipher
        .decrypt(verifier_nonce, meta.verifier_ct.as_slice())
        .ok()
        .map(|pt| pt.as_slice() == VERIFIER_PLAINTEXT.as_slice())
        .unwrap_or(false);

    if !verifier_ok {
        return after_wrong_pin(keystore, user_id, lock_dir).await;
    }
    reset_attempts(keystore, user_id, lock_dir).await?;

    let db_key_blob = keystore
        .load_for_user(DB_KEY_WRAPPED_SLOT, user_id)
        .await?
        .ok_or_else(|| Error::Other(anyhow::anyhow!("db_key_wrapped missing")))?;
    let account_id_key_blob = keystore
        .load_for_user(ACCOUNT_ID_KEY_WRAPPED_SLOT, user_id)
        .await?
        .ok_or_else(|| Error::Other(anyhow::anyhow!("account_id_key_wrapped missing")))?;
    let db_key = unwrap_bytes(&kek, &db_key_blob)?;
    let account_id_key = unwrap_bytes(&kek, &account_id_key_blob)?;

    Ok(PinCheck::Unlocked(UnlockState {
        user_id: user_id.to_string(),
        db_key,
        account_id_key,
    }))
}

/// How many wrong PINs `user_id` has left before the lockout wipe, from `pin_meta` alone.
/// `None` when no PIN is set (signed out, or wiped by a lockout).
pub(crate) async fn attempts_remaining(
    keystore: &dyn crate::keystore::Keystore,
    user_id: &str,
) -> Result<Option<u32>> {
    Ok(load_pin_meta(keystore, user_id)
        .await?
        .map(|m| MAX_FAILED_ATTEMPTS.saturating_sub(m.failed_attempts)))
}

/// Open the local DB for an unlock just written under the `unlock_session` hold; if it will not
/// open, drop that unlock state again, so a failed open leaves the session fully locked (#2225).
async fn open_db_or_relock(state: &Arc<AppState>, user_id: &str, db_key: &[u8]) -> Result<bool> {
    match state.load_user_db_with_key(user_id, db_key).await {
        Ok(mls_was_empty) => Ok(mls_was_empty),
        Err(e) => {
            *state.unlock.lock().await = None;
            *state.pin_proof.lock().await = None;
            Err(e)
        }
    }
}

/// Screen lock (not log out): drop unlock state and close the local DB.
pub async fn lock(state: &Arc<AppState>) -> Result<()> {
    // #2225: held until the DB is closed, so no unlock or PIN change interleaves.
    let _session = state.unlock_session.lock().await;
    *state.unlock.lock().await = None;
    // A PIN typed before the lock proves nothing after it (#1685).
    *state.pin_proof.lock().await = None;
    // #1735: the link-time single-tap approval does not survive a lock.
    state.history_link_approvals.lock().await.clear();
    // Kill locked-session URLs; cache files stay encrypted and readable on re-unlock.
    *state.media_server_token.lock().await = None;
    // Staged attachments are in-memory plaintext; drop them with the session.
    crate::commands::staging::discard_all_staged();
    // Test-harness only: unlock state is gone and the DB still open (#2225).
    #[cfg(feature = "test-harness")]
    crate::commands::mls::rendezvous::park(crate::commands::mls::rendezvous::Point::LockBeforeDbClose)
        .await;
    state.unload_user_db().await;
    Ok(())
}

/// Unlock state for the frontend; reads only `accounts.json` and `pin_meta`.
pub async fn get_unlock_state(
    state: &Arc<AppState>,
) -> Result<UnlockStateSnapshot> {
    let index = crate::accounts::read_accounts_index().unwrap_or_default();
    let last_active_user = index.last_active_user.clone();
    let is_unlocked = state.unlock.lock().await.is_some();
    let pin_set = match &last_active_user {
        Some(uid) => state
            .keystore
            .load_for_user(PIN_META_SLOT, uid)
            .await?
            .is_some(),
        None => false,
    };
    let device_unlock = match &last_active_user {
        Some(uid) if pin_set => {
            crate::commands::device_unlock::is_enabled(state.keystore.as_ref(), uid).await
        }
        _ => false,
    };
    Ok(UnlockStateSnapshot {
        last_active_user,
        is_unlocked,
        pin_set,
        device_unlock,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keystore::{InMemoryKeystore, Keystore as _};
    use std::sync::Arc as StdArc;

    async fn seed_legacy(ks: &dyn crate::keystore::Keystore, uid: &str) {
        ks.store_for_user(DB_KEY_SLOT_LEGACY, uid, &[7u8; 32])
            .await
            .unwrap();
        ks.store_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, uid, &[42u8; 32])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn wrap_unwrap_roundtrip() {
        let mut salt = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        // Cheap Argon2 for tests.
        let kek = derive_kek("1234", &salt, 8, 1, 1).unwrap();
        let pt = b"some secret bytes";
        let blob = wrap_bytes(&kek, pt).unwrap();
        let got = unwrap_bytes(&kek, &blob).unwrap();
        assert_eq!(&*got, pt);
    }

    #[tokio::test]
    async fn wrong_kek_fails() {
        let mut salt_a = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt_a);
        let mut salt_b = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt_b);
        let kek_a = derive_kek("1234", &salt_a, 8, 1, 1).unwrap();
        let kek_b = derive_kek("5678", &salt_b, 8, 1, 1).unwrap();
        let blob = wrap_bytes(&kek_a, b"x").unwrap();
        assert!(unwrap_bytes(&kek_b, &blob).is_err());
    }

    #[test]
    fn pin_meta_roundtrip() {
        let meta = PinMeta {
            m_cost_kib: 1024,
            t_cost: 2,
            p_cost: 1,
            salt: [3u8; SALT_LEN],
            verifier_nonce: [4u8; 24],
            verifier_ct: vec![5u8; 32],
            failed_attempts: 7,
            last_attempt_unix: 1_234_567,
        };
        let bytes = meta.to_bytes();
        let got = PinMeta::from_bytes(&bytes).unwrap();
        assert_eq!(got.m_cost_kib, 1024);
        assert_eq!(got.t_cost, 2);
        assert_eq!(got.p_cost, 1);
        assert_eq!(got.salt, [3u8; SALT_LEN]);
        assert_eq!(got.verifier_nonce, [4u8; 24]);
        assert_eq!(got.verifier_ct, vec![5u8; 32]);
        assert_eq!(got.failed_attempts, 7);
        assert_eq!(got.last_attempt_unix, 1_234_567);
    }

    #[test]
    fn pin_validation() {
        assert!(validate_pin("1234").is_ok());
        assert!(validate_pin("0000").is_ok());
        assert!(validate_pin("12").is_err());
        assert!(validate_pin("12345").is_err());
        assert!(validate_pin("abcd").is_err());
        assert!(validate_pin("12a4").is_err());
    }

    /// End-to-end: set PIN on a seeded user, unlock with correct PIN,
    /// verify unwrapped material matches what was seeded.
    #[tokio::test]
    async fn set_and_unlock_roundtrip_via_inner() {
        let ks: StdArc<dyn crate::keystore::Keystore> =
            StdArc::new(InMemoryKeystore::new());
        let uid = "user_01";
        seed_legacy(&*ks, uid).await;

        // Simulate set_pin's wrap step (the flows harness covers the command).
        let mut salt = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let kek = derive_kek("4321", &salt, 8, 1, 1).unwrap();

        let db_key = ks
            .load_for_user(DB_KEY_SLOT_LEGACY, uid)
            .await
            .unwrap()
            .unwrap();
        let acct_key = ks
            .load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, uid)
            .await
            .unwrap()
            .unwrap();

        ks.store_for_user(DB_KEY_WRAPPED_SLOT, uid, &wrap_bytes(&kek, &db_key).unwrap())
            .await
            .unwrap();
        ks.store_for_user(
            ACCOUNT_ID_KEY_WRAPPED_SLOT,
            uid,
            &wrap_bytes(&kek, &acct_key).unwrap(),
        )
        .await
        .unwrap();

        let verifier_nonce_raw = XChaCha20Poly1305::generate_nonce(&mut AeadOsRng);
        let verifier_nonce: [u8; 24] = verifier_nonce_raw.into();
        let verifier_ct = XChaCha20Poly1305::new((&*kek).into())
            .encrypt(&verifier_nonce_raw, VERIFIER_PLAINTEXT.as_slice())
            .unwrap();
        let meta = PinMeta {
            m_cost_kib: 8,
            t_cost: 1,
            p_cost: 1,
            salt,
            verifier_nonce,
            verifier_ct,
            failed_attempts: 0,
            last_attempt_unix: 0,
        };
        store_pin_meta(&*ks, uid, &meta).await.unwrap();

        let unlocked = unlock_inner(&*ks, uid, "4321", None).await.unwrap();
        assert_eq!(&*unlocked.db_key, &db_key);
        assert_eq!(&*unlocked.account_id_key, &acct_key);
    }

    #[tokio::test]
    async fn wrong_pin_increments_counter() {
        let ks: StdArc<dyn crate::keystore::Keystore> =
            StdArc::new(InMemoryKeystore::new());
        let uid = "user_02";
        seed_legacy(&*ks, uid).await;

        let mut salt = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let kek = derive_kek("1111", &salt, 8, 1, 1).unwrap();

        let db_key = ks
            .load_for_user(DB_KEY_SLOT_LEGACY, uid)
            .await
            .unwrap()
            .unwrap();
        let acct_key = ks
            .load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, uid)
            .await
            .unwrap()
            .unwrap();
        ks.store_for_user(DB_KEY_WRAPPED_SLOT, uid, &wrap_bytes(&kek, &db_key).unwrap())
            .await
            .unwrap();
        ks.store_for_user(
            ACCOUNT_ID_KEY_WRAPPED_SLOT,
            uid,
            &wrap_bytes(&kek, &acct_key).unwrap(),
        )
        .await
        .unwrap();

        let verifier_nonce_raw = XChaCha20Poly1305::generate_nonce(&mut AeadOsRng);
        let verifier_nonce: [u8; 24] = verifier_nonce_raw.into();
        let verifier_ct = XChaCha20Poly1305::new((&*kek).into())
            .encrypt(&verifier_nonce_raw, VERIFIER_PLAINTEXT.as_slice())
            .unwrap();
        let meta = PinMeta {
            m_cost_kib: 8,
            t_cost: 1,
            p_cost: 1,
            salt,
            verifier_nonce,
            verifier_ct,
            failed_attempts: 0,
            last_attempt_unix: 0,
        };
        store_pin_meta(&*ks, uid, &meta).await.unwrap();

        assert!(unlock_inner(&*ks, uid, "2222", None).await.is_err());
        let after = load_pin_meta(&*ks, uid).await.unwrap().unwrap();
        assert_eq!(after.failed_attempts, 1);

        // 9 more wrong attempts should trip the lockout nuke.
        for _ in 0..9 {
            let _ = unlock_inner(&*ks, uid, "2222", None).await;
        }
        assert!(ks
            .load_for_user(DB_KEY_WRAPPED_SLOT, uid)
            .await
            .unwrap()
            .is_none());
        assert!(ks
            .load_for_user(PIN_META_SLOT, uid)
            .await
            .unwrap()
            .is_none());
    }

    /// #2100: guesses made at once (the app's keypad and the share extension's) each count, so
    /// parallel attempts cannot share one count and get past the ten.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parallel_wrong_pins_each_count() {
        let ks: StdArc<dyn crate::keystore::Keystore> = StdArc::new(InMemoryKeystore::new());
        let uid = "user_parallel";
        let (kek, meta) = cheap_kek_and_meta("1357");
        install_wrapped_slots(&*ks, uid, &kek, &meta, &[1u8; 32], &[2u8; 32], true)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let ks = ks.clone();
            let dir = dir.path().to_path_buf();
            tasks.push(tokio::spawn(async move {
                check_pin(&*ks, uid, "2468", Some(&dir))
                    .await
                    .map(|c| matches!(c, PinCheck::Incorrect { .. }))
            }));
        }
        for t in tasks {
            assert!(t.await.unwrap().unwrap(), "each is answered as a wrong PIN");
        }
        let after = load_pin_meta(&*ks, uid).await.unwrap().unwrap();
        assert_eq!(after.failed_attempts, 4, "four guesses, four counts");
        // The right PIN starts the count again.
        assert!(matches!(
            check_pin(&*ks, uid, "1357", Some(dir.path())).await.unwrap(),
            PinCheck::Unlocked(_)
        ));
        assert_eq!(load_pin_meta(&*ks, uid).await.unwrap().unwrap().failed_attempts, 0);
    }

    /// #1685: the 10th wrong PIN takes the biometric slots with the PIN's, so a lockout cannot be
    /// stepped around with Face ID; and the gate the biometric path uses refuses from then on.
    #[tokio::test]
    async fn the_lockout_nuke_takes_the_biometric_slots() {
        let ks: StdArc<dyn crate::keystore::Keystore> = StdArc::new(InMemoryKeystore::new());
        let uid = "user_duk";
        let (kek, meta) = cheap_kek_and_meta("1357");
        install_wrapped_slots(&*ks, uid, &kek, &meta, &[1u8; 32], &[2u8; 32], true)
            .await
            .unwrap();
        for slot in crate::commands::device_unlock::SLOTS {
            ks.store_for_user(slot, uid, b"x").await.unwrap();
        }
        require_pin_not_locked_out(&*ks, uid).await.expect("not locked out yet");
        for _ in 0..MAX_FAILED_ATTEMPTS {
            let _ = unlock_inner(&*ks, uid, "2468", None).await;
        }
        for slot in crate::commands::device_unlock::SLOTS {
            assert!(
                ks.load_for_user(slot, uid).await.unwrap().is_none(),
                "{slot} must not survive the lockout"
            );
        }
        assert!(require_pin_not_locked_out(&*ks, uid).await.is_err());
    }

    /// The gate itself never moves the counter, whatever it answers.
    #[tokio::test]
    async fn the_pin_gate_never_writes_the_counter() {
        let ks: StdArc<dyn crate::keystore::Keystore> = StdArc::new(InMemoryKeystore::new());
        let uid = "user_gate";
        let (kek, mut meta) = cheap_kek_and_meta("1357");
        meta.failed_attempts = 4;
        install_wrapped_slots(&*ks, uid, &kek, &meta, &[1u8; 32], &[2u8; 32], true)
            .await
            .unwrap();
        let before = ks.load_for_user(PIN_META_SLOT, uid).await.unwrap();
        for _ in 0..3 {
            require_pin_not_locked_out(&*ks, uid).await.unwrap();
        }
        assert_eq!(ks.load_for_user(PIN_META_SLOT, uid).await.unwrap(), before);
        assert!(
            require_pin_not_locked_out(&*ks, "no_pin_user").await.is_err(),
            "no PIN, no other way in"
        );
    }

    #[tokio::test]
    async fn correct_pin_resets_counter() {
        let ks: StdArc<dyn crate::keystore::Keystore> =
            StdArc::new(InMemoryKeystore::new());
        let uid = "user_03";
        seed_legacy(&*ks, uid).await;

        let mut salt = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let kek = derive_kek("9999", &salt, 8, 1, 1).unwrap();

        let db_key = ks
            .load_for_user(DB_KEY_SLOT_LEGACY, uid)
            .await
            .unwrap()
            .unwrap();
        let acct_key = ks
            .load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, uid)
            .await
            .unwrap()
            .unwrap();
        ks.store_for_user(DB_KEY_WRAPPED_SLOT, uid, &wrap_bytes(&kek, &db_key).unwrap())
            .await
            .unwrap();
        ks.store_for_user(
            ACCOUNT_ID_KEY_WRAPPED_SLOT,
            uid,
            &wrap_bytes(&kek, &acct_key).unwrap(),
        )
        .await
        .unwrap();

        let verifier_nonce_raw = XChaCha20Poly1305::generate_nonce(&mut AeadOsRng);
        let verifier_nonce: [u8; 24] = verifier_nonce_raw.into();
        let verifier_ct = XChaCha20Poly1305::new((&*kek).into())
            .encrypt(&verifier_nonce_raw, VERIFIER_PLAINTEXT.as_slice())
            .unwrap();
        let meta = PinMeta {
            m_cost_kib: 8,
            t_cost: 1,
            p_cost: 1,
            salt,
            verifier_nonce,
            verifier_ct,
            failed_attempts: 3, // pretend we had 3 wrong attempts
            last_attempt_unix: 0,
        };
        store_pin_meta(&*ks, uid, &meta).await.unwrap();

        unlock_inner(&*ks, uid, "9999", None).await.unwrap();
        let after = load_pin_meta(&*ks, uid).await.unwrap().unwrap();
        assert_eq!(after.failed_attempts, 0);
    }

    /// A keystore that reports a write for one slot but then lacks it (#184's failure class).
    struct DropsWritesTo {
        inner: InMemoryKeystore,
        slot_prefix: &'static str,
        /// False = refuse the write loudly instead of silently dropping it.
        silently: bool,
    }

    #[async_trait::async_trait]
    impl crate::keystore::Keystore for DropsWritesTo {
        async fn store(&self, key: &str, value: &[u8]) -> Result<()> {
            if key.starts_with(self.slot_prefix) {
                return if self.silently {
                    Ok(())
                } else {
                    Err(Error::Crypto("keystore write refused (test)".into()))
                };
            }
            self.inner.store(key, value).await
        }
        async fn load(&self, key: &str) -> Result<Option<Vec<u8>>> {
            self.inner.load(key).await
        }
        async fn delete(&self, key: &str) -> Result<()> {
            self.inner.delete(key).await
        }
    }

    /// `(kek, meta)` at cheap Argon2 settings.
    fn cheap_kek_and_meta(pin: &str) -> (Zeroizing<[u8; KEK_LEN]>, PinMeta) {
        let mut salt = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let kek = derive_kek(pin, &salt, 8, 1, 1).unwrap();
        let verifier_nonce_raw = XChaCha20Poly1305::generate_nonce(&mut AeadOsRng);
        let verifier_ct = XChaCha20Poly1305::new((&*kek).into())
            .encrypt(&verifier_nonce_raw, VERIFIER_PLAINTEXT.as_slice())
            .unwrap();
        let meta = PinMeta {
            m_cost_kib: 8,
            t_cost: 1,
            p_cost: 1,
            salt,
            verifier_nonce: verifier_nonce_raw.into(),
            verifier_ct,
            failed_attempts: 0,
            last_attempt_unix: 0,
        };
        (kek, meta)
    }

    const LEGACY_DB_KEY: [u8; 32] = [7u8; 32];
    const LEGACY_ACCOUNT_KEY: [u8; 32] = [42u8; 32];

    #[tokio::test]
    async fn legacy_slots_are_wrapped_then_removed() {
        let ks: StdArc<dyn crate::keystore::Keystore> = StdArc::new(InMemoryKeystore::new());
        let uid = "upgrader_01";
        seed_legacy(&*ks, uid).await;
        ks.store_for_user(SESSION_SLOT_LEGACY, uid, b"stale-session")
            .await
            .unwrap();

        let (kek, meta) = cheap_kek_and_meta("1357");
        install_wrapped_slots(
            &*ks,
            uid,
            &kek,
            &meta,
            &LEGACY_DB_KEY,
            &LEGACY_ACCOUNT_KEY,
            true,
        )
        .await
        .expect("migration must succeed on a healthy keystore");

        // The unwrapped slots are gone — the point of the ticket.
        assert!(
            ks.load_for_user(DB_KEY_SLOT_LEGACY, uid).await.unwrap().is_none(),
            "the unwrapped db_key slot must not survive the migration"
        );
        assert!(
            ks.load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, uid).await.unwrap().is_none(),
            "the unwrapped account_id_key slot must not survive the migration"
        );
        assert!(
            ks.load_for_user(SESSION_SLOT_LEGACY, uid).await.unwrap().is_none(),
            "the legacy session blob goes with them on the initial-set path"
        );

        // And the key material survived, reachable only through the PIN.
        let unlocked = unlock_inner(&*ks, uid, "1357", None).await.unwrap();
        assert_eq!(&*unlocked.db_key, &LEGACY_DB_KEY);
        assert_eq!(&*unlocked.account_id_key, &LEGACY_ACCOUNT_KEY);
        assert!(
            unlock_inner(&*ks, uid, "2468", None).await.is_err(),
            "the migrated key must now be behind the PIN, not beside it"
        );
    }

    /// The property that makes the migration safe to ship: an interruption
    /// anywhere before the wrapped copies are proven readable must leave the
    /// legacy slots — the only other copy of an unrecoverable key — exactly
    /// as they were.
    #[tokio::test]
    async fn an_interrupted_migration_loses_nothing() {
        for silently in [true, false] {
            for slot_prefix in [ACCOUNT_ID_KEY_WRAPPED_SLOT, DB_KEY_WRAPPED_SLOT, PIN_META_SLOT] {
                let ks = DropsWritesTo {
                    inner: InMemoryKeystore::new(),
                    slot_prefix,
                    silently,
                };
                let uid = "upgrader_02";
                seed_legacy(&ks, uid).await;

                let (kek, meta) = cheap_kek_and_meta("1357");
                let err = install_wrapped_slots(
                    &ks,
                    uid,
                    &kek,
                    &meta,
                    &LEGACY_DB_KEY,
                    &LEGACY_ACCOUNT_KEY,
                    true,
                )
                .await
                .expect_err(
                    "a migration whose new state is not readable must fail, \
                     not proceed to the delete",
                );

                assert_eq!(
                    ks.load_for_user(DB_KEY_SLOT_LEGACY, uid).await.unwrap(),
                    Some(LEGACY_DB_KEY.to_vec()),
                    "{slot_prefix} (silently={silently}, err={err}): the legacy \
                     db_key must survive an interrupted migration"
                );
                assert_eq!(
                    ks.load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, uid).await.unwrap(),
                    Some(LEGACY_ACCOUNT_KEY.to_vec()),
                    "{slot_prefix} (silently={silently}, err={err}): losing the \
                     account identity key here is unrecoverable"
                );

                // And the retry heals on a healthy keystore.
                let healthy: StdArc<dyn crate::keystore::Keystore> =
                    StdArc::new(InMemoryKeystore::new());
                seed_legacy(&*healthy, uid).await;
                install_wrapped_slots(
                    &*healthy,
                    uid,
                    &kek,
                    &meta,
                    &LEGACY_DB_KEY,
                    &LEGACY_ACCOUNT_KEY,
                    true,
                )
                .await
                .expect("the retry completes");
                assert_eq!(
                    &*unlock_inner(&*healthy, uid, "1357", None).await.unwrap().account_id_key,
                    &LEGACY_ACCOUNT_KEY,
                );
            }
        }
    }

    /// A post-#194 user with no legacy slots: no-op, no collateral to other users.
    #[tokio::test]
    async fn a_user_with_no_legacy_slot_is_unaffected() {
        let ks: StdArc<dyn crate::keystore::Keystore> = StdArc::new(InMemoryKeystore::new());
        let modern = "modern_01";
        let bystander = "upgrader_03";

        // A second account on the same device that HAS legacy slots and is
        // not the one being set up.
        seed_legacy(&*ks, bystander).await;

        let db_key = [1u8; 32];
        let account_id_key = [2u8; 32];
        let (kek, meta) = cheap_kek_and_meta("8642");
        install_wrapped_slots(&*ks, modern, &kek, &meta, &db_key, &account_id_key, true)
            .await
            .expect("no legacy slot is not an error");

        let unlocked = unlock_inner(&*ks, modern, "8642", None).await.unwrap();
        assert_eq!(&*unlocked.db_key, &db_key);
        assert_eq!(&*unlocked.account_id_key, &account_id_key);

        // The bystander's slots are namespaced per user and must be
        // untouched — the delete is `delete_for_user`, not a sweep.
        assert_eq!(
            ks.load_for_user(DB_KEY_SLOT_LEGACY, bystander).await.unwrap(),
            Some(LEGACY_DB_KEY.to_vec()),
        );
        assert_eq!(
            ks.load_for_user(ACCOUNT_ID_KEY_SLOT_LEGACY, bystander).await.unwrap(),
            Some(LEGACY_ACCOUNT_KEY.to_vec()),
        );
    }
}
