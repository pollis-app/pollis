//! A Discord move's secret channel's own ingest key (#2555).
//!
//! A channel private on Discord comes across as a secret channel, and its imported records are
//! sealed (`pollis-ingest-seal-v1`, the same hybrid as the group's ring) to a key derived from
//! the secret channel's own file key ring: `HKDF-SHA256(salt = DOMAIN, ikm = file key v,
//! info = channel id ‖ 0x00 ‖ v (i64 BE))`, read as an X25519 secret ‖ ML-KEM-768 seed. The ring
//! is wrapped under the channel's own MLS group, so only its members (and each later joiner,
//! through the ring's history) derive it; the group's other members, who hold the group's ingest
//! ring, cannot open those records whatever the DS serves them.
//!
//! The admin moving the channel derives the key from the ring's newest version when it creates
//! the channel, registers its public half with the DS (`/v1/ingest/channel-key`) and gives it to
//! the relay at configure. The relay seals to it for the whole move, as it does to the group's
//! newest key while no admin rotates it: a member removed from the channel can open what is
//! imported after the removal, which is the server's Discord content.

use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::commands::history_transfer::crypto::{receiver_publics, KEM_SECRET_LEN};

/// The derivation's salt: no other key in Pollis is derived from a file key with it.
pub const DOMAIN: &[u8] = b"pollis-ingest-channel-v1";

/// The channel's ingest secret (X25519 secret ‖ ML-KEM seed) from its file key `version`.
pub(crate) fn secret(file_key: &[u8], channel_id: &str, version: i64) -> Zeroizing<Vec<u8>> {
    let hk = Hkdf::<Sha256>::new(Some(DOMAIN), file_key);
    let mut info = Vec::with_capacity(channel_id.len() + 9);
    info.extend_from_slice(channel_id.as_bytes());
    info.push(0);
    info.extend_from_slice(&version.to_be_bytes());
    let mut out = Zeroizing::new(vec![0u8; KEM_SECRET_LEN]);
    hk.expand(&info, &mut out).expect("a KEM secret is a valid HKDF output length");
    out
}

/// Its public half: X25519 ‖ ML-KEM-768 encapsulation key, as the relay seals to.
pub(crate) fn public(secret: &[u8]) -> crate::error::Result<Vec<u8>> {
    let (x, kem) = receiver_publics(secret).map_err(|e| crate::error::Error::Other(anyhow::anyhow!("channel ingest key: {e:?}")))?;
    let mut out = Vec::with_capacity(x.len() + kem.len());
    out.extend_from_slice(&x);
    out.extend_from_slice(&kem);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::discord_move::seal::{self, RecordFields};

    fn fields<'a>(conversation: &'a str) -> RecordFields<'a> {
        RecordFields {
            group_id: "g1",
            record_id: "r1",
            conversation_id: conversation,
            kind: "message",
            target_id: None,
            quiet: true,
            sent_at_ms: 1,
        }
    }

    #[test]
    fn a_record_sealed_to_the_channel_key_opens_only_with_that_channel_and_version() {
        let file_key = [7u8; 32];
        let s = secret(&file_key, "chan-a", 2);
        let p = public(&s).unwrap();
        assert_eq!(p.len(), pollis_api::ingest::INGEST_PUBLIC_KEY_LEN);
        let sealed = seal::seal(&p, 2, &fields("chan-a"), b"hello").unwrap();
        assert_eq!(seal::open(&s, 2, &fields("chan-a"), &sealed).unwrap(), b"hello");
        // Another channel, another version, another file key: another key.
        for other in [secret(&file_key, "chan-b", 2), secret(&file_key, "chan-a", 3), secret(&[8u8; 32], "chan-a", 2)] {
            assert_ne!(&other[..], &s[..]);
            assert!(seal::open(&other, 2, &fields("chan-a"), &sealed).is_err());
        }
    }
}
