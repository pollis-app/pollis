//! Discord claim attestations (#2465, #1180), checked identically by the apps and the DS.
//!
//! The Discord relay signs `"pollis-discord-claim-attestation-v1\0" ‖ payload` with its claim key
//! (Ed25519), where the payload is `{"v":1,"kid","discord_user_id","n","iat"}` and, when the claim
//! was started for a Discord server that is moving into Pollis, `"guild": {"id", "manage"}`: the
//! person is a member of that server, and `manage` says they own it or hold Administrator or
//! Manage Server there. `n` is the blinded nonce [`claim_nonce`] over the Pollis group, the
//! Pollis user and a secret `r` only the claimer's device knows.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The nonce's domain tag.
pub const CLAIM_DOMAIN: &[u8] = b"pollis-claim-v1";
/// What the relay's claim key signs: this tag, then the attestation payload's bytes.
pub const ATTESTATION_DOMAIN: &[u8] = b"pollis-discord-claim-attestation-v1\0";
/// How far an attestation's `iat` may be from the checker's clock when it is first used.
pub const FRESH_MS: i64 = 15 * 60 * 1000;

/// A claim public key built into the apps and the DS. The list allows rotation: a new key is
/// added here (and shipped) before the relay signs with it.
pub struct ClaimKey {
    pub kid: &'static str,
    /// Accepted against the prod DS (`true`) or any other (`false`).
    pub prod: bool,
    /// The raw Ed25519 public key, base64url without padding.
    pub public: &'static str,
}

/// The relay claim keys. Private halves: Doppler `DISCORD_RELAY_{PROD,DEV}_CLAIM_KEY`.
pub const CLAIM_KEYS: &[ClaimKey] = &[
    ClaimKey { kid: "prod-1", prod: true, public: "b3BJRktF4Ko2DhmrVlObv1nmt9VqT9YCYtA8iGF3Xy8" },
    ClaimKey { kid: "dev-1", prod: false, public: "bOj4Ky5kDFJJ-2IAU-RsnRnZCR8xVdZmHHXdGffYJFE" },
];

/// A key whose private half is public, for tests and the flows harness only.
#[cfg(any(test, feature = "test-claim-key"))]
pub mod test_key {
    pub const KID: &str = "test-1";
    pub const SEED: [u8; 32] = [7u8; 32];

    /// An attestation for `n`, signed with the test key; `guild` = `(id, manage)`.
    pub fn attest_with(discord_user_id: &str, n: &str, iat: i64, guild: Option<(&str, bool)>) -> String {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
        let mut payload =
            serde_json::json!({ "v": 1, "kid": KID, "discord_user_id": discord_user_id, "n": n, "iat": iat });
        if let Some((id, manage)) = guild {
            payload["guild"] = serde_json::json!({ "id": id, "manage": manage });
        }
        let payload = payload.to_string();
        let key = ed25519_dalek::SigningKey::from_bytes(&SEED);
        let mut msg = super::ATTESTATION_DOMAIN.to_vec();
        msg.extend_from_slice(payload.as_bytes());
        let sig = key.sign(&msg);
        format!("{}.{}", super::B64.encode(payload.as_bytes()), super::B64.encode(sig.to_bytes()))
    }

    /// [`attest_with`] without a server.
    pub fn attest(discord_user_id: &str, n: &str, iat: i64) -> String {
        attest_with(discord_user_id, n, iat, None)
    }
}

fn key_for(kid: &str) -> Option<ed25519_dalek::VerifyingKey> {
    #[cfg(any(test, feature = "test-claim-key"))]
    if kid == test_key::KID {
        return Some(ed25519_dalek::SigningKey::from_bytes(&test_key::SEED).verifying_key());
    }
    let key = CLAIM_KEYS.iter().find(|k| k.kid == kid)?;
    let raw: [u8; 32] = B64.decode(key.public).ok()?.try_into().ok()?;
    ed25519_dalek::VerifyingKey::from_bytes(&raw).ok()
}

/// May an attestation signed with `kid` count in this environment? Prod accepts only prod
/// keys, so a dev key can never vouch for anything on prod.
pub fn kid_allowed(kid: &str, prod: bool) -> bool {
    #[cfg(any(test, feature = "test-claim-key"))]
    if kid == test_key::KID {
        return true;
    }
    CLAIM_KEYS.iter().any(|k| k.kid == kid && k.prod == prod)
}

/// `n`: SHA-256 over the domain tag, then group id, user id and `r`, each prefixed with its
/// length (u64 BE), as base64url.
pub fn claim_nonce(group_id: &str, user_id: &str, r: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(CLAIM_DOMAIN);
    for part in [group_id.as_bytes(), user_id.as_bytes(), r] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part);
    }
    B64.encode(h.finalize())
}

/// The Discord server an attestation proves membership of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildProof {
    pub id: String,
    /// Owner, Administrator or Manage Server there.
    pub manage: bool,
}

/// A verified attestation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attestation {
    pub kid: String,
    pub discord_user_id: String,
    pub n: String,
    pub iat: i64,
    pub guild: Option<GuildProof>,
}

#[derive(Deserialize)]
struct Payload {
    v: u8,
    kid: String,
    discord_user_id: String,
    n: String,
    iat: i64,
    #[serde(default)]
    guild: Option<GuildProof>,
}

/// A Discord snowflake: 1 to 20 ASCII digits.
pub fn is_snowflake(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

/// Verify `<payload b64url>.<signature b64url>` against the built-in keys. `None` for anything
/// malformed, unknown or not signed by the named key.
pub fn verify_attestation(token: &str) -> Option<Attestation> {
    if token.len() > 1024 {
        return None;
    }
    let (payload_b64, sig_b64) = token.split_once('.')?;
    let payload = B64.decode(payload_b64).ok()?;
    let sig: [u8; 64] = B64.decode(sig_b64).ok()?.try_into().ok()?;
    let p: Payload = serde_json::from_slice(&payload).ok()?;
    if p.v != 1 || !is_snowflake(&p.discord_user_id) || p.n.len() != 43 || p.iat <= 0 {
        return None;
    }
    if p.guild.as_ref().is_some_and(|g| !is_snowflake(&g.id)) {
        return None;
    }
    let key = key_for(&p.kid)?;
    let mut msg = ATTESTATION_DOMAIN.to_vec();
    msg.extend_from_slice(&payload);
    key.verify_strict(&msg, &ed25519_dalek::Signature::from_bytes(&sig)).ok()?;
    Some(Attestation { kid: p.kid, discord_user_id: p.discord_user_id, n: p.n, iat: p.iat, guild: p.guild })
}

/// A claim's proof as a joiner presents it to the DS: the attestation and the secret `r` its
/// nonce was computed with (base64url, 32 bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordProof {
    pub attestation: String,
    pub r: String,
}

/// Why a presented proof does not admit the presenter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofError {
    /// Malformed, unsigned, from a key this environment does not accept, or not bound to
    /// this group and user.
    Invalid,
    /// Signed longer ago than [`FRESH_MS`].
    Stale,
    /// For another server, or proving no server at all.
    WrongServer,
}

/// Check `proof` for `user_id` joining `group_id`, whose moving server is `guild_id`, at
/// `now_ms`: the attestation verifies, its key counts in this environment, it is fresh, its
/// nonce recomputes from the group, the user and `r`, and it proves membership of `guild_id`.
pub fn check_proof(
    proof: &DiscordProof,
    group_id: &str,
    user_id: &str,
    guild_id: &str,
    now_ms: i64,
    prod: bool,
) -> Result<Attestation, ProofError> {
    let att = verify_attestation(&proof.attestation).ok_or(ProofError::Invalid)?;
    if !kid_allowed(&att.kid, prod) {
        return Err(ProofError::Invalid);
    }
    let r = B64.decode(&proof.r).map_err(|_| ProofError::Invalid)?;
    if r.len() != 32 || claim_nonce(group_id, user_id, &r) != att.n {
        return Err(ProofError::Invalid);
    }
    if (now_ms - att.iat).abs() > FRESH_MS {
        return Err(ProofError::Stale);
    }
    match &att.guild {
        Some(g) if g.id == guild_id => Ok(att),
        _ => Err(ProofError::WrongServer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_keys_parse() {
        for k in CLAIM_KEYS {
            assert!(key_for(k.kid).is_some(), "{} is a valid Ed25519 public key", k.kid);
        }
    }

    #[test]
    fn a_proof_admits_only_its_user_into_its_group_for_its_server() {
        let r = [3u8; 32];
        let n = claim_nonce("g1", "alice", &r);
        let now = 1_800_000_000_000;
        let att = test_key::attest_with("1001", &n, now, Some(("555", true)));
        let proof = DiscordProof { attestation: att, r: B64.encode(r) };
        let ok = check_proof(&proof, "g1", "alice", "555", now, true).unwrap();
        assert_eq!(ok.guild, Some(GuildProof { id: "555".into(), manage: true }));
        assert_eq!(check_proof(&proof, "g1", "bob", "555", now, true), Err(ProofError::Invalid));
        assert_eq!(check_proof(&proof, "g2", "alice", "555", now, true), Err(ProofError::Invalid));
        assert_eq!(check_proof(&proof, "g1", "alice", "556", now, true), Err(ProofError::WrongServer));
        assert_eq!(check_proof(&proof, "g1", "alice", "555", now + FRESH_MS + 1, true), Err(ProofError::Stale));
        let bare = DiscordProof { attestation: test_key::attest("1001", &n, now), r: B64.encode(r) };
        assert_eq!(check_proof(&bare, "g1", "alice", "555", now, true), Err(ProofError::WrongServer));
    }

    #[test]
    fn a_key_counts_only_in_its_environment() {
        assert!(kid_allowed("prod-1", true));
        assert!(!kid_allowed("dev-1", true));
        assert!(kid_allowed("dev-1", false));
        assert!(!kid_allowed("prod-1", false));
    }
}
