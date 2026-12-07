//! Telegram import (#2416) through the real commands and the in-process DS:
//! the structure step, then the shared history poster (`import_channel_history`).
//! A group's export lands as unclaimed messages carrying a `telegram` origin; a
//! member who is already in the group receives them with the author, time and
//! reply link; a file the export left out becomes a line naming it and an
//! entry on the channel's report; and a second run posts nothing twice.
//!
//! The fixture used here has no file on disk (its one photo was left out of
//! the export); uploads go through the ordinary attachment path the other
//! flows cover.

use std::path::PathBuf;

use crate::harness::{wipe, TestClient};
use pollis_core::commands::import::{
    import_apply, import_channel_history, import_preview, HistoryBatch, MissingReason, SourceKind,
};
use pollis_core::commands::messages::MessageOrigin;
use serial_test::serial;

fn fixture() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../pollis-import/tests/fixtures/telegram-plain")
        .to_string_lossy()
        .into_owned()
}

async fn history(client: &TestClient, group_id: &str, channel: &str) -> HistoryBatch {
    client.activate();
    import_channel_history(
        SourceKind::Telegram,
        fixture(),
        client.user_id().to_string(),
        group_id.to_string(),
        channel.to_string(),
        None,
        None,
        &client.state,
    )
    .await
    .expect("history batch")
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_telegram_export_lands_as_unclaimed_messages_once() {
    wipe().await;
    let mut ada = TestClient::new().await;
    ada.sign_up("telegram-import-ada@pollis.test").await;
    let mut ben = TestClient::new().await;
    let ben_profile = ben.sign_up("telegram-import-ben@pollis.test").await;
    // The group the export goes into: named like the Telegram group, so the
    // preview offers it, with Ben already a member.
    let group_id = ada.create_group("Book Club").await;
    let channel_id = ada.general_channel_id(&group_id).await;
    ada.invite(&group_id, &ben_profile.username).await;
    let invite = ben.first_pending_invite().await.expect("ben has an invite");
    ben.accept_invite(invite["id"].as_str().expect("invite id")).await;
    ben.poll().await;
    ada.process_commits_for(&channel_id).await;

    ada.activate();
    let preview = import_preview(SourceKind::Telegram, fixture(), ada.user_id().to_string(), None, None, &ada.state)
        .await
        .expect("preview");
    assert_eq!(preview.plan.group.name, "Book Club");
    assert_eq!(preview.target.as_ref().map(|t| t.group_id.as_str()), Some(group_id.as_str()));
    assert_eq!(preview.plan.channels.len(), 1);
    assert!(preview.plan.channels[0].exists, "general is already there");
    assert_eq!(preview.plan.totals.messages, 2);
    let channel = preview.plan.channels[0].source_id.clone();

    let applied = import_apply(
        SourceKind::Telegram,
        fixture(),
        ada.user_id().to_string(),
        Some(group_id.clone()),
        None,
        &ada.state,
    )
    .await
    .expect("apply");
    assert!(applied.failures.is_empty(), "{:?}", applied.failures);
    assert_eq!(applied.channels_created, 0);

    let first = history(&ada, &group_id, &channel).await;
    assert!(first.failures.is_empty(), "{:?}", first.failures);
    assert_eq!((first.total, first.posted, first.already_posted, first.done), (2, 2, 0, true));
    assert_eq!(first.files_missing.len(), 1);
    assert_eq!(first.files_missing[0].reason, MissingReason::NotInExport);
    assert_eq!(first.files_missing[0].message_id, "101");

    ben.poll().await;
    let rows = ben.fetch_channel_messages(&channel_id).await;
    let imported: Vec<&serde_json::Value> = rows.iter().filter(|m| !m["origin"].is_null()).collect();
    assert_eq!(imported.len(), 2, "{rows:?}");
    let hello = imported.iter().find(|m| m["content"] == "Hello").expect("the first message");
    let origin: MessageOrigin = serde_json::from_value(hello["origin"].clone()).expect("an origin");
    assert_eq!(origin.source, "telegram");
    assert_eq!(origin.author_id, "1001");
    assert_eq!(origin.author_name, "Ada");
    assert_eq!(origin.message_id, "100");
    assert_eq!(origin.sent_at, 1_682_964_000_000);
    assert_eq!(hello["sender_id"], ada.user_id(), "posted by the importing admin");

    let photo = imported.iter().find(|m| m["origin"]["message_id"] == "101").expect("the photo message");
    assert_eq!(photo["content"], "[file not imported: photo in message 101]");
    assert_eq!(photo["origin"]["author_name"], "Telegram user 1009");
    assert_eq!(photo["origin"]["reply_to"], "100");
    assert_eq!(photo["reply_to_id"], hello["id"], "the reply links to the imported message");

    // #2429: imported history notifies nobody: no push asked for, and no unread for Ben.
    for m in &imported {
        let id = m["id"].as_str().expect("id");
        let sent = crate::harness::sent_push_audience(id).expect("the send reached the DS");
        assert_eq!((sent.push_to, sent.push_mentions), (None, None), "{id}");
    }
    ben.activate();
    let counts = ben.invoke_json("get_unread_counts", serde_json::json!({ "userId": ben.user_id() })).await;
    assert!(
        !counts.as_array().expect("counts").iter().any(|u| u["conversation_id"] == channel_id),
        "imported messages are not unread: {counts:?}"
    );

    // A lost cursor (or a run from scratch) finds everything already posted.
    {
        let guard = ada.state.local_db.lock().await;
        guard
            .as_ref()
            .expect("signed in")
            .conn()
            .execute("DELETE FROM kv WHERE key LIKE 'import_history_cursor:%'", [])
            .expect("drop the cursor");
    }
    let again = history(&ada, &group_id, &channel).await;
    assert_eq!((again.posted, again.already_posted, again.done), (0, 2, true), "{again:?}");
    ben.poll().await;
    let rows = ben.fetch_channel_messages(&channel_id).await;
    assert_eq!(rows.iter().filter(|m| !m["origin"].is_null()).count(), 2, "nothing posted twice");
}
