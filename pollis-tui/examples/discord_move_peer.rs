//! Dev-DS peer for the mobile and desktop "moved from Discord" flows (#1180).
//!
//! Signs up (`PEER_HANDLE=`, `PEER_ID=`) on the DS named by `POLLIS_DELIVERY_URL` (the dev DS:
//! it fixes the OTP), creates a group named `$POLLIS_GROUP_NAME` with #general, and moves it
//! from a fresh test server on the dev relay (`SERVER_NAME=Test Server`) through the real
//! commands, until the move is `live`: the relay copies one message each from Alice, Bob and
//! Carol into #general, sealed to the group's ingest key and signed. It prints the group's
//! Discord-gated invite (`INVITE_TOKEN=`) and invites the device account by email once it has
//! signed up. After `PEER_READY` it stays online (`POLLIS_PEER_STAY_SECS`, default 900), reading
//! #general every 5 s, so a device that joins finds a member to add a wrap at its epoch.
//!
//! Prints the test users' Discord ids (`ALICE_ID=`, `BOB_ID=`, `CAROL_ID=`), Alice's and Bob's
//! texts (`ALICE_TEXT=`, `BOB_TEXT=`), and the button texts of the dev relay's sign-in page,
//! which stands in for Discord on the device (`TEST_SIGNIN_ALICE=`, `TEST_SIGNIN_BOB=`,
//! `TEST_SIGNIN_CAROL=`; Bob is the server's admin), then `PEER_READY`, and exits 0.
//!
//! The dev DS needs `POLLIS_DS_DISCORD_MOVE_KEY` (tickets) and `POLLIS_DS_DISCORD_CLAIMS=dev`;
//! the claim goes through the dev relay's `TEST_SIGNIN` page. Not a shipping binary: examples
//! build against pollis-tui's dev-dependencies (pollis-core `test-harness`).
//!
//!   POLLIS_DATA_DIR=$(mktemp -d) POLLIS_DELIVERY_URL=https://api-dev.pollis.com \
//!   POLLIS_GROUP_NAME="Moved" POLLIS_DEV_ACCESS_KEY=… \
//!   cargo run -p pollis-tui --example discord_move_peer -- <peer-email> <device-email>

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use pollis_core::commands::discord_move::dev_seed;
use pollis_core::commands::groups;
use pollis_core::config::Config;
use pollis_core::state::AppState;

/// The dev DS's fixed OTP (`DEV_OTP`); override with `POLLIS_DEV_OTP`.
const DEFAULT_OTP: &str = "000000";
const WAIT: Duration = Duration::from_secs(600);

/// The dev relay's test users (`pollis-discord-relay/worker/testsignin.ts`, `TEST_USERS`).
const USERS: [(&str, &str, &str); 3] = [
    ("10000000000000201", "Alice", "Sign in as Alice"),
    ("10000000000000202", "Bob", "Sign in as Bob (admin)"),
    ("10000000000000203", "Carol", "Sign in as Carol"),
];

async fn sign_up(email: &str) -> Result<(Arc<AppState>, String)> {
    let otp = std::env::var("POLLIS_DEV_OTP").unwrap_or_else(|_| DEFAULT_OTP.to_string());
    let config = Config::from_env().context("POLLIS_DELIVERY_URL (the dev DS) is required")?;
    let ds = config.pollis_delivery_url.clone().unwrap_or_default();
    if !ds.contains("api-dev") && !ds.contains("localhost") && !ds.contains("127.0.0.1") {
        bail!("refusing to run against {ds:?} — dev DS only");
    }
    let state = Arc::new(AppState::new(config).await.context("AppState")?);
    pollis_tui::auth::request_otp(&state, email).await?;
    let me = pollis_tui::auth::verify_otp(&state, email, &otp).await?;
    pollis_tui::auth::set_pin_and_init(&state, &me.id, "0000").await?;
    println!("PEER_ID={}", me.id);
    println!("PEER_HANDLE={}", me.username);
    Ok((state, me.id))
}

async fn wait_for<T, F, Fut>(what: &str, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>>>,
{
    let started = Instant::now();
    loop {
        match f().await {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {}
            Err(e) => eprintln!("{what}: {e}"),
        }
        if started.elapsed() > WAIT {
            bail!("{what}: not within {WAIT:?}");
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [email, device] = args.as_slice() else {
        bail!("usage: discord_move_peer <peer-email> <device-email>");
    };
    let group_name = std::env::var("POLLIS_GROUP_NAME").context("POLLIS_GROUP_NAME is required")?;
    let (state, me) = sign_up(email).await?;

    let made = groups::create_group(group_name, None, me.clone(), Some(true), Some(false), &state)
        .await
        .context("create the group")?;
    let group_id = made.id.clone();
    let general = groups::list_group_channels(group_id.clone(), me.clone(), &state)
        .await?
        .into_iter()
        .find(|c| c.name.eq_ignore_ascii_case("general"))
        .context("the group has #general")?
        .id;

    let (server_name, token) = dev_seed::seed_test_move(&state, &group_id, &general)
        .await
        .context("move the group from the dev relay's test server (dev DS and dev relay deployed?)")?;
    let texts = ["Alice in #general, message 1", "Bob in #general, message 2", "Carol in #general, message 3"];
    println!("SERVER_NAME={server_name}");
    println!("INVITE_TOKEN={token}");
    println!("ALICE_ID={}", USERS[0].0);
    println!("BOB_ID={}", USERS[1].0);
    println!("CAROL_ID={}", USERS[2].0);
    println!("ALICE_TEXT={}", texts[0]);
    println!("BOB_TEXT={}", texts[1]);

    // Until the device has signed up, the invite answers "not found".
    wait_for("invite the device", || async {
        Ok(groups::send_group_invite(group_id.clone(), me.clone(), device.to_string(), &state).await.ok())
    })
    .await?;

    println!("TEST_SIGNIN_ALICE={}", USERS[0].2);
    println!("TEST_SIGNIN_BOB={}", USERS[1].2);
    println!("TEST_SIGNIN_CAROL={}", USERS[2].2);
    println!("PEER_READY");
    // Stay a member online while the device joins: a device that joins (by external commit
    // too) does so at a newer epoch than the ring's wraps, and a member's device that processes
    // the join adds a wrap there, so the imported history opens for it. The driver stops the
    // peer when its flows are done; POLLIS_PEER_STAY_SECS bounds it (default 15 minutes; 0:
    // leave at once, after the wake-ups, sent on spawned tasks, are out).
    let stay = std::env::var("POLLIS_PEER_STAY_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(900u64);
    let until = Instant::now() + Duration::from_secs(stay);
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if Instant::now() >= until {
            break;
        }
        if let Err(e) = pollis_core::commands::messages::ingest_channel_envelopes(me.clone(), general.clone(), &state).await {
            eprintln!("ingest: {e}");
        }
    }
    Ok(())
}
