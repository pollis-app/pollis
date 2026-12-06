//! `GET /v1/deployment` (#2398) through the real router: open with write auth enforced, open
//! to a build below its minimum version (the app needs it to explain the stop), and exactly the
//! document the state holds.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use pollis_api::client_policy::{ClientPolicy, CLIENT_PLATFORM_HEADER, CLIENT_VERSION_HEADER};
use pollis_api::deployment::{Deployment, Origin, ServerName, DEPLOYMENT_PATH, DS_API_LEVEL};
use pollis_delivery::client_policy::PolicyMirror;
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
