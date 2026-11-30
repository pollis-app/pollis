//! Accepting a group invite (#2218) keeps the group in the sidebar through the next refresh
//! (#2269). One test per binary: the data dir is process-global.

mod common;

use std::time::Duration;

use common::{spawn_world, Driver};
use crossterm::event::{KeyCode, KeyModifiers};

/// Hang guard, not a latency bound — see `ui_e2e.rs`.
const SIDEBAR_TIMEOUT: Duration = Duration::from_secs(60);
/// Long enough that the only sync round is the one entering Home starts.
const NO_SECOND_ROUND: Duration = Duration::from_secs(3600);

const GROUP: &str = "Invite Garden";

fn sidebar_has_group(driver: &Driver) -> bool {
    driver
        .app()
        .home
        .rows
        .iter()
        .any(|r| r.depth == 0 && r.label.ends_with(GROUP))
}

/// A sync round that was already running when the invite was accepted read the tree from before
/// the accept. Consuming it must not take the joined group back out of the sidebar.
#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_invite_stays_in_the_sidebar_through_a_round_started_before_it() {
    let world = spawn_world().await;
    let mut alice = Driver::new(&world, "alice-device");
    let mut bob = Driver::with_sync_cadence(&world, "bob-device", NO_SECOND_ROUND);
    alice.signup_dev("alice@e2e.local").await;
    bob.signup_dev("bob@e2e.local").await;

    let group_id = alice.create_group(GROUP).await;
    alice.invite(&group_id, &bob.username()).await;

    // B's only sync round (started on entering Home) finishes, and is left unconsumed.
    let start = std::time::Instant::now();
    while !bob.app().sync_round_waiting() {
        assert!(start.elapsed() < SIDEBAR_TIMEOUT, "B's first sync round never finished");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let refreshes = bob.app().home.refreshes;

    // B sees the invite, its only selectable row, and accepts it through the UI.
    bob.reload_home().await;
    assert!(
        bob.buffer_text().contains(GROUP),
        "B's sidebar should list the invite, buffer:\n{}",
        bob.buffer_text()
    );
    bob.press(KeyCode::Char('a'), KeyModifiers::NONE).await;
    assert!(
        sidebar_has_group(&bob),
        "the accept should put the group in B's sidebar, buffer:\n{}",
        bob.buffer_text()
    );

    // The next refresh consumes the round that started before the accept.
    bob.refresh().await;
    assert_eq!(bob.app().home.refreshes, refreshes + 1, "the refresh consumed the waiting round");
    assert!(
        sidebar_has_group(&bob),
        "consuming a round older than the accept must not drop the group, buffer:\n{}",
        bob.buffer_text()
    );
}
