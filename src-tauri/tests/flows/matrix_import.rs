//! Matrix import (#2417) through the real commands, send path and in-process
//! DS (with its in-process R2): two Element room exports land in an existing
//! group as two channels (the structure step), then the shared history poster
//! (`import_channel_history`) posts each room's messages. They reach another
//! member as unclaimed messages carrying a `matrix` origin (author, event id,
//! times, reaction counts); replies and threads link, the pin is set, files
//! arrive from the export (a ZIP entry included), a file the export lacks is
//! named instead, skipped events stay out, and a re-run posts nothing twice.

use std::path::PathBuf;

use crate::harness::{wipe, TestClient};
use pollis_core::commands::import::{
    import_apply, import_channel_history, import_preview, ImportApplyOptions, MissingReason, SourceKind,
};
use serde_json::{json, Value};
use serial_test::serial;

fn fixture() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../pollis-import/tests/fixtures/matrix")
        .to_string_lossy()
        .into_owned()
}

fn by_text<'a>(rows: &'a [Value], text: &str) -> &'a Value {
    rows.iter().find(|m| m["content"] == text).unwrap_or_else(|| {
        let all: Vec<&Value> = rows.iter().map(|m| &m["content"]).collect();
        panic!("no row {text:?} in {all:?}")
    })
}

/// Every room's history, batch by batch as the page does: (posted, already posted, missing files).
async fn post_all(client: &TestClient, group_id: &str, rooms: &[String]) -> (u32, u32, Vec<MissingReason>) {
    client.activate();
    let (mut posted, mut already, mut missing) = (0, 0, Vec::new());
    for room in rooms {
        loop {
            let b = import_channel_history(
                SourceKind::Matrix,
                fixture(),
                client.user_id().to_string(),
                group_id.to_string(),
                room.clone(),
                Some(4),
                None,
                &client.state,
            )
            .await
            .expect("history batch");
            assert!(b.failures.is_empty(), "{:?}", b.failures);
            posted += b.posted;
            already += b.already_posted;
            if b.done {
                missing.extend(b.files_missing.iter().map(|f| f.reason));
                break;
            }
        }
    }
    (posted, already, missing)
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn matrix_rooms_arrive_as_unclaimed_messages_once() {
    wipe().await;
    let mut ana = TestClient::new().await;
    ana.sign_up("matrix-import-ana@pollis.test").await;
    let mut bo = TestClient::new().await;
    let bo_profile = bo.sign_up("matrix-import-bo@pollis.test").await;
    let group_id = ana.create_group("Party").await;
    ana.invite(&group_id, &bo_profile.username).await;
    let invite = bo.first_pending_invite().await.expect("Bo has an invite");
    bo.accept_invite(invite["id"].as_str().unwrap()).await;
    bo.poll().await;
    let uid = ana.user_id().to_string();
    ana.activate();

    // Dry run: two channels, history to import, nothing written.
    let preview = import_preview(SourceKind::Matrix, fixture(), uid.clone(), Some(group_id.clone()), None, &ana.state)
        .await
        .expect("preview");
    assert!(preview.plan.source.imports_history());
    assert_eq!(preview.plan.totals.to_create_channels, 2);
    assert_eq!(preview.plan.totals.undecryptable, 2);
    let rooms: Vec<String> = preview.plan.channels.iter().map(|c| c.source_id.clone()).collect();

    let applied = import_apply(
        SourceKind::Matrix,
        fixture(),
        uid.clone(),
        Some(group_id.clone()),
        Some(ImportApplyOptions::default()),
        &ana.state,
    )
    .await
    .expect("apply");
    assert!(applied.failures.is_empty(), "{:?}", applied.failures);
    assert_eq!(applied.channels_created, 2);

    // Quests: image, file, sticker, bridged text, notice, and the file not in
    // the export (named in its line). Tavern: 7 in the room, 2 in the thread.
    let (posted, already, missing) = post_all(&ana, &group_id, &rooms).await;
    assert_eq!((posted, already), (15, 0));
    assert_eq!(missing, [MissingReason::NotInExport]);

    let channels = bo.list_group_channels(&group_id).await;
    let id_of = |name: &str| {
        channels.iter().find(|c| c["name"] == name).and_then(|c| c["id"].as_str()).unwrap_or_else(|| panic!("no #{name}")).to_string()
    };
    let (tavern, quests) = (id_of("Tavern"), id_of("Quests"));
    bo.poll().await;
    bo.process_commits_for(&tavern).await;
    bo.process_commits_for(&quests).await;

    // Bo sees each message as its Matrix author's, with the origin inside the ciphertext.
    let rows = bo.fetch_channel_messages(&tavern).await;
    let welcome = by_text(&rows, "Welcome to the **tavern**, friends");
    assert_eq!(welcome["sender_id"], uid, "posted by the importing admin");
    assert_eq!(welcome["origin"]["source"], "matrix");
    assert_eq!(welcome["origin"]["author_id"], "@ash:example.org");
    assert_eq!(welcome["origin"]["author_name"], "Ash");
    assert_eq!(welcome["origin"]["sent_at"], 1_764_000_480_000i64);
    assert_eq!(welcome["origin"]["edited_at"], 1_764_001_800_000i64);
    assert_eq!(welcome["origin"]["reactions"], json!([{ "name": "👍", "count": 2 }, { "name": "🎉", "count": 1 }]));
    let thanks = by_text(&rows, "Thanks @Ash!");
    assert_eq!(thanks["origin"]["author_name"], "Bo");
    assert_eq!(thanks["reply_to_id"], welcome["id"], "the reply links to the imported original");
    by_text(&rows, "\\* Carol waves at everyone");
    by_text(&rows, "typo message");
    by_text(&rows, "Poll: Next session?\n- Friday\n- Saturday");
    assert!(
        !rows.iter().any(|m| {
            let text = m["content"].as_str().unwrap_or_default();
            text.contains("Unable to decrypt") || text.contains("hijacked")
        }),
        "skipped events stay out"
    );

    // The thread hangs off its root, and its replies name their thread's root.
    let root = by_text(&rows, "Who brings snacks?");
    let replies = bo.read_thread(root["id"].as_str().unwrap()).await;
    let texts: Vec<&str> = replies.iter().filter_map(|m| m["content"].as_str()).collect();
    assert!(texts.contains(&"Me!") && texts.contains(&"Bring dice too"), "{texts:?}");
    let me = replies.iter().find(|m| m["content"] == "Me!").expect("a thread reply");
    assert_eq!(me["origin"]["thread_parent"], root["origin"]["message_id"]);

    // The pin, as it was in the room.
    let pins = bo.invoke_json("list_pinned_messages", json!({ "conversationId": tavern, "userId": bo.user_id() })).await;
    let pins = pins.as_array().expect("pins");
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0]["message_id"], welcome["id"]);

    // Files came from the export folder; the one it lacks is named.
    let rows = bo.fetch_channel_messages(&quests).await;
    let with_files: Vec<&Value> = rows.iter().filter(|m| m["content"].as_str().is_some_and(|c| c.contains("\"_att\""))).collect();
    assert_eq!(with_files.len(), 3, "map.png, notes.pdf and the sticker");
    assert!(with_files.iter().all(|m| m["origin"]["source"] == "matrix"));
    assert!(rows.iter().any(|m| m["content"] == "[file not imported: huge-dungeon.png]"));
    let dax = by_text(&rows, "hello from **the bridge**\n\n- one\n- two\n\n```python\nprint(\"*hi*\")\n```");
    assert_eq!(dax["origin"]["author_id"], "@dax_telegram_42:t2bot.io", "a bridged user is their own sender");
    let total = bo.fetch_channel_messages(&tavern).await.len() + rows.len();

    // A re-run creates nothing; with its cursors gone it finds every message already posted.
    let second = import_apply(
        SourceKind::Matrix,
        fixture(),
        uid.clone(),
        Some(group_id.clone()),
        Some(ImportApplyOptions::default()),
        &ana.state,
    )
    .await
    .expect("apply again");
    assert!(second.failures.is_empty(), "{:?}", second.failures);
    assert_eq!(second.channels_created, 0);
    {
        let guard = ana.state.local_db.lock().await;
        guard
            .as_ref()
            .expect("signed in")
            .conn()
            .execute("DELETE FROM kv WHERE key LIKE 'import_history_%'", [])
            .expect("drop the cursors");
    }
    let (posted, already, _) = post_all(&ana, &group_id, &rooms).await;
    assert_eq!((posted, already), (0, 15));
    bo.poll().await;
    bo.process_commits_for(&tavern).await;
    bo.process_commits_for(&quests).await;
    let after = bo.fetch_channel_messages(&tavern).await.len() + bo.fetch_channel_messages(&quests).await.len();
    assert_eq!(after, total);
}
