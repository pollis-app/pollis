//! Dev-DS peer for the mobile and desktop "moved from Discord" flows (#1180).
//!
//! Signs up (`PEER_HANDLE=`, `PEER_ID=`) on the DS named by `POLLIS_DELIVERY_URL` (the dev DS:
//! it fixes the OTP), creates a group named `$POLLIS_GROUP_NAME` with #general, and seeds a
//! move in state `live` from a fresh test server (`SERVER_NAME=Test Server`), as the relay
//! would: one imported message each from Alice, Bob and Carol in #general, sealed to the
//! group's ingest key. Then it makes the group's Discord-gated invite (`INVITE_TOKEN=`) and
//! invites the device account by email once it has signed up.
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
use pollis_core::commands::discord_move::dev_seed::{self, Imported};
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
const SERVER_NAME: &str = "Test Server";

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

/// A fresh test server id: 17 digits starting with 1, a range the dev relay treats as its own.
fn test_guild_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    let n: u64 = h.finish() % 900_000_000_000_000;
    (10_000_000_000_000_000u64 + n * 10).to_string()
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
        .find(|c| c.name == "general")
        .context("the group has #general")?
        .id;

    let guild = test_guild_id();
    let discord_general = (guild.parse::<u64>()? + 2).to_string();
    let now = chrono::Utc::now().timestamp_millis();
    let texts = [
        "Hi all, this is Alice from Discord",
        "Bob here, moving us over today",
        "Carol checking in",
    ];
    let messages: Vec<Imported> = USERS
        .iter()
        .zip(texts)
        .enumerate()
        .map(|(i, ((id, name, _), text))| {
            let ms = now - 86_400_000 + i as i64 * 60_000;
            Imported {
                discord_message_id: ((((ms - 1_420_070_400_000) as u64) << 22) + i as u64).to_string(),
                author_id: id.to_string(),
                author_name: name.to_string(),
                text: text.to_string(),
                sent_at_ms: ms,
            }
        })
        .collect();
    let token = dev_seed::seed_live_move(&state, &group_id, &guild, SERVER_NAME, &general, &discord_general, &messages)
        .await
        .context("seed the move (does the dev DS have POLLIS_DS_DISCORD_MOVE_KEY?)")?;

    println!("SERVER_NAME={SERVER_NAME}");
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
    // Wake-ups are sent on spawned tasks; let them leave before exiting.
    tokio::time::sleep(Duration::from_secs(5)).await;
    Ok(())
}
