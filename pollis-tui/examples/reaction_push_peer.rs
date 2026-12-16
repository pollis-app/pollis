//! Dev-DS peer for the mobile reaction push check (#2531), `mobile/scripts/maestro-reaction-push.sh`.
//!
//! Signs up a fresh account on the DS named by `POLLIS_DELIVERY_URL` (the dev DS; it fixes the
//! OTP), prints its handle, and waits for the phone under test to open a DM with it (a request,
//! which it accepts). It then waits for the phone's two messages ("good job", "second one"),
//! writes a few more after them (`REACTION_PEER_FILLER`, default 3), and reacts when the script
//! says so (a file in `REACTION_PEER_SIGNAL_DIR`):
//!
//! - `go-react-1`: ❤️ on "good job" → `PEER_REACTED_1`;
//! - `go-react-2`: 🎉 on "second one" → `PEER_REACTED_2`.
//!
//! Not a shipping binary: examples build against pollis-tui's dev-dependencies.
//!
//!   REACTION_PEER_SIGNAL_DIR=$(mktemp -d) POLLIS_DATA_DIR=$(mktemp -d) \
//!   POLLIS_DELIVERY_URL=https://api-dev.pollis.com POLLIS_DEV_ACCESS_KEY=… \
//!   cargo run -p pollis-tui --example reaction_push_peer -- <email>

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use pollis_core::commands::{dm, messages};
use pollis_core::config::Config;
use pollis_core::state::AppState;

/// The dev DS's fixed OTP (`DEV_OTP`); override with `POLLIS_DEV_OTP`.
const DEFAULT_OTP: &str = "000000";
/// How long to wait for the phone, or the script, at each step.
const WAIT: Duration = Duration::from_secs(600);
/// The phone's messages the peer reacts to; the script and flows look for the same text.
const FIRST: &str = "good job";
const SECOND: &str = "second one";
/// Messages after them (`REACTION_PEER_FILLER`): a few, as a real chat would have. 30 or more
/// puts both off screen, for a deeper check that the tap jumps to the message.
const DEFAULT_FILLER: usize = 3;

async fn wait_for_signal(dir: &Path, name: &str) -> Result<()> {
    let started = Instant::now();
    let path = dir.join(name);
    while !path.exists() {
        if started.elapsed() > WAIT {
            bail!("no {name} signal within {WAIT:?}");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

/// The id of the phone's message reading `text` in the DM, once it has arrived.
async fn phone_message(state: &Arc<AppState>, me: &str, dm_id: &str, text: &str) -> Result<String> {
    let started = Instant::now();
    loop {
        // The read is local: fetch and store what the DS holds first.
        if let Err(e) = messages::ingest_dm_envelopes(me.to_string(), dm_id.to_string(), state).await {
            eprintln!("ingest: {e}");
        }
        match pollis_tui::data::dm_messages(state, me, dm_id, None).await {
            Ok(page) => {
                let found = page
                    .messages
                    .iter()
                    // The phone's keyboard may capitalise the first letter ("Good job").
                    .find(|m| {
                        m.sender_id != me
                            && m.content.as_deref().is_some_and(|c| c.to_lowercase().contains(text))
                    });
                if let Some(m) = found {
                    return Ok(m.id.clone());
                }
                // Test text only: what the phone's rows hold, to see why none matched.
                let theirs: Vec<_> = page
                    .messages
                    .iter()
                    .filter(|m| m.sender_id != me)
                    .map(|m| m.content.clone())
                    .collect();
                eprintln!("waiting for {text:?}; the phone's rows: {theirs:?}");
            }
            Err(e) => eprintln!("dm_messages: {e}"),
        }
        if started.elapsed() > WAIT {
            bail!("the phone's {text:?} never arrived");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let email = std::env::args().nth(1).context("usage: reaction_push_peer <email>")?;
    let signals: PathBuf = std::env::var("REACTION_PEER_SIGNAL_DIR")
        .context("REACTION_PEER_SIGNAL_DIR is required")?
        .into();
    let otp = std::env::var("POLLIS_DEV_OTP").unwrap_or_else(|_| DEFAULT_OTP.to_string());
    let config = Config::from_env().context("POLLIS_DELIVERY_URL (the dev DS) is required")?;
    let ds = config.pollis_delivery_url.clone().unwrap_or_default();
    if !ds.contains("api-dev") && !ds.contains("localhost") {
        bail!("refusing to run against {ds:?} — dev DS only");
    }
    let state = Arc::new(AppState::new(config).await.context("AppState")?);

    pollis_tui::auth::request_otp(&state, &email).await?;
    let me = pollis_tui::auth::verify_otp(&state, &email, &otp).await?;
    pollis_tui::auth::set_pin_and_init(&state, &me.id, "0000").await?;
    println!("PEER_HANDLE={}", me.username);

    let started = Instant::now();
    let dm_id = loop {
        if let Some(req) = dm::list_dm_requests(me.id.clone(), &state).await?.into_iter().next() {
            dm::accept_dm_request(req.id.clone(), me.id.clone(), &state).await?;
            break req.id;
        }
        if started.elapsed() > WAIT {
            bail!("no DM request arrived within {WAIT:?}");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    println!("PEER_ACCEPTED dm={dm_id}");

    let first = phone_message(&state, &me.id, &dm_id, FIRST).await?;
    let second = phone_message(&state, &me.id, &dm_id, SECOND).await?;
    let filler = std::env::var("REACTION_PEER_FILLER")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_FILLER);
    for n in 1..=filler {
        messages::send_message(
            dm_id.clone(),
            me.id.clone(),
            format!("filler {n}"),
            None,
            None,
            Some(me.username.clone()),
            &state,
        )
        .await
        .with_context(|| format!("send filler {n}"))?;
    }
    println!("PEER_FILLED");

    for (n, id, emoji) in [(1, &first, "❤️"), (2, &second, "🎉")] {
        wait_for_signal(&signals, &format!("go-react-{n}")).await?;
        messages::add_reaction(id.clone(), me.id.clone(), emoji.to_string(), &state)
            .await
            .with_context(|| format!("react with {emoji}"))?;
        println!("PEER_REACTED_{n}");
    }
    // Pushes go out on spawned tasks on the DS; let them leave before exiting.
    tokio::time::sleep(Duration::from_secs(5)).await;
    Ok(())
}
