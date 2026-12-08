//! `GET /v1/deployment` (#2398): the document an app reads to learn everything about this
//! server beyond its address. The format lives in [`pollis_api::deployment`].
//!
//! Built once at startup from the environment and served as is. Open, like `/version`: it
//! names nothing an app could not learn by using the server.
//!
//! | Field | Source |
//! |---|---|
//! | `name` | `POLLIS_SERVER_NAME` |
//! | `livekit_url` | `LIVEKIT_URL` (the broker's) |
//! | `storage_origins` | `R2_S3_ENDPOINT` / `R2_ENDPOINT` (the broker's), then `R2_PUBLIC_URL` |
//! | `transparency_url` | `POLLIS_TRANSPARENCY_URL` |
//! | `identity_key` | the public half of `POLLIS_SERVER_IDENTITY_SEED` |
//!
//! A value that does not parse is left out and logged as an error, never served.
//!
//! **Identity (#2400).** `POLLIS_SERVER_IDENTITY_SEED` is a self-hosted server's long-term
//! ML-DSA-44 key, as its 32-byte seed in standard base64. With it set, `GET
//! /v1/deployment/identity?nonce=` signs the app's nonce ([`get_identity`]) and the document names
//! the public key; without it that path is 404 and the document names none. Pollis cloud sets
//! none: its apps keep trusting it as they always have. The seed is read here only, never logged.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use base64::Engine as _;
use ml_dsa::{Keypair as _, MlDsa44, Signer as _, SigningKey};
use pollis_api::deployment::{
    decode_identity_nonce, identity_signed_message, Deployment, IdentityKey, IdentityProof, Origin,
    ServerName, IDENTITY_NONCE_PARAM,
};

use crate::broker::BrokerConfig;
use crate::AppState;

/// The raw inputs, lifted out of the environment so the rules are testable.
#[derive(Debug, Default, Clone)]
pub struct DeploymentInputs {
    pub name: Option<String>,
    pub livekit_url: Option<String>,
    pub storage_endpoint: Option<String>,
    pub storage_public_url: Option<String>,
    pub transparency_url: Option<String>,
}

impl DeploymentInputs {
    /// Read `POLLIS_SERVER_NAME`, `R2_PUBLIC_URL` and `POLLIS_TRANSPARENCY_URL`. The LiveKit
    /// URL and the storage endpoint are the broker's, named only when the broker can use them:
    /// an address whose token or presign endpoint would answer 503 is not advertised.
    pub fn from_env(broker: &BrokerConfig) -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
        Self {
            name: var("POLLIS_SERVER_NAME"),
            livekit_url: broker.livekit_ready().map(|(_, _, url)| url.to_owned()),
            storage_endpoint: broker.r2_ready().map(|(endpoint, ..)| endpoint.to_owned()),
            storage_public_url: var("R2_PUBLIC_URL"),
            transparency_url: var("POLLIS_TRANSPARENCY_URL"),
        }
    }

    /// The document these inputs describe, plus a line for each value that was refused.
    pub fn build(&self) -> (Deployment, Vec<String>) {
        let mut doc = Deployment::bare();
        let mut refused = Vec::new();

        if let Some(raw) = &self.name {
            match ServerName::parse(raw) {
                Ok(name) => doc.name = Some(name),
                Err(why) => refused.push(format!("POLLIS_SERVER_NAME: {why}")),
            }
        }
        if let Some(raw) = &self.livekit_url {
            match url_with_scheme(raw, &["ws", "wss"]) {
                Some(url) => doc.livekit_url = Some(url),
                None => refused.push("LIVEKIT_URL: not a ws:// or wss:// URL".to_owned()),
            }
        }
        for (key, raw) in [
            ("R2_S3_ENDPOINT", &self.storage_endpoint),
            ("R2_PUBLIC_URL", &self.storage_public_url),
        ] {
            let Some(raw) = raw else {
                continue;
            };
            match url_with_scheme(raw, &["http", "https"]).map(|url| Origin::of(&url)) {
                Some(Ok(origin)) => {
                    if !doc.storage_origins.contains(&origin) {
                        doc.storage_origins.push(origin);
                    }
                }
                _ => refused.push(format!("{key}: not an http:// or https:// URL")),
            }
        }
        if let Some(raw) = &self.transparency_url {
            match url_with_scheme(raw, &["http", "https"]) {
                Some(url) => doc.transparency_url = Some(url.trim_end_matches('/').to_owned()),
                None => refused
                    .push("POLLIS_TRANSPARENCY_URL: not an http:// or https:// URL".to_owned()),
            }
        }
        (doc, refused)
    }
}

/// `raw`, trimmed, when its scheme is one of `schemes` (any case) and it names a host.
fn url_with_scheme(raw: &str, schemes: &[&str]) -> Option<String> {
    let url = raw.trim();
    let (scheme, _) = url.split_once("://")?;
    if !schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
        return None;
    }
    pollis_api::deployment::origin_of(url)?;
    Some(url.to_owned())
}

/// The env var holding the identity key's seed (read by name in [`ServerIdentity::from_env`], so
/// `scripts/check-ds-config-chain.py` sees it).
pub const IDENTITY_SEED_VAR: &str = "POLLIS_SERVER_IDENTITY_SEED";

/// A server's identity key (#2400). Its [`fmt::Debug`] names only the public key.
pub struct ServerIdentity {
    signing: SigningKey<MlDsa44>,
    public: IdentityKey,
}

impl std::fmt::Debug for ServerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerIdentity").field("public", &self.public).finish_non_exhaustive()
    }
}

impl ServerIdentity {
    /// The key whose seed is `seed`.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let signing = SigningKey::<MlDsa44>::from_seed(&(*seed).into());
        let public = IdentityKey::from_bytes(signing.verifying_key().encode().as_slice())
            .expect("an ML-DSA-44 verifying key has the identity key's length");
        Self { signing, public }
    }

    /// The key in `raw` (standard base64 of a 32-byte seed), or why it is refused.
    pub fn parse_seed(raw: &str) -> Result<Self, &'static str> {
        let bytes = zeroize::Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(raw.trim())
                .map_err(|_| "not base64")?,
        );
        let seed: &[u8; 32] = bytes.as_slice().try_into().map_err(|_| "not 32 bytes")?;
        Ok(Self::from_seed(seed))
    }

    /// From [`IDENTITY_SEED_VAR`]: `None` when it is unset, or set but refused (logged as an error,
    /// never with the value).
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("POLLIS_SERVER_IDENTITY_SEED").ok().filter(|s| !s.trim().is_empty())?;
        match Self::parse_seed(&raw) {
            Ok(identity) => Some(identity),
            Err(why) => {
                tracing::error!("pollis-delivery identity: {IDENTITY_SEED_VAR} refused ({why}); serving no identity");
                None
            }
        }
    }

    pub fn public_key(&self) -> &IdentityKey {
        &self.public
    }

    /// The proof for `nonce`.
    pub fn prove(&self, nonce: &[u8; pollis_api::deployment::IDENTITY_NONCE_LEN]) -> IdentityProof {
        let signature = self.signing.sign(&identity_signed_message(nonce));
        IdentityProof {
            key: self.public.clone(),
            signature: base64::engine::general_purpose::STANDARD.encode(signature.encode().as_slice()),
        }
    }
}

/// Build the document from the environment, logging what it says and anything refused.
/// `identity`'s public key, when there is one, is the document's `identity_key`.
pub fn from_env(broker: &BrokerConfig, identity: Option<&ServerIdentity>) -> Arc<Deployment> {
    let (mut doc, refused) = DeploymentInputs::from_env(broker).build();
    doc.identity_key = identity.map(|i| i.public_key().clone());
    for line in &refused {
        tracing::error!("pollis-delivery deployment document: left out {line}");
    }
    tracing::info!(
        name = doc.name.as_ref().map(ServerName::as_str).unwrap_or("-"),
        livekit = doc.livekit_url.is_some(),
        storage_origins = doc.storage_origins.len(),
        transparency = doc.transparency_url.as_deref().unwrap_or("-"),
        identity = doc.identity_key.is_some(),
        "pollis-delivery deployment document: GET {} (api level {})",
        pollis_api::deployment::DEPLOYMENT_PATH,
        doc.api_level,
    );
    Arc::new(doc)
}

/// `GET /v1/deployment`. Sent `no-store` like every DS reply ([`crate::headers`]); it is small
/// and an app reads it once per connection.
pub async fn get_deployment(State(state): State<AppState>) -> Json<Deployment> {
    Json(state.deployment.as_ref().clone())
}

/// `GET /v1/deployment/identity?nonce=<base64url>` (#2400): the identity key's signature over
/// the nonce. 404 on a server with no identity key, 400 for a nonce that is not 32 bytes.
pub async fn get_identity(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<IdentityProof>, StatusCode> {
    let identity = state.server_identity.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    let raw = query.get(IDENTITY_NONCE_PARAM).ok_or(StatusCode::BAD_REQUEST)?;
    let nonce = decode_identity_nonce(raw).map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(identity.prove(&nonce)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> DeploymentInputs {
        DeploymentInputs {
            name: Some(" Acme ".into()),
            livekit_url: Some("wss://chat.acme.lan:7881".into()),
            storage_endpoint: Some("https://chat.acme.lan/storage".into()),
            storage_public_url: Some("https://Media.Acme.lan/avatars".into()),
            transparency_url: Some("https://chat.acme.lan/log/".into()),
        }
    }

    #[test]
    fn every_input_lands_in_its_field() {
        let (doc, refused) = inputs().build();
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(doc.name.unwrap().as_str(), "Acme");
        assert_eq!(doc.livekit_url.as_deref(), Some("wss://chat.acme.lan:7881"));
        let origins: Vec<&str> = doc.storage_origins.iter().map(Origin::as_str).collect();
        assert_eq!(origins, ["https://chat.acme.lan", "https://media.acme.lan"]);
        assert_eq!(
            doc.transparency_url.as_deref(),
            Some("https://chat.acme.lan/log")
        );
    }

    #[test]
    fn a_proof_verifies_under_the_advertised_key_and_only_for_its_nonce() {
        let identity = ServerIdentity::from_seed(&[4u8; 32]);
        let nonce = [1u8; 32];
        let proof = identity.prove(&nonce);
        assert_eq!(&proof.key, identity.public_key());
        let sig = base64::engine::general_purpose::STANDARD.decode(&proof.signature).unwrap();
        let key = proof.key.bytes();
        assert!(pollis_device_cert::mldsa44_verifies(&key, &identity_signed_message(&nonce), &sig));
        assert!(!pollis_device_cert::mldsa44_verifies(&key, &identity_signed_message(&[2u8; 32]), &sig));
    }

    #[test]
    fn a_seed_must_be_32_bytes_of_base64_and_is_never_printed() {
        let raw = base64::engine::general_purpose::STANDARD.encode([4u8; 32]);
        let identity = ServerIdentity::parse_seed(&raw).unwrap();
        assert_eq!(identity.public_key(), ServerIdentity::from_seed(&[4u8; 32]).public_key());
        assert!(ServerIdentity::parse_seed("not base64!").is_err());
        assert!(ServerIdentity::parse_seed(&base64::engine::general_purpose::STANDARD.encode([4u8; 31])).is_err());
        assert!(!format!("{identity:?}").contains(&raw));
    }

    #[test]
    fn nothing_configured_is_a_bare_document() {
        let (doc, refused) = DeploymentInputs::default().build();
        assert_eq!(doc, Deployment::bare());
        assert!(refused.is_empty());
    }

    #[test]
    fn one_storage_origin_is_listed_once() {
        let mut i = inputs();
        i.storage_public_url = Some("https://chat.acme.lan/public".into());
        assert_eq!(i.build().0.storage_origins.len(), 1);
    }

    #[test]
    fn a_bad_value_is_left_out_and_reported() {
        let i = DeploymentInputs {
            name: Some("\u{7}".into()),
            livekit_url: Some("https://not-websocket.example".into()),
            storage_endpoint: Some("ftp://files.example".into()),
            storage_public_url: Some("media.example".into()),
            transparency_url: Some("verify.example".into()),
        };
        let (doc, refused) = i.build();
        assert_eq!(doc, Deployment::bare());
        assert_eq!(refused.len(), 5, "{refused:?}");
    }
}
