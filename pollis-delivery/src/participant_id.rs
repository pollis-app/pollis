//! Pseudonymous LiveKit participant identities (#836).
//!
//! Raw `{user_id}:{device_id}` identities let the SFU cluster the social graph by co-membership.
//!
//! Every identity is now `{prefix}{base64url(siv ‖ ct ‖ tag)}`, keyed per
//! LOGICAL ROOM. Two rooms give the same user two unrelated identities.
//!
//! Encrypted, not a MAC: identities must resolve back to users with no candidate list.
//!
//! Only the DS holds the key ([`PseudonymKey`]: the DS-only `POLLIS_PSEUDONYM_KEY`, #2311,
//! or the legacy keying from `LIVEKIT_API_SECRET` until it is set); clients resolve via
//! `POST /v1/livekit/identities`.
//!
//! ## Construction
//!
//! Deterministic SIV-shaped AEAD from HMAC-SHA256 only:
//!
//! ```text
//! root  = HMAC(K_p, LABEL ‖ len(room) ‖ room)             # per logical room
//!         K_p = HKDF-SHA256(POLLIS_PSEUDONYM_KEY, info="…participant-pseudonym")
//!               (legacy keying: K_p = LIVEKIT_API_SECRET)
//! k_siv = HMAC(root, "siv")   k_enc = HMAC(root, "enc")   k_tag = HMAC(root, "tag")
//!
//! siv   = HMAC(k_siv, kind ‖ lp(user_id) ‖ lp(device_id))[..8]
//! ks    = HMAC(k_enc, siv ‖ be32(counter))                # keystream, HKDF-Expand shaped
//! ct    = user_id ⊕ ks
//! tag   = HMAC(k_tag, kind ‖ siv ‖ ct)[..4]
//! ```
//!
//! `siv` is a PRF of plaintext + device: equal inputs, one identity; unequal, never a shared keystream.
//!
//! `tag` makes a hostile SFU's fabricated identity fail to resolve.
//!
//! The SFU still sees room sizes, and a returning participant within one room (stable pseudonyms).

use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::pseudonym_key::PseudonymKey;

type HmacSha256 = Hmac<Sha256>;

/// Domain separation from [`crate::room_id`]. Under the legacy keying both derive from
/// the same secret and the distinct labels keep them apart; under `POLLIS_PSEUDONYM_KEY`
/// each already has its own HKDF expansion and the label is kept unchanged.
const PARTICIPANT_LABEL: &[u8] = b"pollis-livekit-participant-pseudonym-v1";

/// Synthetic-IV width in bytes; a 2^-64 collision would only make two devices evict each other.
const SIV_LEN: usize = 8;

/// Authentication-tag width in bytes; 2^-32 forgery odds suffice to reject fabrications.
const TAG_LEN: usize = 4;

/// The capability class, the ONE thing legible to LiveKit (a 2-char prefix): both ends route on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticipantKind {
    /// Data-only realtime / inbox connection.
    Realtime,
    /// Voice participant.
    Voice,
    /// Screenshare-receive client; no data channel.
    View,
}

impl ParticipantKind {
    /// Parse the `kind` field of a token request; unknown/absent → `Realtime`.
    pub fn from_wire(kind: Option<&str>) -> Self {
        match kind {
            Some("voice") => Self::Voice,
            Some("view") => Self::View,
            _ => Self::Realtime,
        }
    }

    /// The 2-character identity prefix. Fixed width so the split back out is
    /// unambiguous even though `-` is in the base64url alphabet.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Realtime => "d-",
            Self::Voice => "v-",
            Self::View => "w-",
        }
    }

    fn from_prefix(prefix: &str) -> Option<Self> {
        match prefix {
            "d-" => Some(Self::Realtime),
            "v-" => Some(Self::Voice),
            "w-" => Some(Self::View),
            _ => None,
        }
    }

    /// Mixed into `siv` and `tag` so a user's kinds aren't re-prefixings of each other.
    fn label(self) -> u8 {
        match self {
            Self::Realtime => 1,
            Self::Voice => 2,
            Self::View => 3,
        }
    }
}

/// Internal LiveKit participants the DS itself connects as. Never pseudonymised
/// — they are not people, and both ends filter on these exact strings.
pub const INTERNAL_IDENTITIES: [&str; 3] = ["server", "pollis-backend", "pollis-ds"];

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC accepts a key of any length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// Length-prefix a field so distinct `(user, device)` splits can't share a MAC input.
fn lp(out: &mut Vec<u8>, field: &[u8]) {
    out.extend_from_slice(&(field.len() as u64).to_be_bytes());
    out.extend_from_slice(field);
}

/// Per-logical-room keys: what makes identities unlinkable ACROSS rooms.
fn room_keys(key: &PseudonymKey, logical_room: &str) -> ([u8; 32], [u8; 32], [u8; 32]) {
    let mut input = Vec::with_capacity(PARTICIPANT_LABEL.len() + 8 + logical_room.len());
    input.extend_from_slice(PARTICIPANT_LABEL);
    lp(&mut input, logical_room.as_bytes());
    let root = mac(key.participant_key(), &[&input]);
    (
        mac(&root, &[b"siv"]),
        mac(&root, &[b"enc"]),
        mac(&root, &[b"tag"]),
    )
}

/// HMAC-as-PRG keystream, the HKDF-Expand shape: successive counter blocks under
/// `k_enc`, seeded by the synthetic IV.
fn keystream(k_enc: &[u8; 32], siv: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 32);
    let mut counter: u32 = 0;
    while out.len() < len {
        out.extend_from_slice(&mac(k_enc, &[siv, &counter.to_be_bytes()]));
        counter += 1;
    }
    out.truncate(len);
    out
}

/// Build the opaque identity LiveKit sees for `(user_id, device_id)` in
/// `logical_room`.
///
/// `device_id` may be empty (legacy); the identity then just doesn't tell devices apart.
pub fn participant_pseudonym(
    key: &PseudonymKey,
    logical_room: &str,
    user_id: &str,
    device_id: &str,
    kind: ParticipantKind,
) -> String {
    let (k_siv, k_enc, k_tag) = room_keys(key, logical_room);

    let mut siv_input = vec![kind.label()];
    lp(&mut siv_input, user_id.as_bytes());
    lp(&mut siv_input, device_id.as_bytes());
    let siv = &mac(&k_siv, &[&siv_input])[..SIV_LEN];

    let ks = keystream(&k_enc, siv, user_id.len());
    let ct: Vec<u8> = user_id.as_bytes().iter().zip(ks).map(|(b, k)| b ^ k).collect();

    let tag = &mac(&k_tag, &[&[kind.label()], siv, &ct])[..TAG_LEN];

    let mut body = Vec::with_capacity(SIV_LEN + ct.len() + TAG_LEN);
    body.extend_from_slice(siv);
    body.extend_from_slice(&ct);
    body.extend_from_slice(tag);

    format!(
        "{}{}",
        kind.prefix(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&body)
    )
}

/// Recover `(user_id, kind)` from an identity minted for `logical_room`.
///
/// `None` for anything this key did not produce; callers leave it unattributed.
pub fn resolve_participant(
    key: &PseudonymKey,
    logical_room: &str,
    identity: &str,
) -> Option<(String, ParticipantKind)> {
    if identity.len() < 2 || !identity.is_char_boundary(2) {
        return None;
    }
    let (prefix, blob) = identity.split_at(2);
    let kind = ParticipantKind::from_prefix(prefix)?;

    let body = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(blob)
        .ok()?;
    if body.len() < SIV_LEN + TAG_LEN {
        return None;
    }
    let (siv, rest) = body.split_at(SIV_LEN);
    let (ct, tag) = rest.split_at(rest.len() - TAG_LEN);

    let (_, k_enc, k_tag) = room_keys(key, logical_room);

    let expected = &mac(&k_tag, &[&[kind.label()], siv, ct])[..TAG_LEN];
    if expected.ct_eq(tag).unwrap_u8() != 1 {
        return None;
    }

    let ks = keystream(&k_enc, siv, ct.len());
    let plain: Vec<u8> = ct.iter().zip(ks).map(|(b, k)| b ^ k).collect();
    let user_id = String::from_utf8(plain).ok()?;
    Some((user_id, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Voice identity of (USER, DEV) in ROOM under the legacy keying, from Python.
    const LEGACY_VECTOR: &str = "v-laXkiIYs7_qqvuzflE0aY3JMFTa2rnkSCk25AuiG0cu8ran9iBI";

    fn k() -> PseudonymKey {
        PseudonymKey::legacy("test-api-secret")
    }
    const ROOM: &str = "01KZVDFR5Z9DKJ27YN91S3KS6N";
    const USER: &str = "01KZT7RW4RXQGT943Q05C7NW8A";
    const DEV: &str = "01KZT7RW4RXQGT943Q05C7NW8B";

    fn v(room: &str, user: &str, device: &str) -> String {
        participant_pseudonym(&k(), room, user, device, ParticipantKind::Voice)
    }

    /// The acceptance criterion from #836: no raw user id and no raw device id
    /// ever reaches LiveKit as a participant identity, for ANY kind.
    #[test]
    fn never_leaks_the_user_or_device_id() {
        for kind in [
            ParticipantKind::Realtime,
            ParticipantKind::Voice,
            ParticipantKind::View,
        ] {
            let id = participant_pseudonym(&k(), ROOM, USER, DEV, kind);
            assert!(!id.contains(USER), "identity must not embed the user id: {id}");
            assert!(!id.contains(DEV), "identity must not embed the device id: {id}");
            assert!(!id.contains(ROOM), "identity must not embed the room: {id}");
            assert!(id.starts_with(kind.prefix()));
            // Short enough to stay a comfortable LiveKit identity: 2 + b64(8+26+4).
            assert!(id.len() <= 64, "identity unexpectedly long ({}): {id}", id.len());
        }
    }

    /// Round-trips, or the roster cannot attribute anyone.
    #[test]
    fn resolves_back_to_the_user_and_kind() {
        for kind in [
            ParticipantKind::Realtime,
            ParticipantKind::Voice,
            ParticipantKind::View,
        ] {
            let id = participant_pseudonym(&k(), ROOM, USER, DEV, kind);
            assert_eq!(
                resolve_participant(&k(), ROOM, &id),
                Some((USER.to_string(), kind))
            );
        }
    }

    /// Stable for a given secret — a reconnect must land on the identity LiveKit
    /// already has, or the stale participant lingers beside the new one.
    #[test]
    fn stable_within_a_room() {
        assert_eq!(v(ROOM, USER, DEV), v(ROOM, USER, DEV));
    }

    /// The point of the ticket: one user's identity in two rooms must not be
    /// relatable, or co-membership clustering survives.
    #[test]
    fn unlinkable_across_rooms() {
        let a = v("room-a", USER, DEV);
        let b = v("room-b", USER, DEV);
        assert_ne!(a, b);
        // And room A's key must not resolve room B's identity.
        assert_eq!(resolve_participant(&k(), "room-a", &b), None);
    }

    /// #140: a user's two devices must remain distinct participants, or the
    /// second one evicts the first on the SFU.
    #[test]
    fn devices_of_one_user_stay_distinct() {
        let a = v(ROOM, USER, "dev-a");
        let b = v(ROOM, USER, "dev-b");
        assert_ne!(a, b);
        // …while still resolving to the same person.
        assert_eq!(resolve_participant(&k(), ROOM, &a).unwrap().0, USER);
        assert_eq!(resolve_participant(&k(), ROOM, &b).unwrap().0, USER);
    }

    /// The three kinds must not be re-prefixings of one another, or the SFU can
    /// link a user's voice and data connections by comparing the tail.
    #[test]
    fn kinds_are_independent_strings() {
        let voice = participant_pseudonym(&k(), ROOM, USER, DEV, ParticipantKind::Voice);
        let realtime = participant_pseudonym(&k(), ROOM, USER, DEV, ParticipantKind::Realtime);
        let view = participant_pseudonym(&k(), ROOM, USER, DEV, ParticipantKind::View);
        assert_ne!(voice[2..], realtime[2..]);
        assert_ne!(voice[2..], view[2..]);
        assert_ne!(realtime[2..], view[2..]);
    }

    /// Distinct users must not collide, or their audio is attributed to one tile.
    #[test]
    fn distinct_users_do_not_collide() {
        assert_ne!(v(ROOM, "u1", DEV), v(ROOM, "u2", DEV));
        // Length-prefixing guards the concatenation ambiguity: ("ab","c") and
        // ("a","bc") must not share a MAC input.
        assert_ne!(v(ROOM, "ab", "c"), v(ROOM, "a", "bc"));
    }

    /// Rotating the LiveKit API secret re-keys identities.
    #[test]
    fn rekeys_with_the_secret() {
        assert_ne!(
            participant_pseudonym(&k(), ROOM, USER, DEV, ParticipantKind::Voice),
            participant_pseudonym(&PseudonymKey::legacy("other-secret"), ROOM, USER, DEV, ParticipantKind::Voice)
        );
    }

    /// A hostile SFU inventing a participant must fail to resolve rather than
    /// decrypt to a plausible user id that gets used as a database key.
    #[test]
    fn rejects_forged_and_malformed_identities() {
        let good = v(ROOM, USER, DEV);
        // Flip a ciphertext byte.
        let mut bytes = good.clone().into_bytes();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();
        assert_eq!(resolve_participant(&k(), ROOM, &tampered), None);

        for bad in [
            "",
            "v-",
            "v-!!!!",
            "x-abcdefgh",
            "server",
            "pollis-ds",
            USER,
            &format!("voice-{USER}:{DEV}"),
        ] {
            assert_eq!(resolve_participant(&k(), ROOM, bad), None, "accepted {bad:?}");
        }
    }

    /// The legacy keying is byte-for-byte what shipped before #2311 (vector computed
    /// independently in Python from the documented construction), so identities minted
    /// then still resolve during the overlap.
    #[test]
    fn legacy_keying_is_unchanged() {
        assert_eq!(v(ROOM, USER, DEV), LEGACY_VECTOR);
        assert_eq!(resolve_participant(&k(), ROOM, LEGACY_VECTOR).unwrap().0, USER);
    }

    /// Under the DS-only key an identity is a different string, and the two keyings
    /// never resolve each other's identities.
    #[test]
    fn keyings_do_not_cross_resolve() {
        let v2 = PseudonymKey::derive("a-ds-only-pseudonym-key-of-32-bytes!");
        let new = participant_pseudonym(&v2, ROOM, USER, DEV, ParticipantKind::Voice);
        let old = v(ROOM, USER, DEV);
        assert_ne!(new, old);
        assert_eq!(resolve_participant(&v2, ROOM, &new).unwrap().0, USER);
        assert_eq!(resolve_participant(&v2, ROOM, &old), None);
        assert_eq!(resolve_participant(&k(), ROOM, &new), None);
    }

    /// The legacy no-device path still round-trips, and does not collide with
    /// the same user on a real device.
    #[test]
    fn empty_device_is_supported_and_distinct() {
        let none = v(ROOM, USER, "");
        assert_eq!(resolve_participant(&k(), ROOM, &none).unwrap().0, USER);
        assert_ne!(none, v(ROOM, USER, DEV));
    }
}
