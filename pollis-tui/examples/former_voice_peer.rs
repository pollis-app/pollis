//! Dev-DS peer for the mobile Maestro `former-voice` flow (#2557).
//!
//! Plays a desktop group member against the phone under test: one channel kind
//! now, so a channel made as a voice channel before #2557 is an ordinary
//! channel that holds text, and mobile lists it like any other.
//!
//! `admin <email> <phone-email>` — sign up, create a group named
//! `$POLLIS_GROUP_NAME` with #General, then create `lounge` exactly as a
//! pre-#2557 client made a voice channel (`channel_type: "voice"` on the wire;
//! the core's own `create_channel` no longer takes a kind). Invite the phone by
//! email once it has signed up (`PEER_INVITED_PHONE`), wait for it to accept
//! (`PEER_SAW_PHONE_JOIN`), post into `lounge` (`PEER_SENT`), then wait for the
//! phone's reply there (`PEER_SAW_REPLY`) and exit 0.
//!
//! `mobile/scripts/maestro-former-voice.sh` drives it. Not a shipping binary.
//!
//!   POLLIS_DATA_DIR=$(mktemp -d) POLLIS_DELIVERY_URL=https://api-dev.pollis.com \
//!   POLLIS_DEV_ACCESS_KEY=… POLLIS_GROUP_NAME=… \
//!   cargo run -p pollis-tui --example former_voice_peer -- admin <email> <phone>

use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use pollis_core::commands::{groups, messages};
use pollis_core::config::Config;
use pollis_core::state::AppState;

/// The dev DS's fixed OTP (`DEV_OTP`); override with `POLLIS_DEV_OTP`.
const DEFAULT_OTP: &str = "000000";
/// How long to wait for the phone at each step.
const WAIT: Duration = Duration::from_secs(600);
/// What the peer posts in the former voice channel, and what the phone answers.
const PEER_TEXT: &str = "hello from the desktop";
const PHONE_TEXT: &str = "hello from the phone";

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

/// A ULID-shaped id (48-bit time + 80 random bits, Crockford base32), as clients mint.
fn new_id() -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis();
    let random = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u128(ms);
        h.finish()
    };
    let bits: u128 = (ms << 80) | ((u128::from(random(1)) << 16) ^ u128::from(random(2) & 0xFFFF)) & ((1u128 << 80) - 1);
    (0..26)
        .rev()
        .map(|i| ALPHABET[((bits >> (i * 5)) & 0x1F) as usize] as char)
        .collect()
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [mode, email, phone] = args.as_slice() else {
        bail!("usage: former_voice_peer admin <email> <phone-email>");
    };
    if mode != "admin" {
        bail!("usage: former_voice_peer admin <email> <phone-email>");
    }
    admin(email, phone).await
}

async fn admin(email: &str, phone: &str) -> Result<()> {
    let group_name = std::env::var("POLLIS_GROUP_NAME").context("POLLIS_GROUP_NAME is required")?;
    let (state, me, handle) = sign_up(email).await?;

    let made = groups::create_group(group_name, None, me.clone(), Some(true), &state)
        .await
        .context("create the group")?;
    let group_id = made.id.clone();

    // A voice channel, as a client from before #2557 made one.
    let lounge = new_id();
    let body = pollis_api::groups::CreateChannelBody {
        id: lounge.clone(),
        group_id: group_id.clone(),
        name: "lounge".to_string(),
        description: None,
        channel_type: "voice".to_string(),
        creator_id: Some(me.clone()),
        category_id: None,
        visibility: None,
        member_ids: Vec::new(),
        discord_move: false,
        role_ids: Vec::new(),
    };
    pollis_core::commands::mls::ds_post_json_for_test(&state, &body)
        .await
        .context("create the voice channel the old way")?;
    println!("PEER_CHANNEL_ID={lounge}");

    // Until the phone has signed up, the invite answers "not found".
    wait_for("invite the phone", || async {
        Ok(groups::send_group_invite(group_id.clone(), me.clone(), phone.to_string(), &state)
            .await
            .ok())
    })
    .await?;
    println!("PEER_INVITED_PHONE");

    let phone_id = wait_for("the phone accepts", || async {
        let members = groups::get_group_members(group_id.clone(), me.clone(), &state).await?;
        Ok(members.into_iter().find(|m| m.user_id != me).map(|m| m.user_id))
    })
    .await?;
    println!("PEER_SAW_PHONE_JOIN");

    messages::send_message(lounge.clone(), me.clone(), PEER_TEXT.to_string(), None, None, Some(handle), &state)
        .await
        .context("post in the former voice channel")?;
    println!("PEER_SENT");

    wait_for("the phone replies in the former voice channel", || async {
        let page = messages::get_channel_messages(me.clone(), lounge.clone(), Some(50), None, &state).await?;
        Ok(page
            .messages
            .iter()
            // Case-insensitive: Android's keyboard capitalises the first word.
            .any(|m| {
                m.sender_id == phone_id
                    && m.content.as_deref().is_some_and(|c| c.to_lowercase().contains(PHONE_TEXT))
            })
            .then_some(()))
    })
    .await?;
    println!("PEER_SAW_REPLY");

    // Wake-ups are sent on spawned tasks; let them leave before exiting.
    tokio::time::sleep(Duration::from_secs(5)).await;
    Ok(())
}
