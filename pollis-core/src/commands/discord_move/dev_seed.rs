//! A moved group, seeded without Discord or the relay (#1180): the device test peer
//! (`pollis-tui/examples/discord_move_peer.rs`) plays the relay's part against the dev DS, so
//! the apps can be driven through a group that has already moved. Test builds only.
//!
//! It does what the relay does, with the relay's own wire: an admin's ticket registers a writer,
//! the writer binds a test server (an id the dev relay treats as one of its test servers, so the
//! dev relay's sign-in page vouches for its members), and every record is sealed to the group's
//! newest ingest key.

use std::sync::Arc;

use base64::Engine as _;
use sha2::Digest as _;

use pollis_api::ingest::{IngestKind, RelayRecord};

use super::{keys, seal};
use crate::error::{Error, Result};
use crate::state::AppState;

/// One Discord message to import.
pub struct Imported {
    pub discord_message_id: String,
    pub author_id: String,
    pub author_name: String,
    pub text: String,
    pub sent_at_ms: i64,
}

/// The Pollis id the relay gives an imported message (`worker/ids.ts`).
pub fn message_id(group_id: &str, discord_channel_id: &str, discord_message_id: &str, ms: i64) -> String {
    let mut h = sha2::Sha256::new();
    h.update(b"pollis-discord-move-v1");
    for part in [group_id, discord_channel_id, discord_message_id] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    let digest = h.finalize();
    let mut random = [0u8; 16];
    random[6..].copy_from_slice(&digest[..10]);
    ulid::Ulid::from_parts(ms.max(0) as u64, u128::from_be_bytes(random)).to_string()
}

async fn relay_post(state: &Arc<AppState>, path: &str, body: serde_json::Value, writer: Option<&str>) -> Result<serde_json::Value> {
    let base = state.config.pollis_delivery_url.clone().ok_or_else(|| Error::Other(anyhow::anyhow!("no DS")))?;
    let mut req = crate::net::overlay::http_client(None).post(format!("{}{path}", base.trim_end_matches('/'))).json(&body);
    if let Some(w) = writer {
        req = req.bearer_auth(w);
    }
    let resp = req.send().await.map_err(|e| Error::Other(anyhow::anyhow!("{path}: {e}")))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(Error::Other(anyhow::anyhow!("{path}: {status} {text}")));
    }
    Ok(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
}

/// Seed a live move into `group_id` (the caller is its admin): server `guild_id` named
/// `server_name`, its channel `discord_channel_id` imported into Pollis channel `channel_id`
/// with `messages`. Returns the token of the group's Discord-gated invite.
#[allow(clippy::too_many_arguments)]
pub async fn seed_live_move(
    state: &Arc<AppState>,
    group_id: &str,
    guild_id: &str,
    server_name: &str,
    channel_id: &str,
    discord_channel_id: &str,
    messages: &[Imported],
) -> Result<String> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    keys::ring_caught_up(state, group_id, &user_id).await?;
    let ring = keys::ensure_ring(state, group_id, &user_id, true)
        .await?
        .ok_or_else(|| Error::Other(anyhow::anyhow!("no ingest ring")))?;
    let key_id = ring.version();
    let public = ring.public(key_id).ok_or_else(|| Error::Other(anyhow::anyhow!("no public key")))?;

    let ticket = super::ticket(state, group_id, &user_id).await?;
    let mut secret = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut secret);
    let writer = format!("pmw_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret));
    let writer_hash = hex::encode(sha2::Sha256::digest(writer.as_bytes()));
    relay_post(state, "/v1/relay/writer", serde_json::json!({ "group_id": group_id, "ticket": ticket, "writer_hash": writer_hash }), None).await?;
    relay_post(state, "/v1/relay/bind", serde_json::json!({ "group_id": group_id, "guild_id": guild_id, "server_name": server_name }), Some(&writer)).await?;
    relay_post(state, "/v1/relay/progress", serde_json::json!({ "group_id": group_id, "state": "copying", "channels_total": 1 }), Some(&writer)).await?;

    let mut records = Vec::new();
    for m in messages {
        let id = message_id(group_id, discord_channel_id, &m.discord_message_id, m.sent_at_ms);
        let body = serde_json::json!({
            "v": 1,
            "discord_channel_id": discord_channel_id,
            "discord_message_id": m.discord_message_id,
            "author": { "id": m.author_id, "name": m.author_name, "username": m.author_name.to_lowercase() },
            "sent_at": m.sent_at_ms,
            "content": m.text,
        });
        let fields = seal::RecordFields {
            group_id,
            record_id: &id,
            conversation_id: channel_id,
            kind: IngestKind::Message.as_str(),
            target_id: None,
            quiet: true,
            sent_at_ms: m.sent_at_ms,
        };
        let sealed = seal::seal(&public, key_id, &fields, body.to_string().as_bytes())
            .map_err(|e| Error::Crypto(e.to_string()))?;
        records.push(RelayRecord {
            id,
            conversation_id: channel_id.to_string(),
            kind: IngestKind::Message,
            target_id: None,
            key_id,
            ciphertext: base64::engine::general_purpose::STANDARD.encode(sealed),
            quiet: true,
            sent_at_ms: m.sent_at_ms,
            attachments: Vec::new(),
        });
    }
    relay_post(state, "/v1/relay/records", serde_json::json!({ "group_id": group_id, "records": records }), Some(&writer)).await?;
    relay_post(
        state,
        "/v1/relay/progress",
        serde_json::json!({ "group_id": group_id, "state": "live", "channels_done": 1, "messages_done": messages.len(), "invite_pinned": true }),
        Some(&writer),
    )
    .await?;

    let link = crate::commands::groups::create_group_invite_link_gated(group_id.to_string(), user_id.clone(), state).await?;
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::ingest::MoveInviteBody { group_id: group_id.to_string(), invite_link_id: link.id, actor_id: Some(user_id) },
    )
    .await?;
    Ok(link.token)
}
