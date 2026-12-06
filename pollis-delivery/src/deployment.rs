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
//!
//! A value that does not parse is left out and logged as an error, never served.

use std::sync::Arc;

use axum::{extract::State, Json};
use pollis_api::deployment::{Deployment, Origin, ServerName};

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

/// Build the document from the environment, logging what it says and anything refused.
pub fn from_env(broker: &BrokerConfig) -> Arc<Deployment> {
    let (doc, refused) = DeploymentInputs::from_env(broker).build();
    for line in &refused {
        tracing::error!("pollis-delivery deployment document: left out {line}");
    }
    tracing::info!(
        name = doc.name.as_ref().map(ServerName::as_str).unwrap_or("-"),
        livekit = doc.livekit_url.is_some(),
        storage_origins = doc.storage_origins.len(),
        transparency = doc.transparency_url.as_deref().unwrap_or("-"),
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
