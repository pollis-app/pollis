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

/// The heal parked at its start on `client`'s next unlock: returns the release handle once the
/// unlock has returned with the heal waiting in the background.
async fn unlock_with_heal_parked(client: &TestClient) -> pollis_core::commands::mls::rendezvous::Release {
    let mut parked = arm(Point::UnlockHealStarted);
    unlock(client).await;
    let release = parked_at(&mut parked, "the heal never started in the background").await;
    disarm(Point::UnlockHealStarted);
    release
}

/// Waits for `fut` up to `ms`; true if it finished.
async fn finishes_within<F: std::future::Future>(ms: u64, fut: F) -> bool {
    tokio::time::timeout(Duration::from_millis(ms), fut).await.is_ok()
}

async fn device_of(c: &TestClient) -> String {
    c.state.device_id.lock().await.clone().expect("device id")
}

/// Make `device_id`'s published cert unverifiable and behind the account's identity version,
/// as a sibling's missed re-sign leaves it: its own publish, or a sibling's re-sign, heals it.
async fn break_device_cert(user_id: &str, device_id: &str) {
    let conn = crate::harness::writable_remote().await.conn().await.expect("remote conn");
    let placeholder = vec![0u8; pollis_lib::commands::account_identity::MLDSA44_SIG_LEN];
    let n = conn
        .execute(
            "UPDATE user_device SET device_cert = ?1, cert_issued_at = '0', cert_identity_version = 0 \
             WHERE device_id = ?2 AND user_id = ?3",
            libsql::params![placeholder, device_id.to_string(), user_id.to_string()],
        )
        .await
        .expect("break cert");
    assert_eq!(n, 1, "no user_device row for {device_id}");
}

fn security_events_since(mark: usize) -> usize {
    let path = path::<pollis_api::account::SecurityEventBody>();
    requested_since(mark).iter().filter(|p| p.as_str() == path).count()
}

/// The external join (and so `rejoin_after_failed_welcomes`) waits for the unlock's heal.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_external_join_waits_for_the_unlock_heal() {
    wipe().await;
    let alice = signed_up("heal-join@test.local").await;
    let group = alice.create_group("Join").await;
    alice.state.settle_background().await;
    lock(&alice).await;
    let release = unlock_with_heal_parked(&alice).await;

    let state = alice.state.clone();
    let uid = alice.user_id().to_string();
    let mut join = tokio::spawn(async move {
        pollis_lib::commands::mls::external_join_group(&state, &group, &uid).await
    });
    assert!(
        !finishes_within(1000, &mut join).await,
        "an external join ran while the unlock's heal was still pending"
    );
    drop(release);
    join.await.expect("join task").expect("external join");
}

/// The suite migration waits for the unlock's heal.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_suite_migration_waits_for_the_unlock_heal() {
    wipe().await;
    crate::harness::set_current_suite(Some(crate::harness::SUITE_LEGACY));
    let alice = signed_up("heal-migrate@test.local").await;
    let group = alice.create_group("Migrate").await;
    alice.state.settle_background().await;
    crate::harness::set_current_suite(None);
    crate::harness::republish_key_packages(&alice).await;
    lock(&alice).await;
    let release = unlock_with_heal_parked(&alice).await;

    let control = async {
        tokio::time::sleep(Duration::from_millis(2000)).await;
        let generation = crate::harness::ds_head_generation(&group).await;
        drop(release);
        generation
    };
    let ((), during) = tokio::join!(alice.sweep(), control);
    assert_eq!(during, 0, "the migration ran while the unlock's heal was still pending");
    assert_eq!(
        crate::harness::ds_head_generation(&group).await,
        1,
        "the migration never ran after the heal"
    );
}

/// A Welcome whose tree holds this device's own leaf, checked against cross-signing material
/// read while the heal (which republishes that leaf's cert) was still running, is decided again
/// after it, even when the heal finished before the verdict: nothing is refused or recorded.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_welcome_checked_against_material_read_during_the_heal_is_checked_again() {
    wipe().await;
    let alice = signed_up("heal-welcome-a@test.local").await;
    let bob = signed_up("heal-welcome-b@test.local").await;
    let bob_id = bob.user_id().to_string();
    lock(&bob).await;
    let dm = alice.create_dm(&[&bob_id]).await;
    alice.state.settle_background().await;
    break_device_cert(&bob_id, &device_of(&bob).await).await;

    let release_heal = unlock_with_heal_parked(&bob).await;
    let mut loaded = arm(Point::LeafDirectoryLoaded);
    let mark = ds_request_mark();
    let control = async {
        let at_load = parked_at(&mut loaded, "the Welcome's leaves were never checked").await;
        // The heal runs to the end between the read and the verdict.
        drop(release_heal);
        pollis_lib::commands::mls::wait_for_unlock_heal(&bob.state).await;
        disarm(Point::LeafDirectoryLoaded);
        drop(at_load);
    };
    let (_, ()) = tokio::join!(
        bob.invoke_json("initialize_identity", json!({ "userId": bob_id })),
        control
    );
    assert_eq!(
        security_events_since(mark),
        0,
        "the Welcome was refused on material the heal had already fixed"
    );
    let holds = {
        let guard = bob.state.local_db.lock().await;
        guard
            .as_ref()
            .is_some_and(|db| pollis_lib::commands::mls::has_local_group(db.conn(), &dm))
    };
    assert!(holds, "bob did not join the DM from its Welcome");
}

/// A replayed commit that grafted a sibling's leaf, verified against rows read while this
/// device's heal (which re-signs that sibling's cert) was still running, is verified again
/// after it, even when the heal finished before the verdict: no alarm.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_leaf_flagged_on_rows_read_during_the_heal_is_verified_again() {
    wipe().await;
    let alice = signed_up("heal-flag-a@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("heal-flag-b@test.local").await;
    let group = alice.create_group("Flag").await;
    let general = alice.general_channel_id(&group).await;
    alice.invite(&group, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("invite");
    bob.accept_invite(invite["id"].as_str().unwrap()).await;
    bob.poll().await;
    bob.sweep().await;

    // The replaying device: a sibling that sits locked while another one joins.
    let replayer = crate::harness::enroll_another_device(&bob, "heal-flag-b@test.local", 2).await;
    replayer.state.settle_background().await;
    replayer.ingest_channel(&general).await;
    replayer.state.settle_background().await;
    lock(&replayer).await;
    let joiner = crate::harness::enroll_another_device(&bob, "heal-flag-b@test.local", 3).await;
    joiner.state.settle_background().await;
    joiner.ingest_channel(&general).await;
    joiner.state.settle_background().await;
    bob.state.settle_background().await;
    alice.state.settle_background().await;
    break_device_cert(&bob_p.id, &device_of(&joiner).await).await;

    let release_heal = unlock_with_heal_parked(&replayer).await;
    let mut loaded = arm(Point::LeafDirectoryLoaded);
    let mark = ds_request_mark();
    let control = async {
        let at_load = parked_at(&mut loaded, "the replay never verified a leaf").await;
        drop(release_heal);
        pollis_lib::commands::mls::wait_for_unlock_heal(&replayer.state).await;
        disarm(Point::LeafDirectoryLoaded);
        drop(at_load);
    };
    tokio::join!(replayer.ingest_channel(&general), control);
    replayer.state.settle_background().await;
    assert_eq!(
        security_events_since(mark),
        0,
        "a leaf whose cert the heal had already fixed raised an alarm"
    );
}

/// A DB that opened with no MLS state owes the KeyPackage rotation across relaunches until one
/// lands: the next login rotates inline even when this process never saw the DB fresh.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_owed_rotation_stays_inline_across_a_relaunch() {
    wipe().await;
    let alice = signed_up("heal-owed@test.local").await;
    local_exec(&alice, "DELETE FROM mls_kv").await;
    lock(&alice).await;
    unlock(&alice).await;
    alice.state.settle_background().await;
    // Relaunch before any login ran the rotation.
    alice.state.fresh_local_dbs.lock().unwrap().clear();
    lock(&alice).await;
    unlock(&alice).await;
    alice.state.settle_background().await;
    alice.state.fresh_local_dbs.lock().unwrap().clear();

    let refill = alice.state.key_package_refill.clone().lock_owned().await;
    let mark = ds_request_mark();
    alice
        .invoke_json("initialize_identity", json!({ "userId": alice.user_id() }))
        .await;
    let calls = requested_since(mark);
    assert!(
        calls.iter().any(|p| p.as_str() == replenish()),
        "an owed rotation was deferred after a relaunch: {calls:?}"
    );
    drop(refill);
    alice.state.settle_background().await;

    // Once it landed, the next login defers it again.
    let refill = alice.state.key_package_refill.clone().lock_owned().await;
    let mark = ds_request_mark();
    alice
        .invoke_json("initialize_identity", json!({ "userId": alice.user_id() }))
        .await;
    assert!(
        !requested_since(mark).iter().any(|p| p.as_str() == replenish()),
        "the owed flag outlived the rotation that paid it"
    );
    drop(refill);
    alice.state.settle_background().await;
}

/// A heal from an earlier unlock never publishes after a later one: re-unlocked, it stands down
/// (scoped to its DB open, not to the account), and an inline publish waits for it first.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_earlier_unlocks_heal_never_publishes_after_a_later_one() {
    wipe().await;
    let alice = signed_up("heal-earlier@test.local").await;

    // Re-unlocked as the same account: the earlier heal stands down; one publish in all.
    lock(&alice).await;
    let release = unlock_with_heal_parked(&alice).await;
    lock(&alice).await;
    let mark = ds_request_mark();
    unlock(&alice).await;
    drop(release);
    alice.state.settle_background().await;
    let publishes = requested_since(mark).iter().filter(|p| p.as_str() == publish()).count();
    assert_eq!(publishes, 1, "the earlier unlock's heal published too");

    // An inline publish waits for the earlier heal before it sends.
    lock(&alice).await;
    let release = unlock_with_heal_parked(&alice).await;
    lock(&alice).await;
    *alice.state.bootstrap_session.lock().await = Some("spent-token".to_string());
    let mut second = Box::pin(unlock(&alice));
    assert!(
        !finishes_within(1000, &mut second).await,
        "the inline publish did not wait for the earlier heal"
    );
    drop(release);
    second.await;
    alice.state.settle_background().await;
    *alice.state.bootstrap_session.lock().await = None;
}

/// A live sibling row whose cert is behind the account's identity version, so this device's
/// re-sign has something to post.
async fn add_stale_sibling(user_id: &str, device_id: &str) {
    let conn = crate::harness::writable_remote().await.conn().await.expect("remote conn");
    conn.execute(
        "INSERT INTO user_device \
           (device_id, user_id, device_cert, cert_issued_at, cert_identity_version, \
            mls_signature_pub, mls_signature_pub_pq) \
         VALUES (?1, ?2, ?3, '0', 0, ?4, ?5)",
        libsql::params![
            device_id.to_string(),
            user_id.to_string(),
            vec![0u8; pollis_lib::commands::account_identity::MLDSA44_SIG_LEN],
            vec![0xABu8; 32],
            vec![0xCDu8; pollis_lib::commands::account_identity::MLDSA44_PUB_LEN],
        ],
    )
    .await
    .expect("insert stale sibling");
}

/// Changing the PIN while unlocked rewraps the same DB key and keeps the DB open, so this
/// login's background re-sign and deferred KeyPackage rotation still run.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_pin_change_while_unlocked_keeps_this_logins_heal_and_rotation() {
    wipe().await;
    let alice = signed_up("heal-pin-change@test.local").await;
    add_stale_sibling(alice.user_id(), "stale-sibling").await;
    alice.state.fresh_local_dbs.lock().unwrap().clear();
    lock(&alice).await;
    let release = unlock_with_heal_parked(&alice).await;

    // The deferred rotation is scheduled, held behind the refill lock.
    let refill = alice.state.key_package_refill.clone().lock_owned().await;
    alice
        .invoke_json("initialize_identity", json!({ "userId": alice.user_id() }))
        .await;
    let mark = ds_request_mark();
    invoke::<()>(&alice.webview, "set_pin", json!({ "newPin": "2580", "oldPin": TEST_PIN }))
        .await
        .expect("change PIN");

    drop(release);
    drop(refill);
    alice.state.settle_background().await;
    let calls = requested_since(mark);
    let resign = path::<pollis_api::devices::ResignDeviceCertsBody>();
    assert!(
        calls.iter().any(|p| p.as_str() == resign),
        "the PIN change cancelled this login's re-sign: {calls:?}"
    );
    assert!(
        calls.iter().any(|p| p.as_str() == replenish()),
        "the PIN change cancelled this login's KeyPackage rotation: {calls:?}"
    );
}
