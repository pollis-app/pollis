//! An in-process stand-in for Expo's push service, so the in-process DS's pushes never leave
//! the machine (a real Expo would answer "not registered" and prune the test's tokens), and a
//! test can see exactly which tokens a push reached (#2531).

use axum::http::StatusCode;
use axum::Json;
use std::sync::Mutex;

/// Every message the DS posted, in order.
static SENT: Mutex<Vec<serde_json::Value>> = Mutex::new(Vec::new());

/// The tokens pushed with one of `handles` (`data.h`), in order.
pub(crate) fn pushed_for(handles: &[String]) -> Vec<String> {
    SENT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|m| m["data"]["h"].as_str().is_some_and(|h| handles.iter().any(|x| x == h)))
        .filter_map(|m| m["to"].as_str().map(str::to_owned))
        .collect()
}

/// Every message pushed with one of `handles` (`data.h`), in order.
pub(crate) fn sent_for(handles: &[String]) -> Vec<serde_json::Value> {
    SENT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|m| m["data"]["h"].as_str().is_some_and(|h| handles.iter().any(|x| x == h)))
        .cloned()
        .collect()
}

/// Every handle a silent `{d}` dismissal named.
pub(crate) fn dismissed_handles() -> Vec<String> {
    SENT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(|m| m["data"]["d"].as_array().cloned())
        .flatten()
        .filter_map(|h| h.as_str().map(str::to_owned))
        .collect()
}

async fn handle(Json(batch): Json<serde_json::Value>) -> (StatusCode, Json<serde_json::Value>) {
    let messages = batch.as_array().cloned().unwrap_or_default();
    // One ok ticket per message and no ids: nothing is pruned, nothing waits for a receipt.
    let tickets: Vec<serde_json::Value> =
        messages.iter().map(|_| serde_json::json!({ "status": "ok" })).collect();
    SENT.lock().unwrap_or_else(|e| e.into_inner()).extend(messages);
    (StatusCode::OK, Json(serde_json::json!({ "data": tickets })))
}

/// Serve on a loopback port; returns the push URL.
pub(crate) fn spawn() -> String {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("fake-expo".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("fake expo: runtime");
            rt.block_on(async move {
                let router = axum::Router::new().fallback(axum::routing::post(handle));
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .expect("fake expo: bind");
                let addr = listener.local_addr().expect("fake expo: addr");
                tx.send(format!("http://{addr}/")).expect("fake expo: send url");
                let _ = axum::serve(listener, router).await;
            });
        })
        .expect("fake expo: thread");
    rx.recv().expect("fake expo: url")
}
