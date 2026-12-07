//! Dev-DS peer for the mobile Maestro `discord-forwarded` flow (#1180).
//!
//! Plays a Discord bridge against the phone under test, on the DS named by
//! `POLLIS_DELIVERY_URL` (the dev DS — it fixes the OTP): signs up
//! (`PEER_HANDLE=`, `PEER_ID=`), creates a group named `$POLLIS_GROUP_NAME`
//! with #General, invites the phone by email once it has signed up and waits
//! for it to accept (`PEER_SAW_PHONE_JOIN`). Then it posts, as the bridge would:
//! one message of its own, then messages forwarded from Discord through
//! `send_message_with_origin` — two from Alice (`@alice_d`) a minute apart, one
//! from Bob edited on Discord, one from a Discord bot ("GitHub"), and one from
//! Carol replying to Alice's first, which the core links by Discord message id.
//! Last, one message imported from Slack (#1179) by Dana, with a reaction count.
//! Each forwarded message's Pollis id is printed (`A1_ID=`, `A2_ID=`, `B1_ID=`,
//! `GH_ID=`, `C1_ID=`, `SL_ID=`), then `PEER_READY`, and it exits 0.
//!
//! `mobile/scripts/maestro-discord-forwarded.sh` drives it. Not a shipping
//! binary: examples build against pollis-tui's dev-dependencies.
//!
//!   POLLIS_DATA_DIR=$(mktemp -d) POLLIS_DELIVERY_URL=https://api-dev.pollis.com \
//!   POLLIS_GROUP_NAME="Discord test" POLLIS_DEV_ACCESS_KEY=… \
//!   cargo run -p pollis-tui --example discord_forward_peer -- <email> <phone-email>

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use pollis_core::commands::messages::MessageOrigin;
use pollis_core::commands::{groups, messages};
use pollis_core::config::Config;
use pollis_core::state::AppState;

/// The dev DS's fixed OTP (`DEV_OTP`); override with `POLLIS_DEV_OTP`.
const DEFAULT_OTP: &str = "000000";
/// How long to wait for the phone at each step.
const WAIT: Duration = Duration::from_secs(600);

async fn sign_up(email: &str) -> Result<(Arc<AppState>, String, String)> {
    let otp = std::env::var("POLLIS_DEV_OTP").unwrap_or_else(|_| DEFAULT_OTP.to_string());
    let config = Config::from_env().context("POLLIS_DELIVERY_URL (the dev DS) is required")?;
    let ds = config.pollis_delivery_url.clone().unwrap_or_default();
    if !ds.contains("api-dev") && !ds.contains("localhost") {
        bail!("refusing to run against {ds:?} — dev DS only");
    }
    let state = Arc::new(AppState::new(config).await.context("AppState")?);
    pollis_tui::auth::request_otp(&state, email).await?;
    let me = pollis_tui::auth::verify_otp(&state, email, &otp).await?;
    pollis_tui::auth::set_pin_and_init(&state, &me.id, "0000").await?;
    println!("PEER_HANDLE={}", me.username);
    println!("PEER_ID={}", me.id);
    Ok((state, me.id, me.username))
}

/// Retry `f` every few seconds until it answers `Some`, or fail after `WAIT`.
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

/// An origin as the bridge App builds one from a Discord message.
fn origin(
    author_id: &str,
    name: &str,
    username: Option<&str>,
    is_bot: bool,
    message_id: &str,
    sent_at: i64,
) -> MessageOrigin {
    MessageOrigin {
        source: "discord".to_string(),
        author_id: author_id.to_string(),
        author_name: name.to_string(),
        author_username: username.map(str::to_string),
        author_is_bot: is_bot,
        message_id: message_id.to_string(),
        sent_at,
        edited_at: None,
        reply_to: None,
        thread_parent: None,
        reactions: Vec::new(),
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [email, phone] = args.as_slice() else {
        bail!("usage: discord_forward_peer <email> <phone-email>");
    };
    let group_name = std::env::var("POLLIS_GROUP_NAME").context("POLLIS_GROUP_NAME is required")?;
    let (state, me, handle) = sign_up(email).await?;

    let made = groups::create_group(group_name, None, me.clone(), Some(true), Some(false), &state)
        .await
        .context("create the group")?;
    let group_id = made.id.clone();

    // Until the phone has signed up, the invite answers "not found".
    wait_for("invite the phone", || async {
        Ok(groups::send_group_invite(group_id.clone(), me.clone(), phone.to_string(), &state)
            .await
            .ok())
    })
    .await?;
    println!("PEER_INVITED_PHONE");

    wait_for("the phone accepts", || async {
        let members = groups::get_group_members(group_id.clone(), me.clone(), &state).await?;
        Ok(members.into_iter().find(|m| m.user_id != me).map(|m| m.user_id))
    })
    .await?;
    println!("PEER_SAW_PHONE_JOIN");

    let general = groups::list_group_channels(group_id.clone(), me.clone(), &state)
        .await?
        .into_iter()
        .next()
        .context("the group has a channel")?
        .id;

    // The bridge's own message: drawn as the peer, no Discord tag.
    messages::send_message(
        general.clone(),
        me.clone(),
        "bridge online".to_string(),
        None,
        None,
        Some(handle.clone()),
        &state,
    )
    .await
    .context("post the bridge's own message")?;

    // Sent on Discord an hour ago, a minute apart.
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let t0 = now - 3_600_000;
    let alice = |id: &str, at: i64| origin("100000000000000001", "Alice", Some("alice_d"), false, id, at);
    let mut bob = origin("100000000000000002", "Bob", None, false, "900000000000000003", t0 + 120_000);
    bob.edited_at = Some(t0 + 150_000);
    let github = origin("100000000000000003", "GitHub", None, true, "900000000000000004", t0 + 180_000);
    let mut carol = origin("100000000000000004", "Carol", None, false, "900000000000000005", t0 + 240_000);
    carol.reply_to = Some("900000000000000001".to_string());

    let forwarded = [
        ("A1_ID", "hello from discord", alice("900000000000000001", t0)),
        ("A2_ID", "second line from alice", alice("900000000000000002", t0 + 60_000)),
        ("B1_ID", "bob here", bob),
        ("GH_ID", "build passed", github),
        ("C1_ID", "replying to alice", carol),
    ];
    for (key, text, o) in forwarded {
        let sent = messages::send_message_with_origin(None, general.clone(), me.clone(), text.to_string(), o, &state)
            .await
            .with_context(|| format!("forward {key}"))?;
        println!("{key}={}", sent.id);
    }

    // A message imported from a Slack export (#1179): the Slack tag and its reaction counts.
    let dana = MessageOrigin {
        source: "slack".to_string(),
        author_id: "U0DANA".to_string(),
        author_name: "Dana".to_string(),
        author_username: None,
        author_is_bot: false,
        message_id: "1704704400.000200".to_string(),
        sent_at: t0 + 300_000,
        edited_at: None,
        reply_to: None,
        thread_parent: None,
        reactions: vec![messages::OriginReaction { name: "\u{1f389}".to_string(), count: 3 }],
    };
    let sent = messages::send_message_with_origin(None, general.clone(), me.clone(), "imported from slack".to_string(), dana, &state)
        .await
        .context("post the Slack-imported message")?;
    println!("SL_ID={}", sent.id);
    println!("PEER_READY");

    // Wake-ups are sent on spawned tasks; let them leave before exiting.
    tokio::time::sleep(Duration::from_secs(5)).await;
    Ok(())
}
