//! `GET /v1/deployment` (#2398) through the real router: open with write auth enforced, open
//! to a build below its minimum version (the app needs it to explain the stop), and exactly the
//! document the state holds. `GET /v1/deployment/identity` (#2400) likewise: open, 404 without a
//! key, and a signature that verifies only for the nonce asked.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use pollis_api::client_policy::{ClientPolicy, CLIENT_PLATFORM_HEADER, CLIENT_VERSION_HEADER};
use base64::Engine as _;
use pollis_api::deployment::{
    encode_identity_nonce, identity_signed_message, Deployment, IdentityProof, Origin, ServerName,
    DEPLOYMENT_PATH, DS_API_LEVEL, IDENTITY_PATH,
};
use pollis_delivery::client_policy::PolicyMirror;
use pollis_delivery::deployment::ServerIdentity;
use pollis_delivery::{build_router_with_state, AppState};
use tower::ServiceExt as _;

mod common;

fn acme() -> Deployment {
    Deployment {
        name: Some(ServerName::parse("Acme").unwrap()),
        livekit_url: Some("wss://chat.acme.lan:7881".into()),
        storage_origins: vec![Origin::of("https://chat.acme.lan/storage").unwrap()],
        transparency_url: Some("https://chat.acme.lan/log".into()),
        ..Deployment::bare()
    }
}

async fn fetch(state: AppState, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let resp = build_router_with_state(state).oneshot(req).await.unwrap();
    let status = resp.status();
    let body = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, body)
}

fn get() -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(DEPLOYMENT_PATH)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn serves_the_configured_document_without_auth() {
    let db = common::TempDb::open("deployment-open.db").await;
    let state = AppState::new(db.arc(), true).with_deployment(Arc::new(acme()));
    let (status, body) = fetch(state, get()).await;
    assert_eq!(status, StatusCode::OK);
    let doc: Deployment = serde_json::from_slice(&body).unwrap();
    assert_eq!(doc, acme());
    assert_eq!(doc.api_level, DS_API_LEVEL);
}

#[tokio::test]
async fn an_unconfigured_server_serves_a_bare_document() {
    let db = common::TempDb::open("deployment-bare.db").await;
    let (status, body) = fetch(AppState::new(db.arc(), true), get()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Deployment>(&body).unwrap(),
        Deployment::bare()
    );
}

#[tokio::test]
async fn a_build_below_its_minimum_can_still_read_it() {
    let db = common::TempDb::open("deployment-old-client.db").await;
    let floor =
        ClientPolicy::parse(r#"{"v":1,"minimum":{"macos":"9.0.0"},"message":null}"#).unwrap();
    let state = AppState::new(db.arc(), true)
        .with_client_policy(PolicyMirror::fixed(floor))
        .with_deployment(Arc::new(acme()));
    let req = Request::builder()
        .method("GET")
        .uri(DEPLOYMENT_PATH)
        .header(CLIENT_PLATFORM_HEADER, "macos")
        .header(CLIENT_VERSION_HEADER, "1.0.0")
        .body(Body::empty())
        .unwrap();
    let (status, body) = fetch(state, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Deployment>(&body).unwrap(), acme());
}

fn get_identity(query: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(format!("{IDENTITY_PATH}{query}"))
        .body(Body::empty())
        .unwrap()
}

fn with_identity(state: AppState) -> (AppState, Arc<ServerIdentity>) {
    let identity = Arc::new(ServerIdentity::from_seed(&[8u8; 32]));
    (state.with_server_identity(Some(identity.clone())), identity)
}

#[tokio::test]
async fn the_identity_proof_is_open_and_verifies_for_the_nonce_asked() {
    let db = common::TempDb::open("deployment-identity.db").await;
    let (state, identity) = with_identity(AppState::new(db.arc(), true));
    let nonce = [0x5Au8; 32];
    let (status, body) = fetch(state, get_identity(&format!("?nonce={}", encode_identity_nonce(&nonce)))).await;
    assert_eq!(status, StatusCode::OK);
    let proof: IdentityProof = serde_json::from_slice(&body).unwrap();
    assert_eq!(&proof.key, identity.public_key());
    let sig = base64::engine::general_purpose::STANDARD.decode(&proof.signature).unwrap();
    assert!(pollis_device_cert::mldsa44_verifies(&proof.key.bytes(), &identity_signed_message(&nonce), &sig));
    assert!(!pollis_device_cert::mldsa44_verifies(&proof.key.bytes(), &identity_signed_message(&[0u8; 32]), &sig));
}

#[tokio::test]
async fn a_server_without_an_identity_key_has_no_proof() {
    let db = common::TempDb::open("deployment-identity-none.db").await;
    let query = format!("?nonce={}", encode_identity_nonce(&[1u8; 32]));
    let (status, _) = fetch(AppState::new(db.arc(), true), get_identity(&query)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_missing_or_malformed_nonce_is_refused() {
    let db = common::TempDb::open("deployment-identity-bad.db").await;
    let (state, _) = with_identity(AppState::new(db.arc(), true));
    let short = format!("?nonce={}", &encode_identity_nonce(&[1u8; 32])[..20]);
    for query in ["", "?nonce=", "?nonce=!!!", short.as_str()] {
        let (status, _) = fetch(state.clone(), get_identity(query)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
}
