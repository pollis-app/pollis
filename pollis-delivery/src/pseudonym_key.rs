//! The keys behind the LiveKit room names ([`crate::room_id`]) and participant
//! identities ([`crate::participant_id`]).
//!
//! `POLLIS_PSEUDONYM_KEY` is the DS-only derivation root: it also keys the sign-in code
//! limit table (`otp.rs` `MailboxKey`, #2338) under its own HKDF label ([`mailbox_key_bytes`]).
//!
//! Both were keyed from `LIVEKIT_API_SECRET`, which the LiveKit server's own config also
//! holds (it verifies the JWTs with it). `POLLIS_PSEUDONYM_KEY` is a DS-only secret that
//! never goes to the SFU host; the room and participant keys are HKDF-SHA256 expansions
//! of it under distinct labels. `LIVEKIT_API_SECRET` then keys no pseudonym.
//!
//! ## Fail safe
//!
//! Unset (or unusable: shorter than [`MIN_KEY_LEN`], or equal to `LIVEKIT_API_SECRET`),
//! the DS keeps the legacy derivation exactly, so a deploy before the secret exists
//! changes nothing.
//!
//! ## Switching keys without splitting rooms
//!
//! Clients never derive a pseudonym: the room is inside the JWT the DS mints, and
//! identities resolve through `/v1/livekit/identities`. But a connected client stays in
//! the room its token named until it reconnects, so a key switch would leave it in the
//! old-named room while new joiners land in the new one. For an overlap window the DS
//! therefore mints under the CURRENT key only, and addresses both names for everything it
//! does server-side: wakes (`SendData`), evictions, rosters, room counts and identity
//! resolution. The previous key is the legacy derivation on the first switch, or
//! `POLLIS_PSEUDONYM_KEY_PREVIOUS` on a later rotation; `POLLIS_PSEUDONYM_OVERLAP_UNTIL`
//! (unix seconds) ends the window. Runbook: `docs/deployments.md`.

use hkdf::Hkdf;
use sha2::Sha256;

/// Shortest `POLLIS_PSEUDONYM_KEY` accepted: 32 bytes, e.g. `openssl rand -base64 32`.
pub const MIN_KEY_LEN: usize = 32;

/// HKDF salt: names the scheme, so this IKM used anywhere else yields unrelated keys.
const HKDF_SALT: &[u8] = b"pollis-livekit-pseudonym-key-v2";
/// HKDF info for the room-name key.
const ROOM_INFO: &[u8] = b"pollis-livekit-room-pseudonym";
/// HKDF info for the participant-identity key.
const PARTICIPANT_INFO: &[u8] = b"pollis-livekit-participant-pseudonym";
/// HKDF info for the sign-in code mailbox key (`otp.rs`, #2338). Not a LiveKit use:
/// `POLLIS_PSEUDONYM_KEY` is the DS-only derivation root, and each use has its own label.
const MAILBOX_INFO: &[u8] = b"pollis-otp-mailbox-key";

/// Why `key` cannot serve as `POLLIS_PSEUDONYM_KEY`, if it cannot: too short to be a
/// real secret, or the LiveKit secret again (which the LiveKit server also holds).
pub fn refusal(key: &str, api_secret: Option<&str>) -> Option<&'static str> {
    if key.len() < MIN_KEY_LEN {
        Some("shorter than 32 bytes")
    } else if api_secret == Some(key) {
        Some("equal to LIVEKIT_API_SECRET")
    } else {
        None
    }
}

/// The sign-in code mailbox key under the DS-only root: its own HKDF expansion, so it
/// shares nothing usable with the LiveKit pseudonym keys.
pub fn mailbox_key_bytes(secret: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(HKDF_SALT), secret.as_bytes())
        .expand(MAILBOX_INFO, &mut out)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    out
}

/// One pseudonym keying: the room-name key and the participant-identity key.
#[derive(Clone, PartialEq, Eq)]
pub struct PseudonymKey {
    room: Vec<u8>,
    participant: Vec<u8>,
}

impl std::fmt::Debug for PseudonymKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PseudonymKey(..)")
    }
}

impl PseudonymKey {
    /// The pre-#2311 keying: both derivations keyed straight from `LIVEKIT_API_SECRET`
    /// (each separated by its own label inside the MAC). Kept byte-for-byte so rooms
    /// named before the switch can still be addressed.
    pub fn legacy(api_secret: &str) -> Self {
        Self {
            room: api_secret.as_bytes().to_vec(),
            participant: api_secret.as_bytes().to_vec(),
        }
    }

    /// The DS-only keying: HKDF-SHA256 over `secret`, one expansion per use.
    pub fn derive(secret: &str) -> Self {
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), secret.as_bytes());
        let mut room = vec![0u8; 32];
        let mut participant = vec![0u8; 32];
        hk.expand(ROOM_INFO, &mut room)
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        hk.expand(PARTICIPANT_INFO, &mut participant)
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        Self { room, participant }
    }

    /// HMAC key for room names.
    pub(crate) fn room_key(&self) -> &[u8] {
        &self.room
    }

    /// HMAC root key for participant identities.
    pub(crate) fn participant_key(&self) -> &[u8] {
        &self.participant
    }
}

/// Where the current key came from, for the startup line and `/v1/ops`-style reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// `POLLIS_PSEUDONYM_KEY` is set and usable.
    PseudonymKey,
    /// Unset: the legacy derivation from `LIVEKIT_API_SECRET`.
    LegacyUnset,
    /// Set but refused (too short, or equal to `LIVEKIT_API_SECRET`): legacy derivation.
    LegacyRefused(&'static str),
}

/// The keys in force: the one tokens are minted under, and an optional previous one the
/// DS still addresses during an overlap.
#[derive(Debug, Clone)]
pub struct PseudonymKeys {
    current: PseudonymKey,
    previous: Option<PseudonymKey>,
    source: KeySource,
    overlap_until: Option<u64>,
}

impl PseudonymKeys {
    /// Resolve the keys from the raw config values. Never fails: anything unusable
    /// falls back to the legacy keying, which is today's behaviour.
    pub fn resolve(
        api_secret: &str,
        key: Option<&str>,
        previous: Option<&str>,
        overlap_until: Option<u64>,
    ) -> Self {
        let refused = |k: &str| refusal(k, Some(api_secret));
        let Some(key) = key else {
            return Self::legacy_only(api_secret, KeySource::LegacyUnset);
        };
        if let Some(why) = refused(key) {
            return Self::legacy_only(api_secret, KeySource::LegacyRefused(why));
        }
        let previous = match previous {
            // A previous key that is unusable or the same as the current one adds
            // nothing; the legacy keying is then the only sensible predecessor.
            Some(p) if refused(p).is_none() && p != key => PseudonymKey::derive(p),
            _ => PseudonymKey::legacy(api_secret),
        };
        Self {
            current: PseudonymKey::derive(key),
            previous: Some(previous),
            source: KeySource::PseudonymKey,
            overlap_until,
        }
    }

    fn legacy_only(api_secret: &str, source: KeySource) -> Self {
        Self {
            current: PseudonymKey::legacy(api_secret),
            previous: None,
            source,
            overlap_until: None,
        }
    }

    /// The key tokens are minted under.
    pub fn current(&self) -> &PseudonymKey {
        &self.current
    }

    /// Where the current key came from.
    pub fn source(&self) -> KeySource {
        self.source
    }

    /// When the overlap ends (unix seconds), if it has an end.
    pub fn overlap_until(&self) -> Option<u64> {
        self.overlap_until
    }

    /// The previous key, while the overlap window is open at `now` (unix seconds).
    pub fn previous_at(&self, now: u64) -> Option<&PseudonymKey> {
        let open = self.overlap_until.is_none_or(|until| now < until);
        self.previous.as_ref().filter(|_| open)
    }

    /// Every key the DS addresses at `now`, current first.
    pub fn active_at(&self, now: u64) -> Vec<&PseudonymKey> {
        let mut out = vec![&self.current];
        out.extend(self.previous_at(now));
        out
    }

    /// [`Self::active_at`] for the wall clock.
    pub fn active(&self) -> Vec<&PseudonymKey> {
        self.active_at(crate::util::now_unix())
    }

    /// One line for the startup log; names no key material.
    pub fn describe(&self) -> String {
        let now = crate::util::now_unix();
        match self.source {
            KeySource::LegacyUnset => "legacy (POLLIS_PSEUDONYM_KEY unset; keyed from LIVEKIT_API_SECRET)".into(),
            KeySource::LegacyRefused(why) => {
                format!("legacy (POLLIS_PSEUDONYM_KEY refused: {why}; keyed from LIVEKIT_API_SECRET)")
            }
            KeySource::PseudonymKey => match (self.previous_at(now).is_some(), self.overlap_until) {
                (true, Some(until)) => format!("POLLIS_PSEUDONYM_KEY; previous key still addressed until {until}"),
                (true, None) => "POLLIS_PSEUDONYM_KEY; previous key still addressed (no POLLIS_PSEUDONYM_OVERLAP_UNTIL set)".into(),
                (false, _) => "POLLIS_PSEUDONYM_KEY; overlap ended".into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &str = "livekit-api-secret-livekit-api-secret";
    const KEY: &str = "pseudonym-key-pseudonym-key-pseudonym-key";
    const KEY2: &str = "another-pseudonym-key-another-pseudonym-key";

    /// The fail-safe: with no key configured the DS keys exactly as it always did.
    #[test]
    fn unset_key_is_the_legacy_keying() {
        let keys = PseudonymKeys::resolve(API, None, None, None);
        assert_eq!(keys.current(), &PseudonymKey::legacy(API));
        assert_eq!(keys.source(), KeySource::LegacyUnset);
        assert!(keys.previous_at(0).is_none());
        assert_eq!(keys.active_at(0).len(), 1);
    }

    /// A key too short to be a real secret, or one that is just the LiveKit secret
    /// again, is refused rather than used.
    #[test]
    fn weak_or_reused_keys_are_refused() {
        let short = PseudonymKeys::resolve(API, Some("short"), None, None);
        assert_eq!(short.current(), &PseudonymKey::legacy(API));
        assert!(matches!(short.source(), KeySource::LegacyRefused(_)));

        let same = PseudonymKeys::resolve(API, Some(API), None, None);
        assert_eq!(same.current(), &PseudonymKey::legacy(API));
        assert!(matches!(same.source(), KeySource::LegacyRefused(_)));
    }

    /// The point of the ticket: with the key set, neither derivation depends on the
    /// LiveKit secret any more.
    #[test]
    fn configured_key_does_not_depend_on_the_livekit_secret() {
        let a = PseudonymKeys::resolve(API, Some(KEY), None, None);
        let b = PseudonymKeys::resolve("some-other-livekit-secret-entirely", Some(KEY), None, None);
        assert_eq!(a.current(), b.current());
        assert_ne!(a.current(), &PseudonymKey::legacy(API));
        assert_eq!(a.source(), KeySource::PseudonymKey);
    }

    /// Rooms and participants get distinct keys, and neither is the raw secret.
    #[test]
    fn room_and_participant_keys_are_domain_separated() {
        let k = PseudonymKey::derive(KEY);
        assert_ne!(k.room_key(), k.participant_key());
        assert_ne!(k.room_key(), KEY.as_bytes());
        assert_eq!(k.room_key().len(), 32);
        assert_eq!(k.participant_key().len(), 32);
    }

    /// First switch: the previous key is the legacy keying, addressed until the
    /// overlap ends, and never after.
    #[test]
    fn first_switch_overlaps_with_the_legacy_keying() {
        let keys = PseudonymKeys::resolve(API, Some(KEY), None, Some(1_000));
        assert_eq!(keys.previous_at(999), Some(&PseudonymKey::legacy(API)));
        assert_eq!(keys.active_at(999).len(), 2);
        assert!(keys.previous_at(1_000).is_none());
        assert_eq!(keys.active_at(1_000), vec![keys.current()]);
    }

    /// No end set: the overlap stays open (safe default — nobody is split off).
    #[test]
    fn overlap_without_an_end_stays_open() {
        let keys = PseudonymKeys::resolve(API, Some(KEY), None, None);
        assert!(keys.previous_at(u64::MAX).is_some());
    }

    /// A later rotation names the retired key as the previous one.
    #[test]
    fn later_rotation_overlaps_with_the_named_previous_key() {
        let keys = PseudonymKeys::resolve(API, Some(KEY2), Some(KEY), None);
        assert_eq!(keys.current(), &PseudonymKey::derive(KEY2));
        assert_eq!(keys.previous_at(0), Some(&PseudonymKey::derive(KEY)));
        // A previous equal to the current one is meaningless; fall back to legacy.
        let same = PseudonymKeys::resolve(API, Some(KEY), Some(KEY), None);
        assert_eq!(same.previous_at(0), Some(&PseudonymKey::legacy(API)));
    }

    /// The mailbox key is its own expansion: not the room or participant key.
    #[test]
    fn mailbox_key_is_domain_separated() {
        let k = PseudonymKey::derive(KEY);
        let m = mailbox_key_bytes(KEY);
        assert_ne!(&m[..], k.room_key());
        assert_ne!(&m[..], k.participant_key());
        assert_eq!(m, mailbox_key_bytes(KEY));
        assert_ne!(m, mailbox_key_bytes(KEY2));
    }

    /// The startup line never prints key material.
    #[test]
    fn describe_names_no_secret() {
        for keys in [
            PseudonymKeys::resolve(API, None, None, None),
            PseudonymKeys::resolve(API, Some("short"), None, None),
            PseudonymKeys::resolve(API, Some(KEY), None, Some(5)),
            PseudonymKeys::resolve(API, Some(KEY2), Some(KEY), None),
        ] {
            let line = keys.describe();
            for secret in [API, KEY, KEY2] {
                assert!(!line.contains(secret), "{line}");
            }
            assert!(!format!("{keys:?}").contains(KEY));
        }
    }
}
