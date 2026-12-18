//! Claiming forwarded Discord messages (#2465) through the real send and ingest paths: a
//! member's claim record reaches the others, the earliest claim wins, another member is told
//! the account is taken, an admin revokes a claim, and the claimer unclaims. The relay's step is
//! stood in for by the test claim key (`discord_claim::test_key`).

use crate::harness::{wipe, TestClient};
use pollis_core::commands::discord_claim::{
    self, discord_claim_begin, discord_claim_complete, discord_claim_withdraw, discord_claims,
    DiscordClaim, DiscordClaimReturn,
};
use pollis_core::error::{Error, UserError};
use serde_json::json;
use serial_test::serial;

const DISCORD_ID: &str = "80351110224678912";

/// Begin a claim and finish it as the relay would, signing for `discord_id`.
async fn claim(client: &TestClient, group_id: &str, channel_id: &str, discord_id: &str) -> pollis_core::error::Result<DiscordClaim> {
    let start = discord_claim_begin(&client.state, group_id.into(), Some(channel_id.into()), None, DiscordClaimReturn::App)
        .await
        .expect("begin");
    assert!(start.url.contains(&format!("/claim/start?n={}&ret=app", start.nonce)), "{}", start.url);
    let iat = chrono::Utc::now().timestamp_millis();
    let attestation = discord_claim::test_key::attest(discord_id, &start.nonce, iat);
    discord_claim_complete(&client.state, Some(attestation), None).await
}

async fn claims_seen(client: &TestClient, group_id: &str, channel_id: &str) -> Vec<DiscordClaim> {
    // Reading the channel ingests whatever records arrived.
    client.fetch_channel_messages(channel_id).await;
    discord_claims(&client.state, group_id.into()).await.expect("claims")
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_claim_reaches_the_group_and_the_earliest_unrevoked_one_wins() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("claim-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("claim-bob@test.local").await;
    let group_id = alice.create_group("Claims").await;
    let channel_id = alice.general_channel_id(&group_id).await;
    alice.invite(&group_id, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.expect("bob has an invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.process_commits_for(&channel_id).await;

    // Bob claims; Alice's client accepts it, and it shows as no message anywhere.
    let bobs = claim(&bob, &group_id, &channel_id, DISCORD_ID).await.expect("bob claims");
    assert!(bobs.accepted);
    assert_eq!(bobs.user_id, bob.user_id());
    let seen = claims_seen(&alice, &group_id, &channel_id).await;
    assert_eq!(seen, vec![bobs.clone()], "alice accepts bob's claim");
    let rows = alice.fetch_channel_messages(&channel_id).await;
    assert!(rows.iter().all(|m| m["id"] != bobs.claim_id.as_str()), "a claim record is no message: {rows:?}");

    // Claiming again is idempotent for the holder.
    let again = claim(&bob, &group_id, &channel_id, DISCORD_ID).await.expect("bob again");
    assert_eq!(again.claim_id, bobs.claim_id);

    // Alice is told it is taken, and nothing is posted.
    match claim(&alice, &group_id, &channel_id, DISCORD_ID).await {
        Err(Error::User(UserError::DiscordClaimTaken)) => {}
        other => panic!("expected taken, got {other:?}"),
    }

    // A replayed attestation (bound to bob's nonce) cannot be completed by alice.
    let start = discord_claim_begin(&bob.state, group_id.clone(), Some(channel_id.clone()), None, DiscordClaimReturn::App)
        .await
        .unwrap();
    let stolen = discord_claim::test_key::attest(DISCORD_ID, &start.nonce, chrono::Utc::now().timestamp_millis());
    discord_claim::discord_claim_cancel(start.nonce.clone()).await.unwrap();
    assert!(discord_claim_complete(&alice.state, Some(stolen), None).await.is_err());

    // A non-admin cannot revoke alice's claim of another account; alice (admin) revokes bob's.
    let alices_other = claim(&alice, &group_id, &channel_id, "1001").await.expect("alice claims her own");
    claims_seen(&bob, &group_id, &channel_id).await;
    match discord_claim_withdraw(&bob.state, group_id.clone(), channel_id.clone(), alices_other.claim_id.clone()).await {
        Err(Error::UserDetail(UserError::GroupAdminOnly, _)) => {}
        other => panic!("expected admin-only, got {other:?}"),
    }
    discord_claim_withdraw(&alice.state, group_id.clone(), channel_id.clone(), bobs.claim_id.clone())
        .await
        .expect("admin revokes");
    let seen = claims_seen(&bob, &group_id, &channel_id).await;
    assert!(seen.iter().all(|c| c.discord_user_id != DISCORD_ID), "revoked everywhere: {seen:?}");

    // Now alice may claim it; then she unclaims both of hers.
    let alices = claim(&alice, &group_id, &channel_id, DISCORD_ID).await.expect("alice claims");
    assert!(alices.accepted);
    let seen = claims_seen(&bob, &group_id, &channel_id).await;
    assert!(seen.iter().any(|c| c.claim_id == alices.claim_id && c.accepted));
    for id in [alices.claim_id, alices_other.claim_id] {
        discord_claim_withdraw(&alice.state, group_id.clone(), channel_id.clone(), id).await.expect("unclaim");
    }
    assert!(claims_seen(&bob, &group_id, &channel_id).await.is_empty());
    assert!(discord_claims(&alice.state, group_id.clone()).await.unwrap().is_empty());
}

/// #2557: one channel kind. A claim made from a channel an older client created as a voice
/// channel goes through it like through any channel: the former text-only filter takes it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_claim_goes_through_a_former_voice_channel() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("claim-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("claim-bob@test.local").await;
    let group_id = alice.create_group("Claims").await;
    let lounge: serde_json::Value = alice
        .invoke_json(
            "create_channel",
            json!({ "groupId": group_id, "name": "lounge", "description": null,
                    "channelType": "voice", "creatorId": alice.user_id() }),
        )
        .await;
    let lounge = lounge["id"].as_str().expect("channel id").to_string();
    alice.invite(&group_id, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.expect("bob has an invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.process_commits_for(&lounge).await;

    let bobs = claim(&bob, &group_id, &lounge, DISCORD_ID).await.expect("bob claims from the lounge");
    assert!(bobs.accepted);
    assert_eq!(claims_seen(&alice, &group_id, &lounge).await, vec![bobs]);
}
