//! A change the UI makes to the sidebar (accepting a DM request, creating a group or channel,
//! starting a DM) survives the next refresh when it consumes a sync round that started before the
//! change (#2279; the invite accept is `ui_invite_accept_e2e.rs`). One test per binary: the data
//! dir is process-global.

mod common;

use std::time::Duration;

use common::{spawn_world, Driver, World};

/// Hang guard, not a latency bound — see `ui_e2e.rs`.
const SIDEBAR_TIMEOUT: Duration = Duration::from_secs(60);
/// Long enough that the only sync round is the one entering Home starts.
const NO_SECOND_ROUND: Duration = Duration::from_secs(3600);

fn has_row(driver: &Driver, label: &str) -> bool {
    driver.app().home.rows.iter().any(|r| r.label == label)
}

/// A client whose only sync round runs once, on entering Home.
async fn one_round_client(world: &World, name: &str) -> Driver {
    let mut driver = Driver::with_sync_cadence(world, &format!("{name}-device"), NO_SECOND_ROUND);
    driver.signup_dev(&format!("{name}@e2e.local")).await;
    driver
}

/// Run `keys` (Enter for `\n`) with a finished, unconsumed sync round waiting, then check that
/// `label` is in the sidebar after the change and still there once a refresh consumes that round.
async fn survives_the_older_round(driver: &mut Driver, keys: &str, label: &str) {
    driver.wait_for_waiting_round(SIDEBAR_TIMEOUT).await;
    let refreshes = driver.app().home.refreshes;
    driver.send_keys(keys).await;
    assert!(
        has_row(driver, label),
        "{label:?} should be in the sidebar after the change, buffer:\n{}",
        driver.buffer_text()
    );
    driver.refresh().await;
    assert_eq!(driver.app().home.refreshes, refreshes + 1, "the refresh consumed the waiting round");
    assert!(
        has_row(driver, label),
        "consuming a round older than the change must not drop {label:?}, buffer:\n{}",
        driver.buffer_text()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sidebar_changes_survive_a_round_started_before_them() {
    let world = spawn_world().await;
    let mut alice = Driver::new(&world, "alice-device");
    alice.signup_dev("alice@e2e.local").await;
    let alice_row = format!("@ {}", alice.username());

    // Create a group (`g`).
    let mut grouper = one_round_client(&world, "grouper").await;
    survives_the_older_round(&mut grouper, "gLate Group\n", "▾ Late Group").await;

    // Create a channel (`c`) in a group the sidebar already shows.
    let mut channeler = one_round_client(&world, "channeler").await;
    channeler.create_group("Channel Home").await;
    channeler.wait_for_waiting_round(SIDEBAR_TIMEOUT).await;
    channeler.reload_home().await;
    survives_the_older_round(&mut channeler, "clate-channel\n", "# late-channel").await;

    // Start a DM (`d`).
    let mut starter = one_round_client(&world, "starter").await;
    let keys = format!("d{}\n", alice.username());
    survives_the_older_round(&mut starter, &keys, &alice_row).await;

    // Accept a DM request (`a`), its only selectable row.
    let mut accepter = one_round_client(&world, "accepter").await;
    alice.create_dm(&accepter.user_id()).await;
    accepter.wait_for_waiting_round(SIDEBAR_TIMEOUT).await;
    accepter.reload_home().await;
    assert!(
        has_row(&accepter, &format!("{alice_row} (pending)")),
        "the request should be listed, buffer:\n{}",
        accepter.buffer_text()
    );
    survives_the_older_round(&mut accepter, "a", &alice_row).await;
}
