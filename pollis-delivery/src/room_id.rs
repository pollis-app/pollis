//! Pseudonymous LiveKit room names (#828).
//!
//! Raw ids as room names would hand the SFU operator a map of who is in which conversation,
//! so the DS authorizes the logical name and only the pseudonym reaches LiveKit.
//! Keyed by [`PseudonymKey`]: the DS-only `POLLIS_PSEUDONYM_KEY` (#2311), or, until that is
//! set, the legacy keying from `LIVEKIT_API_SECRET`. Stable, not rotated.
//! Participant identities: [`crate::participant_id`].

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::pseudonym_key::PseudonymKey;

type HmacSha256 = Hmac<Sha256>;

/// Domain separation. Under the legacy keying the MAC key is the secret that signs
/// LiveKit JWTs, so the label keeps the two uses apart; under `POLLIS_PSEUDONYM_KEY`
/// the key is already a room-only HKDF expansion and the label is kept unchanged.
const ROOM_LABEL: &[u8] = b"pollis-livekit-room-pseudonym-v1";

/// Truncation width in hex characters (128 bits).
const ROOM_HEX_LEN: usize = 32;

/// Map a **logical** room name to the opaque name LiveKit actually sees.
///
/// Authorization happens on the logical name; only the return value crosses to LiveKit.
pub fn room_pseudonym(key: &PseudonymKey, logical_room: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(key.room_key())
        .expect("HMAC accepts a key of any length");
    mac.update(ROOM_LABEL);
    // Length-prefix the label/input boundary so no two distinct logical names can
    // ever produce the same MAC input by concatenation.
    mac.update(&(logical_room.len() as u64).to_be_bytes());
    mac.update(logical_room.as_bytes());
    let digest = mac.finalize().into_bytes();

    let mut out = String::with_capacity(2 + ROOM_HEX_LEN);
    out.push_str("r-");
    for b in digest.iter() {
        if out.len() >= 2 + ROOM_HEX_LEN {
            break;
        }
        out.push_str(&format!("{b:02x}"));
    }
    out.truncate(2 + ROOM_HEX_LEN);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Computed independently of this code (Python `hmac`) from the pre-#2311 formula.
    const LEGACY_VECTOR: &str = "r-c3e018542d5b0ae656b82757bc94ac90";

    fn k() -> PseudonymKey {
        PseudonymKey::legacy("test-api-secret")
    }

    /// The acceptance criterion from #828: no raw conversation id, and no user id,
    /// ever reaches LiveKit as a room name.
    #[test]
    fn never_leaks_the_logical_name() {
        let conv = "01KZVDFR5Z9DKJ27YN91S3KS6N";
        let inbox = "inbox-01KZT7RW4RXQGT943Q05C7NW8A";
        for logical in [conv, inbox, "call-01KZVDFRKW2957R7VK81MY0T2G"] {
            let room = room_pseudonym(&k(), logical);
            assert!(!room.contains(logical), "pseudonym must not embed the logical name");
            // Also reject the bare id inside a prefixed logical name (`inbox-<id>`).
            let bare = logical.rsplit('-').next().unwrap();
            assert!(!room.contains(bare), "pseudonym must not embed the raw id");
            assert!(room.starts_with("r-"));
            assert_eq!(room.len(), 2 + ROOM_HEX_LEN);
            assert!(room[2..].chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    /// Deterministic, or two members of one conversation land in different rooms.
    #[test]
    fn stable_for_a_given_secret() {
        assert_eq!(room_pseudonym(&k(), "conv-a"), room_pseudonym(&k(), "conv-a"));
    }

    /// Distinct conversations must not collide, or their traffic merges.
    #[test]
    fn distinct_logical_rooms_do_not_collide() {
        assert_ne!(room_pseudonym(&k(), "conv-a"), room_pseudonym(&k(), "conv-b"));
        // The length-prefix guards the concatenation ambiguity: without it
        // ("ab","c") and ("a","bc") could share a MAC input.
        assert_ne!(room_pseudonym(&k(), "ab"), room_pseudonym(&k(), "a\u{0}b"));
    }

    /// Re-keying changes every name.
    #[test]
    fn rekeys_with_the_secret() {
        assert_ne!(room_pseudonym(&k(), "conv-a"), room_pseudonym(&PseudonymKey::legacy("other-secret"), "conv-a"));
    }

    /// The legacy keying is byte-for-byte what shipped before #2311: rooms named then
    /// must still be addressable during the overlap.
    #[test]
    fn legacy_keying_is_unchanged() {
        assert_eq!(
            room_pseudonym(&k(), "01KZVDFR5Z9DKJ27YN91S3KS6N"),
            LEGACY_VECTOR
        );
    }

    /// The DS-only key names rooms differently from the legacy keying, in the same
    /// shape and at the same 128-bit width.
    #[test]
    fn pseudonym_key_names_rooms_independently_of_the_livekit_secret() {
        let v2 = PseudonymKey::derive("a-ds-only-pseudonym-key-of-32-bytes!");
        let room = room_pseudonym(&v2, "conv-a");
        assert_ne!(room, room_pseudonym(&k(), "conv-a"));
        assert!(room.starts_with("r-"));
        assert_eq!(room.len(), 2 + ROOM_HEX_LEN);
    }

    /// A group id and the inbox of a user with the same ULID must not collide.
    #[test]
    fn prefixes_are_distinguished() {
        let id = "01KZVDFR5Z9DKJ27YN91S3KS6N";
        assert_ne!(room_pseudonym(&k(), id), room_pseudonym(&k(), &format!("inbox-{id}")));
    }
}
