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
/// What the relay's signature on an imported record covers first (#1180).
pub const RECORD_SIG_DOMAIN: &[u8] = b"pollis-ingest-record-sig-v1";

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
        attest_with_channels(discord_user_id, n, iat, guild, &[])
    }

    /// [`attest_with`], the guild proof also listing `channels` (#2555): the moved private
    /// channels the holder could view on Discord, as the relay signs them.
    pub fn attest_with_channels(
        discord_user_id: &str,
        n: &str,
        iat: i64,
        guild: Option<(&str, bool)>,
        channels: &[&str],
    ) -> String {
        attest_with_roles(discord_user_id, n, iat, guild, channels, &[])
    }

    /// [`attest_with_channels`], the guild proof also listing the Discord `roles` the holder has
    /// there (#294), as the relay signs them.
    pub fn attest_with_roles(
        discord_user_id: &str,
        n: &str,
        iat: i64,
        guild: Option<(&str, bool)>,
        channels: &[&str],
        roles: &[&str],
    ) -> String {
        let mut payload =
            serde_json::json!({ "v": 1, "kid": KID, "discord_user_id": discord_user_id, "n": n, "iat": iat });
        if let Some((id, manage)) = guild {
            payload["guild"] = serde_json::json!({ "id": id, "manage": manage });
            if !channels.is_empty() {
                payload["guild"]["channels"] = serde_json::json!(channels);
            }
            if !roles.is_empty() {
                payload["guild"]["roles"] = serde_json::json!(roles);
            }
        }
        sign_payload(&payload)
    }

    /// `payload` as the relay signs it, with the test key: any shape, for what a newer relay
    /// may add.
    pub fn sign_payload(payload: &serde_json::Value) -> String {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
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

    /// A record signature (`record_sig_message`'s bytes), base64url, with the test key.
    pub fn sign_record(message: &[u8]) -> String {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
        let key = ed25519_dalek::SigningKey::from_bytes(&SEED);
        super::B64.encode(key.sign(message).to_bytes())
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
    /// The moved group's secret channels (#2555) whose Discord channel this person could view:
    /// Pollis channel ids, as the relay mapped them. The DS adds the person to each one that is
    /// a secret channel of the group. Absent from a relay before secret channels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    /// The Discord roles this person holds there (#294): role ids, `@everyone` and managed
    /// roles left out. The DS adds the person to each of the group's tags a move seeded from
    /// one of them. Absent from a relay before tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// The person's name and picture in the server (#1180), as their imported messages would
    /// show them: their device sets their group alias from it, once per claim. Absent from a
    /// relay before it, and left out by the relay when the attestation would not fit
    /// [`MAX_ATTESTATION_LEN`]. The DS ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ClaimProfile>,
}

/// A claimer's server profile in a [`GuildProof`]: the name Discord shows there (server
/// nickname, else global name, else username) and the picture (server picture, else their own).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimProfile {
    pub name: String,
    /// The picture as a shared object (#2109) the relay stored from Discord's CDN, as it stores
    /// an imported author's: `id` the object, `sha256` the plaintext digest that opens it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<ClaimAvatar>,
}

/// A shared object reference: the object's id and its plaintext's SHA-256 (hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimAvatar {
    pub id: String,
    pub sha256: String,
}

/// The longest attestation token accepted. Every app in the stores checks this same bound, so
/// the relay keeps its tokens inside it (`ATTESTATION_MAX_LEN` in `pollis-discord-relay`).
pub const MAX_ATTESTATION_LEN: usize = 1024;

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
    if token.len() > MAX_ATTESTATION_LEN {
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

/// The bytes the relay signs for one imported record (#1180), with the claim key under its own
/// domain: every field the DS stores in clear, the group's Undo counter when the move began
/// (`reset`), and the ciphertext's SHA-256. The DS can then neither forge a record, change one,
/// nor bring one back from before an Undo. An edit's `sent_at_ms` is its edit time, so edits
/// are ordered by a signed field.
#[allow(clippy::too_many_arguments)]
pub fn record_sig_message(
    group_id: &str,
    record_id: &str,
    conversation_id: &str,
    kind: &str,
    target_id: Option<&str>,
    quiet: bool,
    sent_at_ms: i64,
    key_id: i64,
    reset: i64,
    ciphertext: &[u8],
) -> Vec<u8> {
    let mut m = RECORD_SIG_DOMAIN.to_vec();
    let digest = hex_lower(&Sha256::digest(ciphertext));
    for part in [
        group_id,
        record_id,
        conversation_id,
        kind,
        target_id.unwrap_or(""),
        if quiet { "1" } else { "0" },
        &sent_at_ms.to_string(),
        &key_id.to_string(),
        &reset.to_string(),
        &digest,
    ] {
        m.push(0);
        m.extend_from_slice(part.as_bytes());
    }
    m
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `sig` (base64url) is the relay's signature over `message` with key `kid`, and that
/// key counts in this environment.
pub fn verify_record_sig(kid: &str, message: &[u8], sig: &str, prod: bool) -> bool {
    if !kid_allowed(kid, prod) {
        return false;
    }
    let Some(key) = key_for(kid) else {
        return false;
    };
    let Ok(raw) = B64.decode(sig) else {
        return false;
    };
    let Ok(sig): Result<[u8; 64], _> = raw.try_into() else {
        return false;
    };
    key.verify_strict(message, &ed25519_dalek::Signature::from_bytes(&sig)).is_ok()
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

    /// The relay's vector (`pollis-discord-relay/worker-tests/claim.test.ts`), signed with the
    /// test key: the apps verify exactly what the relay signs, and nothing changed.
    #[test]
    fn a_record_signature_from_the_relay_verifies_and_binds_every_field() {
        let sig = "bfPVmWHAi7_U7pksVy5vOJtqTBVTGYrN9j6iXQr23goVrKl6e7ZWtOy-SiB_XUMViJZCpNcwSG4uP0dSdfTFBg";
        let m = |quiet: bool, ct: &[u8]| record_sig_message("g1", "r1", "c1", "message", None, quiet, 1_700_000_000_000, 2, 3, ct);
        assert!(verify_record_sig(test_key::KID, &m(true, b"abc"), sig, false));
        assert!(!verify_record_sig(test_key::KID, &m(false, b"abc"), sig, false));
        assert!(!verify_record_sig(test_key::KID, &m(true, b"abd"), sig, false));
        let other_run = record_sig_message("g1", "r1", "c1", "message", None, true, 1_700_000_000_000, 2, 4, b"abc");
        assert!(!verify_record_sig(test_key::KID, &other_run, sig, false), "another run's Undo counter");
        assert!(!verify_record_sig("prod-unknown", &m(true, b"abc"), sig, true));
        assert_eq!(test_key::sign_record(&m(true, b"abc")), sig);
    }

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
        assert_eq!(ok.guild, Some(GuildProof { id: "555".into(), manage: true, channels: Vec::new(), roles: Vec::new(), profile: None }));
        assert_eq!(check_proof(&proof, "g1", "bob", "555", now, true), Err(ProofError::Invalid));
        assert_eq!(check_proof(&proof, "g2", "alice", "555", now, true), Err(ProofError::Invalid));
        assert_eq!(check_proof(&proof, "g1", "alice", "556", now, true), Err(ProofError::WrongServer));
        assert_eq!(check_proof(&proof, "g1", "alice", "555", now + FRESH_MS + 1, true), Err(ProofError::Stale));
        let bare = DiscordProof { attestation: test_key::attest("1001", &n, now), r: B64.encode(r) };
        assert_eq!(check_proof(&bare, "g1", "alice", "555", now, true), Err(ProofError::WrongServer));
    }

    /// The claimer's server profile rides in the guild proof; a field this build does not know
    /// is ignored, which is how a build from before the profile reads one that carries it.
    #[test]
    fn a_guild_proof_carries_the_claimers_profile_and_unknown_fields_are_ignored() {
        let n = "A".repeat(43);
        let token = test_key::sign_payload(&serde_json::json!({
            "v": 1, "kid": test_key::KID, "discord_user_id": "1001", "n": n, "iat": 5,
            "guild": {
                "id": "555", "manage": false, "roles": ["301"],
                "profile": { "name": "Ash", "avatar": { "id": "v2-ab", "sha256": "cd" } },
                "later": true,
            },
        }));
        let g = verify_attestation(&token).expect("verifies").guild.expect("a guild proof");
        assert_eq!(g.roles, vec!["301".to_string()]);
        assert_eq!(
            g.profile,
            Some(ClaimProfile { name: "Ash".into(), avatar: Some(ClaimAvatar { id: "v2-ab".into(), sha256: "cd".into() }) })
        );
        let bare = test_key::attest_with("1001", &n, 5, Some(("555", false)));
        assert_eq!(verify_attestation(&bare).unwrap().guild.unwrap().profile, None);
        let long = test_key::sign_payload(&serde_json::json!({
            "v": 1, "kid": test_key::KID, "discord_user_id": "1001", "n": n, "iat": 5,
            "guild": { "id": "555", "manage": false, "profile": { "name": "x".repeat(MAX_ATTESTATION_LEN) } },
        }));
        assert!(verify_attestation(&long).is_none(), "past the bound every app checks");
    }

    #[test]
    fn a_key_counts_only_in_its_environment() {
        assert!(kid_allowed("prod-1", true));
        assert!(!kid_allowed("dev-1", true));
        assert!(kid_allowed("dev-1", false));
        assert!(!kid_allowed("prod-1", false));
    }
}
