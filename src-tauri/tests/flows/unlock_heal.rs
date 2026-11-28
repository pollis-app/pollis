//! The unlock's device-cert heal and the login's KeyPackage rotation (#2185).
//!
//! The publish and the stale-cert re-sign run on EVERY unlock; in steady state they run behind
//! it, and only when this device provably published exactly these keys before. The full
//! KeyPackage rotation runs on every login; behind the Welcome drain unless the local DB is
//! fresh. Each test tries to produce the state the design rules out.

use std::time::Duration;

use crate::harness::{
    ds_request_mark, parked_at, wipe, TestClient, TEST_PIN,
};
use pollis_api::DsRequest;
use pollis_lib::test_harness::invoke;
use pollis_core::commands::mls::rendezvous::{arm, disarm, Point};
use serde_json::json;
use serial_test::serial;

fn path<B: DsRequest>() -> &'static str {
    B::PATH
}

fn publish() -> &'static str {
    path::<pollis_api::bootstrap::PublishCertBody>()
}

fn heal_paths() -> [&'static str; 4] {
    [
        path::<pollis_api::account_reads::AccountProbeBody>(),
        publish(),
        path::<pollis_api::account_reads::AccountStatusBody>(),
        path::<pollis_api::account_reads::DevicesBody>(),
    ]
}

fn replenish() -> &'static str {
    path::<pollis_api::devices::ReplenishKeyPackagesBody>()
}

/// Every DS path requested since `mark`, whoever asked (the probe and the publish are unsigned).
fn requested_since(mark: usize) -> Vec<String> {
    crate::harness::all_ds_requests_since(mark)
}

fn heal_calls(paths: &[String]) -> Vec<String> {
    paths.iter().filter(|p| heal_paths().contains(&p.as_str())).cloned().collect()
}

async fn signed_up(email: &str) -> TestClient {
    let mut c = TestClient::new().await;
    c.sign_up(email).await;
    c.state.settle_background().await;
    c
}

async fn lock(c: &TestClient) {
    c.invoke_json("lock", json!({})).await;
}

async fn unlock(c: &TestClient) {
    c.invoke_try("unlock", json!({ "userId": c.user_id(), "pin": TEST_PIN }))
        .await
        .expect("unlock");
}

async fn local_exec(c: &TestClient, sql: &str) {
    let guard = c.state.local_db.lock().await;
    guard.as_ref().expect("unlocked").conn().execute_batch(sql).expect(sql);
}

/// Steady state: the unlock returns while the heal has made no DS call at all, and the heal
/// still makes every call once it runs.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_steady_state_unlock_returns_before_the_heal_and_the_heal_still_runs() {
    wipe().await;
    let alice = signed_up("heal-steady@test.local").await;
    lock(&alice).await;

    let mut parked = arm(Point::UnlockHealStarted);
    let mark = ds_request_mark();
    tokio::time::timeout(Duration::from_secs(30), unlock(&alice))
        .await
        .expect("the unlock must not wait for its heal");
    let release = parked_at(&mut parked, "the heal never started in the background").await;
    let before = requested_since(mark);
    assert!(
        heal_calls(&before).is_empty(),
        "the unlock path made heal calls before returning: {before:?}"
    );

    drop(release);
    disarm(Point::UnlockHealStarted);
    alice.state.settle_background().await;
    let after = heal_calls(&requested_since(mark));
    for p in heal_paths() {
        assert!(after.iter().any(|a| a == p), "{p} never reached the DS: {after:?}");
    }
}

/// The publish reaches the DS on every unlock, inline or background.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn every_unlock_publishes_the_device_cert() {
    wipe().await;
    let alice = signed_up("heal-every@test.local").await;
    for _ in 0..3 {
        lock(&alice).await;
        let mark = ds_request_mark();
        unlock(&alice).await;
        alice.state.settle_background().await;
        let calls = requested_since(mark);
        assert_eq!(
            calls.iter().filter(|p| p.as_str() == publish()).count(),
            1,
            "one publish per unlock: {calls:?}"
        );
    }
}

/// No marker, a marker for other keys, a bootstrap session to spend, or a local DB with no MLS
/// state: the publish completes before the unlock returns. A heal reaching the background park
/// would hang the unlock here, so each case also proves it never went there.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_heal_stays_inline_unless_this_device_published_these_keys_before() {
    wipe().await;
    let alice = signed_up("heal-inline@test.local").await;

    let cases: [(&str, Option<&str>); 4] = [
        ("no marker", Some("DELETE FROM kv WHERE key = 'device_cert_published'")),
        (
            "mismatched marker",
            Some("UPDATE kv SET value = 'other-keys' WHERE key = 'device_cert_published'"),
        ),
        ("bootstrap session", None),
        ("no MLS state", Some("DELETE FROM mls_kv")),
    ];
    for (case, sql) in cases {
        if let Some(sql) = sql {
            local_exec(&alice, sql).await;
        }
        lock(&alice).await;
        if case == "bootstrap session" {
            *alice.state.bootstrap_session.lock().await = Some("spent-token".to_string());
        }
        let _parked = arm(Point::UnlockHealStarted);
        let mark = ds_request_mark();
        tokio::time::timeout(Duration::from_secs(30), unlock(&alice))
            .await
            .unwrap_or_else(|_| panic!("{case}: the heal went to the background"));
        let calls = requested_since(mark);
        disarm(Point::UnlockHealStarted);
        assert!(
            calls.iter().any(|p| p.as_str() == publish()),
            "{case}: the publish did not complete before the unlock returned: {calls:?}"
        );
        alice.state.settle_background().await;
        *alice.state.bootstrap_session.lock().await = None;
    }
}

/// A lock, or an account switch, while the background heal is pending: it makes no DS call for
/// the account whose unlock ended.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_heal_whose_unlock_ended_makes_no_ds_call() {
    wipe().await;
    for switch in [false, true] {
        let alice =
            signed_up(&format!("heal-switch-{switch}@test.local")).await;
        lock(&alice).await;

        let mut parked = arm(Point::UnlockHealStarted);
        unlock(&alice).await;
        let release = parked_at(&mut parked, "the heal never started in the background").await;
        disarm(Point::UnlockHealStarted);
        lock(&alice).await;
        if switch {
            // Another account signs in on this device while the heal waits (the commands
            // only: the harness's sign_up settles background work, which waits for the heal).
            let email = format!("heal-switch-other-{switch}@test.local");
            invoke::<()>(&alice.webview, "request_otp", json!({ "email": email }))
                .await
                .expect("request_otp");
            invoke::<serde_json::Value>(
                &alice.webview,
                "verify_otp",
                json!({ "email": email, "code": crate::harness::DEV_OTP }),
            )
            .await
            .expect("verify_otp");
            invoke::<()>(&alice.webview, "set_pin", json!({ "newPin": TEST_PIN, "oldPin": null }))
                .await
                .expect("set_pin");
            let other = alice.state.unlock.lock().await.as_ref().map(|u| u.user_id.clone());
            assert!(other.is_some_and(|o| o != alice.user_id()), "the switch did not happen");
        }

        let mark = ds_request_mark();
        drop(release);
        alice.state.settle_background().await;
        let probe = path::<pollis_api::account_reads::AccountProbeBody>();
        let calls: Vec<String> = requested_since(mark)
            .into_iter()
            .filter(|p| p.as_str() == probe || p.as_str() == publish())
            .collect();
        assert!(
            calls.is_empty(),
            "switch={switch}: the ended unlock's heal reached the DS: {calls:?}"
        );
    }
}

/// Every leaf-changing step waits for the background heal: a reconcile started while it is
/// parked does not run until it is released.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_reconcile_waits_for_the_unlock_heal() {
    wipe().await;
    let alice = signed_up("heal-gate@test.local").await;
    let group = alice.create_group("Gate").await;
    alice.state.settle_background().await;
    lock(&alice).await;

    let mut parked = arm(Point::UnlockHealStarted);
    unlock(&alice).await;
    let release = parked_at(&mut parked, "the heal never started in the background").await;
    disarm(Point::UnlockHealStarted);

    let mut entered = arm(Point::ReconcileEntry);
    let state = alice.state.clone();
    let uid = alice.user_id().to_string();
    let reconcile = tokio::spawn(async move {
        pollis_lib::commands::mls::reconcile_group_mls_impl(&state, &group, &uid).await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(500), entered.recv()).await.is_err(),
        "a reconcile ran while the unlock's heal was still pending"
    );
    drop(release);
    let at_entry = parked_at(&mut entered, "the reconcile never ran after the heal").await;
    disarm(Point::ReconcileEntry);
    drop(at_entry);
    reconcile.await.expect("join").expect("reconcile");
}

/// The full KeyPackage rotation runs on every login: with no Welcome waiting and a full pool,
/// it still replaces the pool, behind initialize_identity, once the follow-up has run.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_key_package_rotation_runs_on_a_login_with_nothing_to_drain() {
    wipe().await;
    let alice = signed_up("heal-rotate@test.local").await;
    for _ in 0..2 {
        // A relaunch: this process has not seen the DB fresh.
        alice.state.fresh_local_dbs.lock().unwrap().clear();
        lock(&alice).await;
        unlock(&alice).await;
        alice.state.settle_background().await;

        // Hold the refill lock: a deferred rotation waits for it (never skipped by it).
        let refill = alice.state.key_package_refill.clone().lock_owned().await;
        let mark = ds_request_mark();
        alice
            .invoke_json("initialize_identity", json!({ "userId": alice.user_id() }))
            .await;
        let returned = requested_since(mark);
        assert!(
            !returned.iter().any(|p| p.as_str() == replenish()),
            "the rotation ran on the login path of an established DB: {returned:?}"
        );
        drop(refill);
        alice.state.settle_background().await;
        let calls = requested_since(mark);
        assert_eq!(
            calls.iter().filter(|p| p.as_str() == replenish()).count(),
            1,
            "one full rotation per login: {calls:?}"
        );
    }
}

/// A local DB with no MLS state lost the private keys behind the published pool: the rotation
/// completes before initialize_identity returns.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_key_package_rotation_stays_inline_on_a_fresh_local_db() {
    wipe().await;
    let alice = signed_up("heal-rotate-fresh@test.local").await;
    local_exec(&alice, "DELETE FROM mls_kv").await;
    lock(&alice).await;
    unlock(&alice).await;
    alice.state.settle_background().await;

    // Hold the background follow-ups so only the inline path can reach the DS.
    let _refill = alice.state.key_package_refill.lock().await;
    let mark = ds_request_mark();
    tokio::time::timeout(
        Duration::from_secs(30),
        alice.invoke_json("initialize_identity", json!({ "userId": alice.user_id() })),
    )
    .await
    .expect("initialize_identity");
    let calls = requested_since(mark);
    assert!(
        calls.iter().any(|p| p.as_str() == replenish()),
        "the rotation did not run inline on a fresh DB: {calls:?}"
    );
}
