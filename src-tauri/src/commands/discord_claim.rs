//! Claiming forwarded Discord messages (#2465): thin shims over `pollis_core::commands::discord_claim`.

use std::sync::Arc;

use pollis_core::commands::discord_claim::{self as core, DiscordClaim, DiscordClaimReturn, DiscordClaimStart};
use pollis_core::error::Result;
use pollis_core::state::AppState;
use tauri::State;

/// Discord's step ends on the relay's result page, in the system browser (#2545); collect it
/// with `discord_claim_pickup`.
#[tauri::command]
pub async fn discord_claim_begin(
    group_id: String,
    conversation_id: Option<String>,
    invite_token: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<DiscordClaimStart> {
    core::discord_claim_begin(&state, group_id, conversation_id, invite_token, DiscordClaimReturn::Page).await
}

#[tauri::command]
pub async fn discord_claim_pickup(nonce: String, state: State<'_, Arc<AppState>>) -> Result<Option<DiscordClaim>> {
    core::discord_claim_pickup(&state, nonce).await
}

#[tauri::command]
pub async fn discord_claim_complete(
    attestation: Option<String>,
    error: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<DiscordClaim> {
    core::discord_claim_complete(&state, attestation, error).await
}

#[tauri::command]
pub async fn discord_claim_cancel(nonce: String) -> Result<()> {
    core::discord_claim_cancel(nonce).await
}

#[tauri::command]
pub async fn discord_claims(group_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<DiscordClaim>> {
    core::discord_claims(&state, group_id).await
}

#[tauri::command]
pub async fn discord_claim_withdraw(
    group_id: String,
    conversation_id: String,
    claim_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<()> {
    core::discord_claim_withdraw(&state, group_id, conversation_id, claim_id).await
}
