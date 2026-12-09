//! Join links (#2401): `https://<server>/join#<secret>`, the one way into a self-hosted server.
//!
//! The link reaches an app as a browser page on the server (its "Open in Pollis" button carries
//! the same secret as `pollis://join/<host[:port]>#<secret>`), a QR code, or text pasted into the
//! app or `pollis join <link>`. The secret rides in the fragment, which a browser never sends to
//! the server.
//!
//! The secret is unpadded base64url of:
//!
//! | bytes | what |
//! |---|---|
//! | 1 | format, [`JOIN_SECRET_FORMAT`] |
//! | 1 | flags: [`FLAG_CERT`], [`FLAG_INVITE`]; every other bit 0 |
//! | 32 | [`IdentityDigest`] of the server's identity key |
//! | 32 | SHA-256 of its TLS leaf certificate, when [`FLAG_CERT`] |
//! | 16–64 | a single-use sign-up pass ([`InvitePass`]), when [`FLAG_INVITE`]: the rest |
//!
//! The identity digest is always there: a join link pins the server it was made for from the
//! first request, rather than trusting whatever answers at the address first (#2400). That key
//! vouches for the server's deployment document, which names its transparency log (#2407).
//!
//! Both the server, which makes links, and the apps, which read them, use this module; the
//! apps' host checks are in `pollis-core`.

use std::fmt;

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use crate::deployment::{IdentityKey, InvalidValue};

/// The path a join link names on its server.
pub const JOIN_PATH: &str = "/join";

/// The app-link form of a join link, which an "Open in Pollis" button uses: this, then the
/// server's `host[:port]`, then `#<secret>`. Always HTTPS.
pub const APP_LINK_PREFIX: &str = "pollis://join/";

/// The only secret format this build writes or reads.
pub const JOIN_SECRET_FORMAT: u8 = 1;

/// The secret pins the server's certificate.
pub const FLAG_CERT: u8 = 0b01;

/// The secret carries a sign-up pass.
pub const FLAG_INVITE: u8 = 0b10;

/// Bounds on an [`InvitePass`], in bytes.
pub const INVITE_MIN_LEN: usize = 16;
pub const INVITE_MAX_LEN: usize = 64;

/// Domain separation for [`IdentityDigest::of`].
const IDENTITY_DIGEST_CONTEXT: &[u8] = b"pollis-server-identity-digest-v1\0";

/// A server's identity key, shortened to fit a link: SHA-256 over a context string and the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdentityDigest(pub [u8; 32]);

impl IdentityDigest {
    /// The digest of `key`.
    pub fn of(key: &IdentityKey) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(IDENTITY_DIGEST_CONTEXT);
        hasher.update(key.bytes());
        Self(hasher.finalize().into())
    }
}

impl fmt::Debug for IdentityDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IdentityDigest({})", hex_string(&self.0))
    }
}

/// A single-use sign-up pass (#2403). Opaque to the app, which hands it to the server when it
/// signs up; never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct InvitePass(Vec<u8>);

impl InvitePass {
    /// The pass in `bytes`, or why it is refused.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, InvalidValue> {
        if !(INVITE_MIN_LEN..=INVITE_MAX_LEN).contains(&bytes.len()) {
            return Err(InvalidValue("a sign-up pass is not 16 to 64 bytes"));
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The pass as unpadded base64url, how a request carries it.
    pub fn to_wire(&self) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&self.0)
    }

    /// A pass from [`Self::to_wire`]'s form.
    pub fn from_wire(raw: &str) -> Result<Self, InvalidValue> {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw.trim())
            .map_err(|_| InvalidValue("a sign-up pass is not unpadded base64url"))?;
        Self::from_bytes(&bytes)
    }
}

impl fmt::Debug for InvitePass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InvitePass(..)")
    }
}

/// What a join link's fragment carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinSecret {
    /// The server's identity key, as a digest.
    pub identity: IdentityDigest,
    /// SHA-256 of the server's TLS leaf certificate, for a certificate the device does not
    /// already trust.
    pub cert_sha256: Option<[u8; 32]>,
    /// A sign-up pass, for an invite.
    pub invite: Option<InvitePass>,
}

impl JoinSecret {
    /// The secret as a fragment: unpadded base64url.
    pub fn encode(&self) -> String {
        let mut flags = 0u8;
        let mut bytes = Vec::with_capacity(2 + 32 + 32 + INVITE_MAX_LEN);
        if self.cert_sha256.is_some() {
            flags |= FLAG_CERT;
        }
        if self.invite.is_some() {
            flags |= FLAG_INVITE;
        }
        bytes.push(JOIN_SECRET_FORMAT);
        bytes.push(flags);
        bytes.extend_from_slice(&self.identity.0);
        if let Some(cert) = &self.cert_sha256 {
            bytes.extend_from_slice(cert);
        }
        if let Some(invite) = &self.invite {
            bytes.extend_from_slice(invite.as_bytes());
        }
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    /// The secret in a fragment, or why it is refused. Refuses an unknown format or flag, a
    /// short read, and bytes left over that no flag accounts for.
    pub fn decode(raw: &str) -> Result<Self, InvalidValue> {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw.trim())
            .map_err(|_| InvalidValue("a join secret is not unpadded base64url"))?;
        let (header, rest) = bytes
            .split_first_chunk::<2>()
            .ok_or(InvalidValue("a join secret is too short"))?;
        let [format, flags] = *header;
        if format != JOIN_SECRET_FORMAT {
            return Err(InvalidValue("a join secret in a format this build does not read"));
        }
        if flags & !(FLAG_CERT | FLAG_INVITE) != 0 {
            return Err(InvalidValue("a join secret with an unknown flag"));
        }
        let (identity, rest) = rest
            .split_first_chunk::<32>()
            .ok_or(InvalidValue("a join secret is too short"))?;
        let (cert_sha256, rest) = if flags & FLAG_CERT != 0 {
            let (cert, rest) = rest
                .split_first_chunk::<32>()
                .ok_or(InvalidValue("a join secret is too short"))?;
            (Some(*cert), rest)
        } else {
            (None, rest)
        };
        let invite = if flags & FLAG_INVITE != 0 {
            Some(InvitePass::from_bytes(rest)?)
        } else if rest.is_empty() {
            None
        } else {
            return Err(InvalidValue("a join secret with bytes left over"));
        };
        Ok(Self { identity: IdentityDigest(*identity), cert_sha256, invite })
    }

    /// The join link for a server at `origin` (`https://host[:port]`).
    pub fn link(&self, origin: &str) -> String {
        format!("{}{JOIN_PATH}#{}", origin.trim_end_matches('/'), self.encode())
    }

    /// The app-link form for a server at `origin`; `None` unless `origin` is `https://`, the
    /// only scheme an app link names.
    pub fn app_link(&self, origin: &str) -> Option<String> {
        let authority = origin.trim_end_matches('/').strip_prefix("https://")?;
        Some(format!("{APP_LINK_PREFIX}{authority}#{}", self.encode()))
    }
}

fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deployment::IDENTITY_KEY_LEN;

    fn secret(cert: bool, invite: bool) -> JoinSecret {
        JoinSecret {
            identity: IdentityDigest([7; 32]),
            cert_sha256: cert.then_some([9; 32]),
            invite: invite.then(|| InvitePass::from_bytes(&[5; 24]).unwrap()),
        }
    }

    #[test]
    fn every_combination_round_trips() {
        for (cert, invite) in [(false, false), (true, false), (false, true), (true, true)] {
            let s = secret(cert, invite);
            assert_eq!(JoinSecret::decode(&s.encode()).unwrap(), s, "cert={cert} invite={invite}");
        }
    }

    #[test]
    fn the_secret_is_url_safe_and_short_enough_for_a_qr_code() {
        let encoded = secret(true, true).encode();
        assert!(encoded.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        let max = secret(true, false).encode().len() + INVITE_MAX_LEN.div_ceil(3) * 4;
        assert!(max <= 180, "{max}");
    }

    #[test]
    fn a_malformed_secret_is_refused() {
        let good = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(secret(true, true).encode())
            .unwrap();
        let enc = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        let mut other_format = good.clone();
        other_format[0] = 2;
        let mut unknown_flag = good.clone();
        unknown_flag[1] |= 0b100;
        let mut no_invite_flag = good.clone();
        no_invite_flag[1] = FLAG_CERT;
        let cases = [
            ("empty", String::new()),
            ("padded", format!("{}=", secret(false, false).encode())),
            ("not base64", "!!!".into()),
            ("other format", enc(&other_format)),
            ("unknown flag", enc(&unknown_flag)),
            ("short identity", enc(&good[..20])),
            ("short certificate", enc(&good[..2 + 32 + 10])),
            ("short invite", enc(&good[..2 + 32 + 32 + INVITE_MIN_LEN - 1])),
            ("long invite", enc(&[good.clone(), vec![1; INVITE_MAX_LEN]].concat())),
            ("leftover bytes", enc(&no_invite_flag)),
        ];
        for (what, raw) in cases {
            assert!(JoinSecret::decode(&raw).is_err(), "{what}");
        }
    }

    #[test]
    fn links_name_the_join_path_and_the_app_link_only_https() {
        let s = secret(false, false);
        assert_eq!(s.link("https://chat.acme.lan:8443/"), format!("https://chat.acme.lan:8443/join#{}", s.encode()));
        assert_eq!(
            s.app_link("https://chat.acme.lan:8443").unwrap(),
            format!("pollis://join/chat.acme.lan:8443#{}", s.encode())
        );
        assert_eq!(s.app_link("http://localhost:8080"), None);
    }

    #[test]
    fn the_identity_digest_is_domain_separated_and_key_bound() {
        let a = IdentityKey::from_bytes(&[1; IDENTITY_KEY_LEN]).unwrap();
        let b = IdentityKey::from_bytes(&[2; IDENTITY_KEY_LEN]).unwrap();
        assert_ne!(IdentityDigest::of(&a), IdentityDigest::of(&b));
        let plain: [u8; 32] = Sha256::digest([1u8; IDENTITY_KEY_LEN]).into();
        assert_ne!(IdentityDigest::of(&a).0, plain);
    }

    #[test]
    fn an_invite_pass_never_prints_and_round_trips_on_the_wire() {
        let pass = InvitePass::from_bytes(&[3; 32]).unwrap();
        assert_eq!(format!("{pass:?}"), "InvitePass(..)");
        assert_eq!(InvitePass::from_wire(&pass.to_wire()).unwrap(), pass);
        assert!(InvitePass::from_bytes(&[3; 15]).is_err());
        assert!(InvitePass::from_bytes(&[3; 65]).is_err());
    }
}
