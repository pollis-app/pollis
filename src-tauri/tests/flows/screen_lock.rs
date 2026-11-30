//! A screen lock against a PIN change or an unlock (#2225).
//!
//! The unlock state and the open local DB change together under one hold, so a lock that
//! lands in the middle of either can only leave the session fully locked or fully unlocked.

use std::sync::Arc;
use std::time::Duration;

use crate::harness::{parked_at, wipe, TestClient, TEST_PIN};
use pollis_core::commands::mls::rendezvous::{arm, disarm, Point};
use pollis_core::commands::pin;
use pollis_core::state::AppState;
use serial_test::serial;

async fn signed_up(email: &str) -> TestClient {
    let mut c = TestClient::new().await;
    c.sign_up(email).await;
    c.state.settle_background().await;
    c
}

/// Park a lock after it dropped the unlock state and before it closed the DB, run `other`
/// meanwhile, then let the lock finish. Returns `other`'s result.
async fn under_a_parked_lock<F, Fut>(state: &Arc<AppState>, other: F) -> pollis_core::error::Result<()>
where
    F: FnOnce(Arc<AppState>) -> Fut,
    Fut: std::future::Future<Output = pollis_core::error::Result<()>> + Send + 'static,
{
    let mut parked = arm(Point::LockBeforeDbClose);
    let locking = tokio::spawn({
        let state = Arc::clone(state);
        async move { pin::lock(&state).await }
    });
    let release = parked_at(&mut parked, "the lock never reached the DB close").await;
    disarm(Point::LockBeforeDbClose);

    let mut running = tokio::spawn(other(Arc::clone(state)));
    // Unserialized, `other` runs to its end inside the lock; serialized, it waits for it.
    let early = tokio::time::timeout(Duration::from_secs(3), &mut running).await.ok();
    drop(release);
    locking.await.expect("lock task").expect("lock");
    let finished = match early {
        Some(r) => r,
        None => running.await,
    };
    finished.expect("task")
}

/// Fully locked (no unlock state, DB closed) or fully unlocked (both), never one without the other.
async fn assert_whole(state: &AppState) {
    let unlocked = state.unlock.lock().await.is_some();
    let open = state.local_db.lock().await.is_some();
    assert_eq!(
        unlocked, open,
        "half-locked session: unlock state present = {unlocked}, local DB open = {open}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_lock_during_a_pin_change_leaves_the_session_whole() {
    wipe().await;
    let alice = signed_up("screen-lock-pin-change@test.local").await;
    under_a_parked_lock(&alice.state, |state| async move {
        pin::set_pin(&state, Some(TEST_PIN.to_string()), "2580".to_string()).await
    })
    .await
    .expect("change PIN");
    assert_whole(&alice.state).await;
    // The change waited for the lock, then opened the DB under the new PIN.
    assert!(alice.state.unlock.lock().await.is_some(), "the PIN change ends unlocked");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_lock_during_an_unlock_leaves_the_session_whole() {
    wipe().await;
    let alice = signed_up("screen-lock-unlock@test.local").await;
    let user_id = alice.user_id().to_string();
    under_a_parked_lock(&alice.state, |state| async move {
        pin::unlock(&state, user_id, TEST_PIN.to_string()).await.map(|_| ())
    })
    .await
    .expect("unlock");
    assert_whole(&alice.state).await;
    assert!(alice.state.unlock.lock().await.is_some(), "the unlock ends unlocked");
}
