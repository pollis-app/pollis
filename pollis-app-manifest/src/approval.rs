//! App approval records (#2005) as data: what an admin signs so an installation
//! runs exactly one App with exactly the grants the admin chose.
//!
//! Shared by the two parties that read a record (#2394): the bot runtime
//! (`pollis-core` `commands::bots::app_approval`, which also signs them and
//! holds the artifact against them) and the Delivery Service, which applies the
//! record's grants to the bot's own message writes. One copy of the format, so
//! the two cannot read the same record differently. No crypto here: each side
//! verifies the ML-DSA-44 signature over [`signed_message`] with its own
//! library.
//!
//! Two record types, never interchangeable:
//!
//! * [`AppApproval`] (production) pins one App hash and its manifest hash,
//!   signed over [`APP_APPROVAL_DOMAIN`].
//! * [`DevApproval`] (development, for `pollis app dev`) names a developer
//!   signing key instead of a hash, signed over [`APP_DEV_APPROVAL_DOMAIN`].
//!
//! Each is canonical JSON (RFC 8785, the App hash's own canonicalization) with
//! no unknown fields, signed by the approving admin's device ML-DSA-44 key, and
//! travels in the `{payload, signature}` wire shape ([`SignedRecord`]). A record
//! of one type does not parse as the other (different required fields, no
//! unknown fields) and its signature does not verify under the other's domain.

use base64::Engine as _;
use pollis_api::bot_apps::AppApprovalKind;
use serde::{Deserialize, Serialize};

use crate::{effective_grants, AdminGrants, EffectiveGrants, Manifest};

/// Domain separation for a production approval's signature.
pub const APP_APPROVAL_DOMAIN: &[u8] = b"pollis-app-approval-v1";
/// Domain separation for a development approval's signature.
pub const APP_DEV_APPROVAL_DOMAIN: &[u8] = b"pollis-app-dev-approval-v1";
/// Domain separation for a developer's signature on one build.
pub const APP_DEV_BUILD_DOMAIN: &[u8] = b"pollis-app-dev-build-v1";
/// The record format version.
pub const APP_APPROVAL_VERSION: u32 = 1;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// A production approval: this installation may run the App whose hash is
/// `app_hash`, with `grants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppApproval {
    /// The App hash, lowercase hex (`pollis_app_manifest::app_hash`).
    pub app_hash: String,
    pub approver_device_id: String,
    pub approver_user_id: String,
    /// Non-widening updates from `source` are approved by any admin's app
    /// without asking (each still gets its own signed record).
    pub auto_update: bool,
    pub bot_user_id: String,
    /// The admin's narrowing of the manifest. Never wider than it.
    pub grants: AdminGrants,
    pub group_id: String,
    /// The bot's user id while a bot has one installation.
    pub installation_id: String,
    /// Unix seconds.
    pub issued_at: i64,
    /// `pollis_app_manifest::manifest_hash` of the approved manifest, lowercase hex.
    pub manifest_hash: String,
    /// One more than the installation's previous approval.
    pub seq: i64,
    /// Where the runtime said it loads the artifact from, as given at setup.
    /// Shown to admins; the approval binds the hash, not this location.
    pub source: Option<String>,
    pub v: u32,
}

/// A development approval: this installation may run any build signed by
/// `developer_key` whose manifest does not widen the approved manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevApproval {
    pub approver_device_id: String,
    pub approver_user_id: String,
    pub bot_user_id: String,
    /// The developer's ML-DSA-44 public key, base64 (STANDARD).
    pub developer_key: String,
    pub grants: AdminGrants,
    pub group_id: String,
    pub installation_id: String,
    pub issued_at: i64,
    /// The manifest builds are held to: none may widen it.
    pub manifest_hash: String,
    pub seq: i64,
    pub v: u32,
}

/// Either record, as one stored row holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppApprovalRecord {
    Production(AppApproval),
    Development(DevApproval),
}

/// The fields both records share.
pub struct RecordCommon<'a> {
    pub installation_id: &'a str,
    pub bot_user_id: &'a str,
    pub group_id: &'a str,
    pub seq: i64,
    pub manifest_hash: &'a str,
    pub grants: &'a AdminGrants,
    pub approver_user_id: &'a str,
    pub approver_device_id: &'a str,
    pub issued_at: i64,
    pub v: u32,
}

/// The wire form of every admin-signed record (#1182 host approvals, #2005 App
/// approvals), base64-encoded as a whole: the canonical payload and the
/// signature, both base64, so the verifier checks exactly the bytes that were
/// signed and then refuses any payload that is not canonical.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRecord {
    /// The canonical JSON of the record, base64 (STANDARD).
    pub payload: String,
    /// ML-DSA-44 over `domain ‖ 0x00 ‖ payload bytes`, base64 (STANDARD).
    pub signature: String,
}

/// Why a stored record does not read as an App approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// Not base64, not JSON, or a payload that is not canonical.
    Malformed(&'static str),
    /// Not a record of the kind its row says.
    WrongKind,
}

/// `domain ‖ 0x00 ‖ payload`: what every admin-signed record is signed over.
pub fn signed_message(domain: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(domain.len() + 1 + payload.len());
    m.extend_from_slice(domain);
    m.push(0);
    m.extend_from_slice(payload);
    m
}

/// Encode a payload and its signature as a [`SignedRecord`] wire string.
pub fn encode_wire(payload: &[u8], signature: &[u8]) -> String {
    let wire = SignedRecord { payload: b64().encode(payload), signature: b64().encode(signature) };
    b64().encode(serde_json::to_vec(&wire).expect("a SignedRecord always serializes"))
}

/// The `(payload, signature)` bytes of a wire record, not yet checked.
pub fn decode_wire(encoded: &str) -> Result<(Vec<u8>, Vec<u8>), RecordError> {
    let outer = b64().decode(encoded).map_err(|_| RecordError::Malformed("approval is not base64"))?;
    let wire: SignedRecord =
        serde_json::from_slice(&outer).map_err(|_| RecordError::Malformed("approval is not JSON"))?;
    let payload = b64().decode(&wire.payload).map_err(|_| RecordError::Malformed("payload is not base64"))?;
    let signature = b64().decode(&wire.signature).map_err(|_| RecordError::Malformed("signature is not base64"))?;
    Ok((payload, signature))
}

fn canonical<T: Serialize>(value: &T) -> Vec<u8> {
    let v = serde_json::to_value(value).expect("an approval always serializes");
    crate::app_hash::jcs(&v).expect("an approval holds no floats").into_bytes()
}

pub fn domain_of(kind: AppApprovalKind) -> &'static [u8] {
    match kind {
        AppApprovalKind::Production => APP_APPROVAL_DOMAIN,
        AppApprovalKind::Development => APP_DEV_APPROVAL_DOMAIN,
    }
}

impl AppApprovalRecord {
    pub fn kind(&self) -> AppApprovalKind {
        match self {
            AppApprovalRecord::Production(_) => AppApprovalKind::Production,
            AppApprovalRecord::Development(_) => AppApprovalKind::Development,
        }
    }

    pub fn domain(&self) -> &'static [u8] {
        domain_of(self.kind())
    }

    /// The canonical bytes that are signed.
    pub fn canonical(&self) -> Vec<u8> {
        match self {
            AppApprovalRecord::Production(a) => canonical(a),
            AppApprovalRecord::Development(d) => canonical(d),
        }
    }

    pub fn common(&self) -> RecordCommon<'_> {
        match self {
            AppApprovalRecord::Production(a) => RecordCommon {
                installation_id: &a.installation_id,
                bot_user_id: &a.bot_user_id,
                group_id: &a.group_id,
                seq: a.seq,
                manifest_hash: &a.manifest_hash,
                grants: &a.grants,
                approver_user_id: &a.approver_user_id,
                approver_device_id: &a.approver_device_id,
                issued_at: a.issued_at,
                v: a.v,
            },
            AppApprovalRecord::Development(d) => RecordCommon {
                installation_id: &d.installation_id,
                bot_user_id: &d.bot_user_id,
                group_id: &d.group_id,
                seq: d.seq,
                manifest_hash: &d.manifest_hash,
                grants: &d.grants,
                approver_user_id: &d.approver_user_id,
                approver_device_id: &d.approver_device_id,
                issued_at: d.issued_at,
                v: d.v,
            },
        }
    }

    /// Parse a stored record as the kind its row says, WITHOUT checking the
    /// signature. Returns the record, the signed payload and the signature.
    /// A record of the other kind is refused: it is never read as this one.
    pub fn decode_unverified(kind: AppApprovalKind, encoded: &str) -> Result<(Self, Vec<u8>, Vec<u8>), RecordError> {
        let (payload, signature) = decode_wire(encoded)?;
        let record = match kind {
            AppApprovalKind::Production => serde_json::from_slice::<AppApproval>(&payload)
                .map(AppApprovalRecord::Production)
                .map_err(|_| RecordError::WrongKind)?,
            AppApprovalKind::Development => serde_json::from_slice::<DevApproval>(&payload)
                .map(AppApprovalRecord::Development)
                .map_err(|_| RecordError::WrongKind)?,
        };
        if record.canonical() != payload {
            return Err(RecordError::Malformed("payload is not canonical"));
        }
        Ok((record, payload, signature))
    }

    /// The most any App may do under this record, with `manifest` the approved
    /// manifest it names: the manifest intersected with the admin's grants.
    /// Every build the runtime may run under the record (an exact production
    /// App, a development build or an automatic update, neither of which may
    /// widen the approved manifest) is held to no more than this.
    pub fn bound(&self, manifest: &Manifest) -> EffectiveGrants {
        effective_grants(manifest, self.common().grants)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wire_round_trips_and_refuses_junk() {
        let encoded = encode_wire(b"{\"a\":1}", b"sig");
        assert_eq!(decode_wire(&encoded).unwrap(), (b"{\"a\":1}".to_vec(), b"sig".to_vec()));
        assert!(matches!(decode_wire("not base64!"), Err(RecordError::Malformed(_))));
        assert_eq!(signed_message(b"d", b"p"), b"d\0p".to_vec());
    }
}
