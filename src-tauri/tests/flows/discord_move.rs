//! Moving a group from Discord end to end (#1180, `docs/discord-move.md`): real clients on the
//! in-process DS, the relay's own code over a mocked Discord between them
//! (`pollis-discord-relay/worker-tests/e2e-server.ts`, in-memory Durable Objects), writing into
//! the group through the DS, sealed to the group's ingest key.
//!
//! Needs `node` 22+ and `pnpm install --filter pollis-discord-relay` once.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};
use serial_test::serial;

use pollis_core::commands::discord_claim::{self, DiscordClaimReturn};
use pollis_core::commands::discord_move::{self, authors, MappingAction, MappingEntry, Proposed};
use pollis_core::error::{Error, UserError};

use crate::harness::{arm_ds_fault, clear_ds_fault, delivery_url, set_shared_attachments, wipe, writable_remote, DsFault, TestClient, MOVE_TICKET_KEY};

const RELAY_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-discord-relay");
const IMPORT_SENDER: &str = pollis_api::ingest::IMPORT_SENDER_ID;

/// The relay over a mocked Discord, on a loopback port; killed when dropped.
struct Relay {
    child: Child,
    port: u16,
}

impl Relay {
    async fn start() -> Relay {
        let ds = delivery_url().await;
        let key = base64::engine::general_purpose::STANDARD.encode(MOVE_TICKET_KEY);
        let mut child = Command::new("node")
            .arg("worker-tests/e2e-server.ts")
            .current_dir(RELAY_DIR)
            .env("DS_URL", ds)
            .env("MOVE_KEY", key)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node: the relay's e2e server needs Node 22+");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).expect("relay port");
        let port = line.trim().strip_prefix("listening ").and_then(|p| p.parse().ok()).expect("listening <port>");
        std::env::set_var(discord_move::RELAY_URL_ENV, format!("http://127.0.0.1:{port}"));
        Relay { child, port }
    }

    fn call(&self, path: &str, body: Value) -> Value {
        let port = self.port;
        let path = path.to_string();
        // A blocking socket off the async runtime: the relay calls back into the in-process DS.
        let (status, text) = std::thread::spawn(move || http_call(port, "POST", &path, &body.to_string()))
            .join()
            .expect("relay call");
        assert_eq!(status, 200, "{text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::env::remove_var(discord_move::RELAY_URL_ENV);
    }
}

fn http_call(port: u16, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect relay");
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body.as_bytes()).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("header end");
    let status = String::from_utf8_lossy(&raw[..split]).split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap();
    (status, String::from_utf8_lossy(&raw[split + 4..]).into_owned())
}

/// The query of `pollis://…?…` as a map.
fn query(location: &str) -> HashMap<String, String> {
    let q = location.split_once('?').map(|(_, q)| q).unwrap_or("");
    url::form_urlencoded::parse(q.as_bytes()).into_owned().collect()
}

struct Ids {
    general: String,
    news: String,
    quiet: String,
    owner: String,
    moderator: String,
    member: String,
}

fn ids(relay: &Relay) -> Ids {
    let v = relay.call("/__test/ids", json!({}));
    let ch = |k: &str| v["channels"][k].as_str().unwrap().to_string();
    Ids {
        general: ch("GENERAL"),
        news: ch("NEWS"),
        quiet: ch("QUIET"),
        owner: v["owner"].as_str().unwrap().into(),
        moderator: v["moderator"].as_str().unwrap().into(),
        member: v["member"].as_str().unwrap().into(),
    }
}

/// Begin, Discord's Add to server as the server's owner, and the app learning it (#2545): the
/// browser ends on the relay's page, and the app reads the outcome from the move's status.
async fn link(admin: &TestClient, relay: &Relay, group: &str, ids: &Ids) {
    let begin = discord_move::discord_move_begin(&admin.state, group.into()).await.expect("begin");
    let waiting = discord_move::discord_move_complete(&admin.state, group.into(), HashMap::new()).await.expect("waiting");
    assert_eq!(waiting.state, "linking", "still waiting on Discord is not an error");
    let back = relay.call("/__test/authorize", json!({ "url": begin.authorize_url, "user": ids.owner }));
    assert!(back["location"].is_null(), "no redirect into the app: {back}");
    assert!(back["page"].as_str().unwrap().contains("pollis://discord-move?group="), "{back}");
    let status = discord_move::discord_move_complete(&admin.state, group.into(), HashMap::new()).await.expect("complete");
    assert_eq!(status.state, "review");
    assert_eq!(status.server_name.as_deref(), Some("Dragon's Den <&>"));
}

/// Run the relay's backfill until it is live.
fn drain(relay: &Relay, group: &str) {
    for _ in 0..20 {
        let v = relay.call("/__test/drain", json!({ "group": group }));
        if v["meta"]["state"] == "live" {
            return;
        }
    }
    panic!("the backfill did not finish");
}

fn imported(rows: &[Value]) -> Vec<&Value> {
    rows.iter().filter(|m| m["sender_id"] == IMPORT_SENDER).collect()
}

/// The Discord invite the bot pinned: the token of its `pollis.com/invite/` link.
async fn invite_token(admin: &TestClient, group: &str) -> String {
    let links = pollis_core::commands::groups::list_group_invite_links(group.into(), admin.user_id().into(), &admin.state)
        .await
        .unwrap();
    assert_eq!(links.len(), 1, "the move makes one invite link");
    // The token itself is only in the bot's post; the test reads it from the relay's mock.
    let posts = admin.relay_posts();
    posts.into_iter().find_map(|p| p.split("pollis.com/invite/").nth(1).map(|t| t.split_whitespace().next().unwrap().to_string())).expect("pinned invite")
}

trait Posts {
    fn relay_posts(&self) -> Vec<String>;
}

impl Posts for TestClient {
    fn relay_posts(&self) -> Vec<String> {
        LAST_POSTS.with(|p| p.borrow().clone())
    }
}

thread_local! {
    static LAST_POSTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn capture_posts(relay: &Relay) {
    let v = relay.call("/__test/posts", json!({}));
    let posts: Vec<String> = v["posts"].as_array().unwrap().iter().map(|p| p["content"].as_str().unwrap().to_string()).collect();
    LAST_POSTS.with(|p| *p.borrow_mut() = posts);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_server_moves_into_a_new_group_quietly_with_files_then_live_edits_and_deletes_then_finishes() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("move-alice@test.local").await;
    let group = alice.create_group("Dragons").await;
    let general = alice.general_channel_id(&group).await;

    let sources = discord_move::move_sources(&alice.state).await;
    assert_eq!(sources[0].id, "discord");
    assert_eq!(sources[0].kind, "live");

    link(&alice, &relay, &group, &ids).await;
    // A second begin, once a server is bound, is refused.
    assert!(matches!(
        discord_move::discord_move_begin(&alice.state, group.clone()).await,
        Err(Error::User(UserError::DiscordMoveInProgress))
    ));

    // The review: #general matches the new group's #general by slug; the rest would be created.
    let preview = discord_move::discord_move_preview(&alice.state, group.clone()).await.expect("preview");
    let by_id: HashMap<&str, &discord_move::PreviewChannel> = preview.channels.iter().map(|c| (c.discord_id.as_str(), c)).collect();
    assert_eq!(by_id[ids.general.as_str()].proposed, Proposed::Merge { pollis_channel_id: general.clone() });
    assert_eq!(by_id[ids.news.as_str()].proposed, Proposed::Create);
    assert_eq!(by_id[ids.news.as_str()].slug, "announcements");

    let mapping = vec![
        MappingEntry { discord_id: ids.general.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) },
        MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Create, pollis_channel_id: None },
        MappingEntry { discord_id: ids.quiet.clone(), action: MappingAction::Skip, pollis_channel_id: None },
    ];
    let status = discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.expect("configure");
    assert_eq!(status.state, "copying");
    drain(&relay, &group);
    let status = discord_move::discord_move_status(&alice.state, group.clone()).await.unwrap();
    assert_eq!(status.state, "live");
    assert_eq!(status.channels.done, 2);
    assert_eq!(status.messages.done, 253);
    assert!(status.invite_pinned);
    let news = alice.list_group_channels(&group).await.into_iter().find(|c| c["name"] == "announcements").expect("created")["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Every message arrives under its original time, with its Discord author, quietly.
    let rows = alice.fetch_channel_messages(&general).await;
    let mine = imported(&rows);
    assert!(mine.len() >= 50, "{} imported rows on the first page", mine.len());
    let first = mine.iter().find(|m| m["content"].as_str().is_some_and(|c| c.contains("general 249"))).expect("newest");
    assert_eq!(first["origin"]["source"], "discord");
    assert_eq!(first["origin"]["author_id"], ids.member.as_str());
    assert_eq!(first["origin"]["on_pollis"], false);
    assert!(first["sent_at"].as_str().unwrap().starts_with("2026-11-01"), "{}", first["sent_at"]);
    let unread = alice.invoke_json("get_unread_counts", json!({ "userId": alice.user_id() })).await;
    assert!(unread.as_array().unwrap().iter().all(|c| c["conversation_id"] != general.as_str()), "backfill is quiet: {unread}");
    let news_rows = alice.fetch_channel_messages(&news).await;
    assert_eq!(imported(&news_rows).len(), 3);

    // Files: every "…0" message shares one file, stored once as a shared object.
    let with_file: Vec<&&Value> = mine.iter().filter(|m| m["content"].as_str().unwrap_or("").contains("\"_att\"")).collect();
    assert!(!with_file.is_empty());
    let att: Value = serde_json::from_str(with_file[0]["content"].as_str().unwrap()).unwrap();
    let object = att["_att"][0]["hash"].as_str().unwrap().to_string();
    assert!(object.starts_with("v2-"));
    // The authors' pictures are shared objects too: one, as every test author has the same.
    let picture = first["origin"]["author_avatar"]["content_hash"].as_str().expect("the author's picture").to_string();
    let mut stored: Vec<String> = crate::fake_r2::keys().into_iter().filter(|k| k.starts_with("media/v2-")).collect();
    stored.sort();
    let mut want = vec![format!("media/{object}.enc"), format!("media/{picture}.enc")];
    want.sort();
    assert_eq!(stored, want, "one object for 26 messages, and one picture");
    // A member downloads and opens it like any attachment.
    let bytes = pollis_core::commands::r2::download_media(
        att["_att"][0]["key"].as_str().unwrap().into(),
        object.clone(),
        att["_att"][0]["sha"].as_str().unwrap().into(),
        pollis_core::commands::r2::AttachmentKeyScope::Content,
        &alice.state,
    )
    .await
    .expect("download");
    assert_eq!(bytes, b"file at /attachments/a.png".to_vec());

    // Search covers imported messages.
    let found = pollis_core::commands::messages::search_messages("general 123".into(), None, Some(group.clone()), None, Some(10), None, &alice.state)
        .await
        .unwrap();
    assert!(found.results.iter().any(|r| r.sender_id == IMPORT_SENDER), "{:?}", found.results.len());

    // Live: a new message counts as new; an edit and a delete reach the row.
    let live = relay.call("/__test/message", json!({ "channel": ids.general, "content": "fresh from discord", "author": ids.member, "live": true }));
    let discord_id = live["message"]["id"].as_str().unwrap().to_string();
    let rows = alice.fetch_channel_messages(&general).await;
    let fresh = rows.iter().find(|m| m["content"] == "fresh from discord").expect("forwarded live");
    let fresh_id = fresh["id"].as_str().unwrap().to_string();
    let unread = alice.invoke_json("get_unread_counts", json!({ "userId": alice.user_id() })).await;
    assert!(unread.as_array().unwrap().iter().any(|c| c["conversation_id"] == general.as_str() && c["count"] == 1), "{unread}");
    relay.call("/__test/edit", json!({ "channel": ids.general, "id": discord_id, "content": "fresh, edited" }));
    let rows = alice.fetch_channel_messages(&general).await;
    let edited = rows.iter().find(|m| m["id"] == fresh_id.as_str()).unwrap();
    assert_eq!(edited["content"], "fresh, edited");
    assert!(edited["edited_at"].is_string());
    relay.call("/__test/delete", json!({ "channel": ids.general, "id": discord_id }));
    let rows = alice.fetch_channel_messages(&general).await;
    let gone = rows.iter().find(|m| m["id"] == fresh_id.as_str()).unwrap();
    assert!(gone["deleted_at"].is_string() && gone["content"].is_null());

    // Finish: forwarding stops, the channels lock, the history stays.
    let done = discord_move::discord_move_finish(&alice.state, group.clone(), true).await.expect("finish");
    assert_eq!(done.state, "finished");
    assert_eq!(done.lock_channels, Some(true));
    let after = relay.call("/__test/message", json!({ "channel": ids.general, "content": "after the move", "live": true }));
    assert_eq!(after["forwarded"], "{\"forwarded\":false}");
    assert!(imported(&alice.fetch_channel_messages(&general).await).len() >= 50);
    let locks = relay.call("/__test/posts", json!({}));
    assert!(locks["locks"].as_array().unwrap().len() == 2, "{locks}");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_existing_group_merges_by_slug_claims_join_and_promote_and_a_removal_rotates_the_key() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("merge-alice@test.local").await;
    let group = alice.create_group("Existing").await;
    let general = alice.general_channel_id(&group).await;
    let news = alice.create_channel(&group, "Announcements").await;
    alice.send_channel_message(&general, "hello before the move").await;

    link(&alice, &relay, &group, &ids).await;
    let preview = discord_move::discord_move_preview(&alice.state, group.clone()).await.unwrap();
    let news_plan = preview.channels.iter().find(|c| c.discord_id == ids.news).unwrap();
    assert_eq!(news_plan.proposed, Proposed::Merge { pollis_channel_id: news.clone() }, "slug match");
    let mapping = vec![
        MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(news.clone()) },
        MappingEntry { discord_id: ids.quiet.clone(), action: MappingAction::Create, pollis_channel_id: None },
    ];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);
    let news_rows = alice.fetch_channel_messages(&news).await;
    assert_eq!(imported(&news_rows).len(), 3);
    let names: Vec<String> = alice.list_group_channels(&group).await.iter().map(|c| c["name"].as_str().unwrap_or("").to_lowercase()).collect();
    assert_eq!(names.iter().filter(|n| *n == "announcements").count(), 1, "merged, not created again: {names:?}");
    assert!(names.iter().any(|n| n == "quiet"), "created: {names:?}");
    capture_posts(&relay);
    let token = invite_token(&alice, &group).await;

    // Bob is not a member. The invite admits only through Connect Discord.
    let mut bob = TestClient::new().await;
    bob.sign_up("merge-bob@test.local").await;
    let preview = pollis_core::commands::groups::preview_group_invite_link(token.clone(), bob.user_id().into(), &bob.state).await.unwrap();
    assert_eq!(preview.discord.as_ref().map(|d| d.group_id.as_str()), Some(group.as_str()));
    assert!(matches!(
        pollis_core::commands::groups::redeem_group_invite_link(token.clone(), bob.user_id().into(), &bob.state).await,
        Err(Error::User(UserError::DiscordProofRequired))
    ));
    // Bob signs in as the server's moderator (Manage Server): he joins, as an admin.
    // Discord's sign-in ends on the relay's page (#2545); Bob's device collects the result.
    let start = discord_claim::discord_claim_begin(&bob.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::Page)
        .await
        .unwrap();
    assert!(start.url.contains("&g="), "the claim names the moving server: {}", start.url);
    assert!(start.url.contains("&ret=page-"), "{}", start.url);
    assert!(discord_claim::discord_claim_pickup(&bob.state, start.nonce.clone()).await.unwrap().is_none(), "not back yet");
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.moderator }));
    assert!(back["location"].is_null(), "no redirect into the app: {back}");
    assert!(!back["page"].as_str().unwrap().contains("attestation"), "the page carries no attestation");
    let claim = discord_claim::discord_claim_pickup(&bob.state, start.nonce.clone())
        .await
        .expect("bob's claim")
        .expect("collected");
    assert!(
        discord_claim::discord_claim_pickup(&bob.state, start.nonce.clone()).await.is_err(),
        "collected once"
    );
    assert!(claim.joined && claim.admin && claim.accepted);
    let roles = alice.group_member_roles(&group).await;
    assert!(roles.iter().any(|(u, r)| u == bob.user_id() && r == "admin"), "{roles:?}");

    // Carol joins the same way as a plain member, and her old messages become hers.
    let mut carol = TestClient::new().await;
    carol.sign_up("merge-carol@test.local").await;
    let start = discord_claim::discord_claim_begin(&carol.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::App)
        .await
        .unwrap();
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.member }));
    let q = query(back["location"].as_str().unwrap());
    let claim = discord_claim::discord_claim_complete(&carol.state, q.get("attestation").cloned(), None).await.unwrap();
    assert!(claim.joined && !claim.admin);
    // Carol reads the history from before she joined: the ingest key reached her.
    let quiet = alice.list_group_channels(&group).await.into_iter().find(|c| c["name"] == "quiet").unwrap()["id"].as_str().unwrap().to_string();
    // A member's device that processes her join re-wraps the ring at the new epoch.
    alice.process_commits_for(&general).await;
    carol.poll().await;
    let carol_news = carol.fetch_channel_messages(&news).await;
    assert_eq!(imported(&carol_news).len(), 3, "a later joiner reads the imported history");

    // Attribution: claims, then an admin's assignment.
    alice.fetch_channel_messages(&general).await;
    let authors_now = authors::imported_authors(&alice.state, group.clone()).await.unwrap();
    let owner_author = authors_now.iter().find(|a| a.external_id == ids.owner).expect("the owner wrote #announcements");
    assert_eq!(owner_author.claimed_by, None);
    match authors::assign_imported_author(&carol.state, group.clone(), "discord".into(), ids.owner.clone(), Some(carol.user_id().into())).await {
        Err(Error::UserDetail(UserError::GroupAdminOnly, _)) => {}
        other => panic!("a member cannot assign: {other:?}"),
    }
    authors::assign_imported_author(&alice.state, group.clone(), "discord".into(), ids.owner.clone(), Some(bob.user_id().into()))
        .await
        .expect("assign");
    alice.fetch_channel_messages(&general).await;
    let authors_now = authors::imported_authors(&alice.state, group.clone()).await.unwrap();
    let owner_author = authors_now.iter().find(|a| a.external_id == ids.owner).unwrap();
    assert_eq!(owner_author.claimed_by.as_deref(), Some(bob.user_id()));
    assert!(owner_author.assigned_by_admin);
    let rows = alice.fetch_channel_messages(&news).await;
    let by_owner = imported(&rows).into_iter().find(|m| m["origin"]["author_id"] == ids.owner.as_str()).unwrap();
    assert_eq!(by_owner["origin"]["claimed_user_id"], bob.user_id());
    assert_eq!(by_owner["origin"]["on_pollis"], true);
    // Carol's device reads the assignment record like any other.
    carol.fetch_channel_messages(&general).await;
    let status = discord_move::discord_move_status(&carol.state, group.clone()).await.expect("any member reads the status");
    assert_eq!(status.people.moved, 1, "{:?}", status.people);

    // A removal rotates the ingest key: what the relay writes next is sealed to the new key,
    // which the removed member never gets; the others read it.
    alice.remove_member(&group, carol.user_id()).await;
    assert_eq!(pollis_core::commands::discord_move::keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(2));
    relay.call("/__test/message", json!({ "channel": ids.quiet, "content": "after carol left", "live": true }));
    let rows = alice.fetch_channel_messages(&quiet).await;
    assert!(rows.iter().any(|m| m["content"] == "after carol left"));
    bob.poll().await;
    let rows = bob.fetch_channel_messages(&quiet).await;
    assert!(rows.iter().any(|m| m["content"] == "after carol left"), "bob reads the rotated key's records");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn undo_removes_every_imported_message_from_every_device_and_frees_the_server() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("undo-alice@test.local").await;
    let group = alice.create_group("Undone").await;
    let general = alice.general_channel_id(&group).await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("undo-bob@test.local").await;
    alice.invite(&group, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.unwrap();
    bob.accept_invite(invite["id"].as_str().unwrap()).await;
    bob.poll().await;
    alice.process_commits_for(&general).await;

    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);
    assert_eq!(imported(&bob.fetch_channel_messages(&general).await).len(), 3);
    match discord_move::discord_move_undo(&bob.state, group.clone()).await {
        Err(Error::UserDetail(UserError::GroupAdminOnly, _)) => {}
        other => panic!("only an admin undoes: {other:?}"),
    }
    let status = discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    assert_eq!(status.state, "none");
    assert!(imported(&alice.fetch_channel_messages(&general).await).is_empty());
    assert!(imported(&bob.fetch_channel_messages(&general).await).is_empty(), "every device follows the reset");
    // The server is free again: the same group can move it again.
    link(&alice, &relay, &group, &ids).await;
}

/// The texts of `conversation`'s pins on `client`'s device.
async fn pinned_texts(client: &TestClient, conversation: &str) -> Vec<String> {
    let pins = pollis_core::commands::pinned_messages::list_pinned_messages(conversation.into(), client.user_id().into(), &client.state)
        .await
        .expect("pins");
    for p in &pins {
        assert_eq!(p.sender_id, IMPORT_SENDER);
        assert_eq!(p.origin.as_ref().map(|o| o.source.as_str()), Some("discord"), "the pin shows its Discord author");
    }
    let mut texts: Vec<String> = pins.into_iter().map(|p| p.content).collect();
    texts.sort();
    texts
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn discord_pins_become_pollis_pins_backfilled_and_live_and_an_unpin_in_pollis_stands() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("pins-alice@test.local").await;
    let group = alice.create_group("Pinned").await;
    let general = alice.general_channel_id(&group).await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("pins-bob@test.local").await;
    alice.invite(&group, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.unwrap();
    bob.accept_invite(invite["id"].as_str().unwrap()).await;
    bob.poll().await;
    alice.process_commits_for(&general).await;

    // Pinned on Discord before the move.
    let pinned = relay.call("/__test/message", json!({ "channel": ids.news, "content": "read the rules", "author": ids.member, "pinned": true }));
    let pinned_id = pinned["message"]["id"].as_str().unwrap().to_string();
    let plain = relay.call("/__test/message", json!({ "channel": ids.news, "content": "just chatting", "author": ids.member }));
    let plain_id = plain["message"]["id"].as_str().unwrap().to_string();
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);

    // A plain member reads the history but is not asked to pin: an admin's device does.
    assert_eq!(imported(&bob.fetch_channel_messages(&general).await).len(), 5);
    assert!(pinned_texts(&bob, &general).await.is_empty());
    assert_eq!(imported(&alice.fetch_channel_messages(&general).await).len(), 5);
    assert_eq!(pinned_texts(&alice, &general).await, vec!["read the rules"]);
    // Every member sees it: the pin is the group's, not the device's.
    assert_eq!(pinned_texts(&bob, &general).await, vec!["read the rules"]);

    // Live: unpinned on Discord, then another message pinned there.
    relay.call("/__test/pin", json!({ "channel": ids.news, "id": pinned_id, "pinned": false }));
    alice.fetch_channel_messages(&general).await;
    assert!(pinned_texts(&alice, &general).await.is_empty());
    relay.call("/__test/pin", json!({ "channel": ids.news, "id": plain_id, "pinned": true }));
    alice.fetch_channel_messages(&general).await;
    assert_eq!(pinned_texts(&bob, &general).await, vec!["just chatting"]);

    // A member unpins it in Pollis: no device pins it again, an admin's included.
    let plain_pollis = imported(&bob.fetch_channel_messages(&general).await)
        .into_iter()
        .find(|m| m["content"] == "just chatting")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    pollis_core::commands::pinned_messages::unpin_message(general.clone(), plain_pollis, bob.user_id().into(), &bob.state)
        .await
        .unwrap();
    alice.fetch_channel_messages(&general).await;
    let alice2 = crate::harness::enroll_second_device(&alice, "pins-alice@test.local").await;
    alice2.fetch_channel_messages(&general).await;
    assert!(pinned_texts(&alice, &general).await.is_empty());

    // Undo takes the imported messages' pins with them.
    relay.call("/__test/pin", json!({ "channel": ids.news, "id": pinned_id, "pinned": true }));
    alice.fetch_channel_messages(&general).await;
    assert_eq!(pinned_texts(&alice, &general).await, vec!["read the rules"]);
    discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    assert!(pinned_texts(&alice, &general).await.is_empty());
}

/// `message`'s pills on `client`'s device: `(emoji, count, imported)`, in order.
async fn pills(client: &TestClient, message: &str) -> Vec<(String, u32, u32)> {
    let mut got = pollis_core::commands::messages::get_reactions_for_messages(vec![message.into()], &client.state)
        .await
        .expect("reactions");
    got.remove(message).unwrap_or_default().into_iter().map(|r| (r.emoji, r.count, r.imported)).collect()
}

/// The Pollis id of the imported message reading `text`, on `client`'s device.
async fn imported_id(client: &TestClient, channel: &str, text: &str) -> String {
    imported(&client.fetch_channel_messages(channel).await)
        .into_iter()
        .find(|m| m["content"] == text)
        .unwrap_or_else(|| panic!("no imported {text:?}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn discord_reactions_come_across_as_counts_merged_with_pollis_reactions_backfilled_and_live() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("rx-alice@test.local").await;
    let group = alice.create_group("Reacted").await;
    let general = alice.general_channel_id(&group).await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("rx-bob@test.local").await;
    alice.invite(&group, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.unwrap();
    bob.accept_invite(invite["id"].as_str().unwrap()).await;
    bob.poll().await;
    alice.process_commits_for(&general).await;

    // Reacted to on Discord before the move: 3 thumbs up, 2 of the server's custom emoji.
    let reacted = relay.call(
        "/__test/message",
        json!({ "channel": ids.news, "content": "react to this", "author": ids.member, "reactions": [
            { "count": 3, "me": false, "emoji": { "id": null, "name": "👍" } },
            { "count": 2, "me": false, "emoji": { "id": "700000000000000001", "name": "elsewhere" } },
        ] }),
    );
    let reacted_id = reacted["message"]["id"].as_str().unwrap().to_string();
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);

    // Every member sees the counts, as counts: nobody on Pollis reacted.
    let target = imported_id(&bob, &general, "react to this").await;
    let want = vec![("👍".to_string(), 3, 3), (":elsewhere:".to_string(), 2, 2)];
    assert_eq!(pills(&bob, &target).await, want);
    imported_id(&alice, &general, "react to this").await;
    assert_eq!(pills(&alice, &target).await, want);

    // A Pollis member reacting with the same emoji adds theirs to the same pill; another emoji is its own.
    pollis_core::commands::messages::add_reaction(target.clone(), bob.user_id().into(), "👍".into(), &bob.state).await.unwrap();
    pollis_core::commands::messages::add_reaction(target.clone(), bob.user_id().into(), "🎉".into(), &bob.state).await.unwrap();
    let mine = pills(&bob, &target).await;
    assert_eq!(mine[0], ("👍".to_string(), 4, 3));
    assert_eq!(mine[2], ("🎉".to_string(), 1, 0));

    // Live: Discord's counts change, and every device follows; the Pollis reaction stays.
    relay.call(
        "/__test/react",
        json!({ "group": group, "channel": ids.news, "id": reacted_id, "reactions": [
            { "count": 5, "me": false, "emoji": { "id": null, "name": "👍" } },
        ] }),
    );
    relay.call("/__test/drain", json!({ "group": group }));
    alice.fetch_channel_messages(&general).await;
    bob.fetch_channel_messages(&general).await;
    assert_eq!(pills(&alice, &target).await, vec![("👍".to_string(), 6, 5), ("🎉".to_string(), 1, 0)]);
    // A second device of a member reads the whole stream from the start. It joins at a newer
    // epoch, so it keeps the snapshot unopened, like its message, until a member's device adds
    // a wrap there; then the next read opens both.
    let alice2 = crate::harness::enroll_second_device(&alice, "rx-alice@test.local").await;
    let _ = alice2.fetch_channel_messages(&general).await;
    let _ = alice.fetch_channel_messages(&general).await;
    alice.process_commits_for(&general).await;
    alice2.fetch_channel_messages(&general).await;
    assert_eq!(pills(&alice2, &target).await, vec![("👍".to_string(), 6, 5), ("🎉".to_string(), 1, 0)]);

    // Every reaction removed on Discord: only the Pollis ones are left.
    relay.call("/__test/react", json!({ "group": group, "channel": ids.news, "id": reacted_id, "reactions": [] }));
    relay.call("/__test/drain", json!({ "group": group }));
    bob.fetch_channel_messages(&general).await;
    assert_eq!(pills(&bob, &target).await, vec![("👍".to_string(), 1, 0), ("🎉".to_string(), 1, 0)]);

    // Undo takes the Discord counts with the messages.
    relay.call(
        "/__test/react",
        json!({ "group": group, "channel": ids.news, "id": reacted_id, "reactions": [{ "count": 2, "me": false, "emoji": { "id": null, "name": "🔥" } }] }),
    );
    relay.call("/__test/drain", json!({ "group": group }));
    alice.fetch_channel_messages(&general).await;
    assert!(pills(&alice, &target).await.iter().any(|p| p.0 == "🔥"));
    discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    assert!(!pills(&alice, &target).await.iter().any(|p| p.0 == "🔥"));
}

async fn group_name(client: &TestClient, group: &str) -> String {
    pollis_core::commands::groups::list_user_groups_with_channels(client.user_id().into(), &client.state)
        .await
        .unwrap()
        .into_iter()
        .find(|g| g.id == group)
        .expect("a member")
        .name
}

/// #2545: New group from Discord takes the server's name when it is linked, even after a
/// cancel (Undo) and a second begin; the move's failure reaches the app with no redirect; and
/// files a move missed are brought in later, as edits that add them.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_new_group_takes_the_servers_name_and_files_it_missed_are_brought_in_later() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("named-alice@test.local").await;
    // A group with the server's name already exists: the new one gains the suffix.
    alice.create_group("Dragon's Den").await;

    let started = discord_move::discord_move_begin_new_group(&alice.state, "New group from Discord".into()).await.expect("begin");
    let group = started.group_id.clone();
    assert_eq!(group_name(&alice, &group).await, "New group from Discord");
    assert!(alice.list_group_channels(&group).await.is_empty(), "the move brings the channels");
    // Cancelled before linking, then begun again as a plain begin: the rename is still owed.
    discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    // The admin is not the server's owner: the failure reaches the app from the status.
    let begin = discord_move::discord_move_begin(&alice.state, group.clone()).await.expect("begin again");
    let back = relay.call("/__test/authorize", json!({ "url": begin.authorize_url, "user": ids.member }));
    assert_eq!(back["status"], 403, "{back}");
    assert!(matches!(
        discord_move::discord_move_complete(&alice.state, group.clone(), HashMap::new()).await,
        Err(Error::User(UserError::DiscordMoveNotAllowed))
    ));
    assert_eq!(group_name(&alice, &group).await, "New group from Discord", "nothing bound, nothing renamed");
    link(&alice, &relay, &group, &ids).await;
    // `<` and `>` are not allowed in a group name; "dragon-s-den" is taken.
    assert_eq!(group_name(&alice, &group).await, "Dragon's Den & 2");

    // The CDN refuses every file (as the relay's own bug made it look): they are named missing.
    relay.call("/__test/cdn_status", json!({ "path": "/attachments/a.png", "status": 404 }));
    let mapping = vec![MappingEntry { discord_id: ids.general.clone(), action: MappingAction::Create, pollis_channel_id: None }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);
    let general = alice.list_group_channels(&group).await.into_iter().find(|c| c["name"] == "general").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let zero = |rows: &[Value]| {
        rows.iter()
            .find(|m| m["sender_id"] == IMPORT_SENDER && m["content"].as_str().is_some_and(|c| c.contains("general 240")))
            .cloned()
            .expect("general 240")
    };
    let before = zero(&alice.fetch_channel_messages(&general).await);
    assert!(before["content"].as_str().unwrap().contains("a.png"), "{before}");
    assert!(!before["content"].as_str().unwrap().contains("\"_att\""), "{before}");

    // The CDN answers again; the admin's device asks for the missing files.
    relay.call("/__test/cdn_status", json!({ "path": "/attachments/a.png", "status": null }));
    assert!(discord_move::discord_move_refetch_files(&alice.state, group.clone()).await.expect("refetch"));
    let drained = relay.call("/__test/drain", json!({ "group": group }));
    let after = zero(&alice.fetch_channel_messages(&general).await);
    let att: Value = serde_json::from_str(after["content"].as_str().unwrap())
        .unwrap_or_else(|_| panic!("now a message with a file: {after} / relay: {drained}"));
    assert_eq!(att["_att"][0]["name"], "a.png");
    assert_eq!(att["_txt"], "general 240", "the words stay; no line names the file as missing now");
    assert_eq!(after["edited_at"], before["edited_at"], "not shown as edited");
    // Nothing more is missing: asking again starts nothing.
    assert!(!discord_move::discord_move_refetch_files(&alice.state, group.clone()).await.unwrap());
}

/// A removal's rotation is owed even by a device that has not read the ring yet: it is kept,
/// done at the next re-wrap, and the relay hears of it from that device.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_rotation_owed_before_the_ring_was_read_is_done_later_and_reaches_the_relay() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("owed-alice@test.local").await;
    let group = alice.create_group("Owed").await;
    let general = alice.general_channel_id(&group).await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("owed-bob@test.local").await;
    alice.invite(&group, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.unwrap();
    bob.accept_invite(invite["id"].as_str().unwrap()).await;
    bob.poll().await;
    alice.process_commits_for(&general).await;
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);

    // Bob is an admin (only admin devices rotate). The epoch moves on (Carol joins); then Bob's
    // device owes a rotation at it, before it ever read the ring.
    alice.set_member_role(&group, bob.user_id(), "admin").await;
    let mut carol = TestClient::new().await;
    let carol_profile = carol.sign_up("owed-carol@test.local").await;
    alice.invite(&group, &carol_profile.username).await;
    let invite = carol.first_pending_invite().await.unwrap();
    carol.accept_invite(invite["id"].as_str().unwrap()).await;
    carol.poll().await;
    alice.process_commits_for(&general).await;
    bob.poll().await;
    bob.process_commits_for(&general).await;
    keys::test_owe_rotation(&bob.state, &group).await.unwrap();
    keys::maybe_rewrap(&bob.state, &group, bob.user_id()).await;
    assert_eq!(keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(2));
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 2, "the relay seals to the rotated key: {state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after the rotation", "live": true }));
    let rows = alice.fetch_channel_messages(&general).await;
    assert!(rows.iter().any(|m| m["content"] == "after the rotation"));
}

/// The relay seals to a key that is not the ring's, registered for the entry on the DS (a member
/// wrote a ring inconsistent with the key it registered): the first record that does not open
/// makes the device rotate again, and the relay takes the rotation. The DS reporting a key that
/// is not the ring's is not enough on its own.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_key_the_ring_does_not_hold_is_repaired_by_a_rotation_the_relay_accepts() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("repair-alice@test.local").await;
    let group = alice.create_group("Repaired").await;
    let general = alice.general_channel_id(&group).await;
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);
    assert_eq!(imported(&alice.fetch_channel_messages(&general).await).len(), 3);

    relay.call("/__test/pin_key", json!({ "group": group }));
    let wrong = relay.call("/__test/state", json!({ "group": group }))["key"]["public_key"].as_str().unwrap().to_string();
    let wrong = base64::engine::general_purpose::STANDARD.decode(wrong).unwrap();
    let conn = writable_remote().await.conn().await.unwrap();
    conn.execute(
        "UPDATE ingest_keystate SET public_key = ?2 WHERE group_id = ?1",
        libsql::params![group.clone(), wrong],
    )
    .await
    .unwrap();
    // The DS's word alone: no rotation.
    keys::maybe_rewrap(&alice.state, &group, alice.user_id()).await;
    let _ = alice.fetch_channel_messages(&general).await;
    assert_eq!(keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(1), "no repair without a record");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "sealed to the wrong key", "live": true }));
    let rows = alice.fetch_channel_messages(&general).await;
    assert!(!rows.iter().any(|m| m["content"] == "sealed to the wrong key"));
    assert_eq!(keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(2), "the device rotated");
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 2, "the relay took the rotation: {state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after the repair", "live": true }));
    let rows = alice.fetch_channel_messages(&general).await;
    assert!(rows.iter().any(|m| m["content"] == "after the repair"));
}

/// The relay's undo is asked again when it fails; when it never answers, the DS undo still
/// revokes its writer and the relay stops at its next write.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn undo_retries_the_relay_and_when_it_never_answers_the_revoked_writer_stops_it() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("retry-alice@test.local").await;
    let group = alice.create_group("Retried").await;
    let general = alice.general_channel_id(&group).await;
    let mapping = || vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];

    // Two failures, then the third try lands: the relay forgets the move at once.
    link(&alice, &relay, &group, &ids).await;
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping()).await.unwrap();
    drain(&relay, &group);
    relay.call("/__test/fail_undo", json!({ "count": 2 }));
    let status = discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    assert_eq!(status.state, "none");
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert!(state["meta"].is_null(), "the retried undo reached the relay: {state}");
    assert_eq!(state["left"].as_array().unwrap().len(), 1);

    // Every try fails: the DS undo still runs, and the relay stops at its next write.
    link(&alice, &relay, &group, &ids).await;
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping()).await.unwrap();
    drain(&relay, &group);
    relay.call("/__test/fail_undo", json!({ "count": 3 }));
    let status = discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    assert_eq!(status.state, "none", "the DS undo ran");
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert!(!state["meta"].is_null(), "the relay never heard the undo");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after undo", "live": true }));
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert!(state["meta"].is_null(), "the revoked writer stopped the relay: {state}");
    assert_eq!(state["left"].as_array().unwrap().len(), 2, "the bot left again");
    assert!(imported(&alice.fetch_channel_messages(&general).await).is_empty());
}

/// Two rotations the relay did not hear of: the device reports the newest, signed by every older
/// entry, and the relay moves straight to it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn rotations_the_relay_missed_are_reported_in_order() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let mut alice = TestClient::new().await;
    alice.sign_up("missed-alice@test.local").await;
    let group = alice.create_group("Missed").await;
    let general = alice.general_channel_id(&group).await;
    let mut members = Vec::new();
    for name in ["missed-bob", "missed-carol"] {
        let mut m = TestClient::new().await;
        let profile = m.sign_up(&format!("{name}@test.local")).await;
        alice.invite(&group, &profile.username).await;
        let invite = m.first_pending_invite().await.unwrap();
        m.accept_invite(invite["id"].as_str().unwrap()).await;
        m.poll().await;
        alice.process_commits_for(&general).await;
        members.push(m);
    }
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);

    // Two removals while the relay cannot be told: the ring is at 3, the relay still at 1.
    relay.call("/__test/fail_key", json!({ "count": 100 }));
    for m in &members {
        alice.remove_member(&group, m.user_id()).await;
    }
    assert_eq!(keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(3));
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 1, "{state}");
    // Reachable again: the next re-wrap reports 3, and the relay skips 2.
    relay.call("/__test/fail_key", json!({ "count": 0 }));
    keys::maybe_rewrap(&alice.state, &group, alice.user_id()).await;
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 3, "{state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "sealed to the third key", "live": true }));
    let rows = alice.fetch_channel_messages(&general).await;
    assert!(rows.iter().any(|m| m["content"] == "sealed to the third key"));
}

/// Members of a moved group, joined before the move: Alice (admin) and the others.
async fn moved_group(relay: &Relay, ids: &Ids, tag: &str, others: &[&str]) -> (TestClient, String, String, Vec<TestClient>) {
    let mut alice = TestClient::new().await;
    alice.sign_up(&format!("{tag}-alice@test.local")).await;
    let group = alice.create_group(tag).await;
    let general = alice.general_channel_id(&group).await;
    let mut members = Vec::new();
    for name in others {
        let mut m = TestClient::new().await;
        let profile = m.sign_up(&format!("{tag}-{name}@test.local")).await;
        alice.invite(&group, &profile.username).await;
        let invite = m.first_pending_invite().await.unwrap();
        m.accept_invite(invite["id"].as_str().unwrap()).await;
        m.poll().await;
        alice.process_commits_for(&general).await;
        members.push(m);
    }
    link(&alice, relay, &group, ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(relay, &group);
    (alice, group, general, members)
}

/// An admin writes an entry claiming a far-future epoch, to escape the rotation its removal
/// owes: the DS's head at registration bounds it, and the removal still rotates.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_forged_entry_epoch_does_not_suppress_the_rotation_a_removal_owes() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, members) = moved_group(&relay, &ids, "forged", &["bob"]).await;
    let bob = &members[0];
    alice.set_member_role(&group, bob.user_id(), "admin").await;
    let _ = bob.fetch_channel_messages(&general).await;
    keys::test_rotate_misbehaving(&bob.state, &group, bob.user_id(), Some((i64::MAX, i64::MAX)), false, false).await.unwrap();
    alice.remove_member(&group, bob.user_id()).await;
    let after = keys::test_ingest_key_version(&alice.state, &group).await.unwrap().unwrap();
    assert!(after >= 3, "the removal rotated past bob's entry: {after}");
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], after, "and the relay seals to it: {state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after bob left", "live": true }));
    let rows = alice.fetch_channel_messages(&general).await;
    assert!(rows.iter().any(|m| m["content"] == "after bob left"));
}

/// An admin registers halves that are not its entry's, which would stall the move (the DS takes
/// records only for the registered key, which nobody can open): the next admin device that
/// reads the ring rotates past it, and the relay moves to the new key.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_registration_that_is_not_the_rings_is_rotated_past() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, members) = moved_group(&relay, &ids, "stalled", &["carol"]).await;
    let carol = &members[0];
    alice.set_member_role(&group, carol.user_id(), "admin").await;
    let _ = carol.fetch_channel_messages(&general).await;
    keys::test_rotate_misbehaving(&carol.state, &group, carol.user_id(), None, true, false).await.unwrap();
    // Alice reads the ring, sees the registration is not entry 2, and rotates to 3.
    let _ = alice.fetch_channel_messages(&general).await;
    assert_eq!(keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(3));
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 3, "the relay skipped the unusable entry: {state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "not stalled", "live": true }));
    let rows = alice.fetch_channel_messages(&general).await;
    assert!(rows.iter().any(|m| m["content"] == "not stalled"));
}

/// An admin posts an entry nobody can open, registers halves only it holds, and gets the relay
/// to pin them. The others still adopt every other entry, rotate past the bad one (above the
/// DS's newest), the relay jumps to it, and the history stays readable. Once that admin is
/// removed, the next rotation leaves it reading nothing new.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_entry_nobody_can_open_spoils_only_itself_and_is_rotated_past() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, members) = moved_group(&relay, &ids, "poisoned", &["bob"]).await;
    let bob = &members[0];
    alice.set_member_role(&group, bob.user_id(), "admin").await;
    let _ = bob.fetch_channel_messages(&general).await;
    keys::test_rotate_misbehaving(&bob.state, &group, bob.user_id(), None, false, true).await.unwrap();
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 2, "the relay pinned the entry only bob can open: {state}");
    // Alice adopts what she can, sees entry 2 is unusable, and rotates to 3.
    let _ = alice.fetch_channel_messages(&general).await;
    assert_eq!(keys::test_ingest_key_version(&alice.state, &group).await.unwrap(), Some(3));
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 3, "the relay jumped past it: {state}");
    assert_eq!(imported(&alice.fetch_channel_messages(&general).await).len(), 3, "history stays readable");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after the bad entry", "live": true }));
    assert!(alice.fetch_channel_messages(&general).await.iter().any(|m| m["content"] == "after the bad entry"));
    alice.remove_member(&group, bob.user_id()).await;
    let after = keys::test_ingest_key_version(&alice.state, &group).await.unwrap().unwrap();
    assert!(after >= 4, "bob's removal rotated: {after}");
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], after);
}

/// A member leaving on their own: the removal is committed by whichever device, and the admin
/// device that processes it owes and does the rotation. A non-admin device never rotates.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_member_leaving_is_rotated_past_by_an_admin_device_only() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, mut members) = moved_group(&relay, &ids, "leaving", &["bob", "carol"]).await;
    let _ = members[0].fetch_channel_messages(&general).await;
    let carol = members.pop().unwrap();
    let bob = members.pop().unwrap();
    carol.leave_group(&group).await;
    // Bob (a member) handles the departure and commits the removal: his device does not rotate.
    pollis_core::commands::mls::apply_membership_wake(&bob.state, &group, bob.user_id(), true).await;
    keys::maybe_rewrap(&bob.state, &group, bob.user_id()).await;
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 1, "a member's device never rotates: {state}");
    // Alice's admin device processes bob's commit and rotates.
    alice.poll().await;
    alice.process_commits_for(&general).await;
    let v = keys::test_ingest_key_version(&alice.state, &group).await.unwrap().unwrap();
    assert_eq!(v, 2, "exactly one rotation, the admin's");
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], 2, "{state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after carol left", "live": true }));
    assert!(alice.fetch_channel_messages(&general).await.iter().any(|m| m["content"] == "after carol left"));
    bob.poll().await;
    assert!(bob.fetch_channel_messages(&general).await.iter().any(|m| m["content"] == "after carol left"));
}

/// A member joins through a Discord claim while no admin is online: another member's device adds
/// wraps at the new epoch, and the joiner reads the history. A member who first adds wraps
/// nobody can open spoils nothing, and nobody rotates for it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_later_joiner_reads_history_with_no_admin_online_despite_a_garbage_wrap() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, members) = moved_group(&relay, &ids, "offline", &["bob", "mallory"]).await;
    capture_posts(&relay);
    let token = invite_token(&alice, &group).await;
    let (bob, mallory) = (&members[0], &members[1]);
    let _ = bob.fetch_channel_messages(&general).await;
    let _ = mallory.fetch_channel_messages(&general).await;
    // From here on Alice, the only admin, is offline.

    let mut dave = TestClient::new().await;
    dave.sign_up("offline-dave@test.local").await;
    let start = discord_claim::discord_claim_begin(&dave.state, group.clone(), None, Some(token), DiscordClaimReturn::App)
        .await
        .unwrap();
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.member }));
    let q = query(back["location"].as_str().unwrap());
    let claim = discord_claim::discord_claim_complete(&dave.state, q.get("attestation").cloned(), None).await.unwrap();
    assert!(claim.joined && !claim.admin);
    dave.poll().await;
    let at = keys::test_position(&dave.state, &group).await.unwrap().expect("dave is in the group");
    // Mallory adds wraps nobody can open at dave's epoch, before anyone else.
    keys::test_post_garbage_wraps(&mallory.state, &group, mallory.user_id(), at).await.unwrap();
    // Bob, a member, processes dave's join and adds good wraps beside them.
    bob.poll().await;
    bob.process_commits_for(&general).await;
    let rows = dave.fetch_channel_messages(&general).await;
    assert_eq!(imported(&rows).len(), 3, "the joiner reads the history with no admin online");
    assert_eq!(keys::test_ingest_key_version(&dave.state, &group).await.unwrap(), Some(1), "nobody rotated for the garbage");
}

/// A ring past 300 entries (a large server's long move): a later joiner reads the history with
/// no admin online, a member's re-wrap goes through in requests of 64, and a rotation lands
/// and reaches the relay.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_ring_of_over_300_entries_still_reads_rewraps_and_rotates() {
    use pollis_core::commands::discord_move::keys;
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, members) = moved_group(&relay, &ids, "large", &["bob"]).await;
    capture_posts(&relay);
    let token = invite_token(&alice, &group).await;
    let bob = &members[0];
    let _ = bob.fetch_channel_messages(&general).await;

    // 320 rotations' worth of entries, stored as the DS stores them (seeded, for speed).
    let seeded = keys::test_seed_entries(&alice.state, &group, 320).await.unwrap();
    let newest = seeded.last().unwrap().key_id;
    assert!(newest > 300);
    let conn = writable_remote().await.conn().await.unwrap();
    for e in &seeded {
        conn.execute(
            "INSERT INTO ingest_entry (group_id, key_id, public_key, signing_public, head_generation, head_epoch, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            libsql::params![group.clone(), e.key_id, e.public_key.clone(), e.signing_public.clone(), e.at.0, e.at.1],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO ingest_wrap (group_id, key_id, generation, epoch, wrap_sha256, wrapped, nonce, posted_by, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0)",
            libsql::params![group.clone(), e.key_id, e.at.0, e.at.1, format!("{:064}", e.key_id), e.wrapped.clone(), e.nonce.clone(), alice.user_id()],
        )
        .await
        .unwrap();
    }
    let last = seeded.last().unwrap();
    conn.execute(
        "UPDATE ingest_keystate SET key_version = ?2, public_key = ?3 WHERE group_id = ?1",
        libsql::params![group.clone(), newest, last.public_key.clone()],
    )
    .await
    .unwrap();
    // Bob reads the whole ring, a page at a time.
    assert_eq!(keys::test_ingest_key_version(&bob.state, &group).await.unwrap(), Some(newest));

    // Dave joins through a claim while Alice is offline; Bob's device adds wraps for all the
    // entries at the new epoch, in requests of 64, within a member's hourly budget.
    let mut dave = TestClient::new().await;
    dave.sign_up("large-dave@test.local").await;
    let start = discord_claim::discord_claim_begin(&dave.state, group.clone(), None, Some(token), DiscordClaimReturn::App)
        .await
        .unwrap();
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.member }));
    let q = query(back["location"].as_str().unwrap());
    let claim = discord_claim::discord_claim_complete(&dave.state, q.get("attestation").cloned(), None).await.unwrap();
    assert!(claim.joined);
    dave.poll().await;
    bob.poll().await;
    bob.process_commits_for(&general).await;
    assert_eq!(imported(&dave.fetch_channel_messages(&general).await).len(), 3, "the joiner reads the history");
    assert_eq!(keys::test_ingest_key_version(&dave.state, &group).await.unwrap(), Some(newest), "and holds the whole ring");

    // A rotation past the seeded entries lands, and the relay jumps to it from entry 1.
    alice.remove_member(&group, bob.user_id()).await;
    let rotated = keys::test_ingest_key_version(&alice.state, &group).await.unwrap().unwrap();
    assert_eq!(rotated, newest + 1);
    let state = relay.call("/__test/state", json!({ "group": group }));
    assert_eq!(state["key"]["key_id"], rotated, "{state}");
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "after the large ring", "live": true }));
    assert!(alice.fetch_channel_messages(&general).await.iter().any(|m| m["content"] == "after the large ring"));
    dave.poll().await;
    assert!(dave.fetch_channel_messages(&general).await.iter().any(|m| m["content"] == "after the large ring"));
}

/// A member invited after the move reads the imported history, whether the invite lands as a
/// Welcome or (its Welcome lost) the member comes in by external join. Only the admin's device
/// is around to add wraps at the joiner's epoch.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_member_invited_after_the_move_reads_the_history_by_welcome_or_external_join() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let (alice, group, general, _members) = moved_group(&relay, &ids, "after", &[]).await;
    for (name, external) in [("welcomed", false), ("external", true)] {
        let mut joiner = TestClient::new().await;
        let profile = joiner.sign_up(&format!("after-{name}@test.local")).await;
        if external {
            arm_ds_fault(DsFault::DropWelcome);
        }
        alice.invite(&group, &profile.username).await;
        clear_ds_fault();
        let invite = joiner.first_pending_invite().await.unwrap();
        joiner.accept_invite(invite["id"].as_str().unwrap()).await;
        joiner.poll().await;
        // The joiner's first read: by external join, it joins here, and reads the records before
        // any member's device has added a wrap at its new epoch, so it keeps them unopened.
        let _ = joiner.fetch_channel_messages(&general).await;
        // The admin's device, as the peer does, keeps reading the group: it processes the join
        // and adds a wrap at the joiner's epoch.
        let _ = alice.fetch_channel_messages(&general).await;
        alice.process_commits_for(&general).await;
        // The joiner's next read opens what it kept, with nothing new to fetch.
        let rows = joiner.fetch_channel_messages(&general).await;
        assert_eq!(imported(&rows).len(), 3, "{name}: the joiner reads the imported history: {rows:#?}");
    }
}

/// The device test peer's seam (`discord_move_peer`): a moved group seeded without the relay,
/// joined through its Discord invite with a claim for the seeded test server.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_test_peers_move_from_a_test_server_is_joined_and_read_like_a_real_one() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    relay.call("/__test/auto", json!({}));
    let mut alice = TestClient::new().await;
    alice.sign_up("seed-alice@test.local").await;
    let group = alice.create_group("Seeded").await;
    let general = alice.general_channel_id(&group).await;
    let (server, token) = discord_move::dev_seed::seed_test_move(&alice.state, &group, &general).await.expect("seed");
    assert_eq!(server, "Test Server");
    let status = discord_move::discord_move_status(&alice.state, group.clone()).await.unwrap();
    assert_eq!(status.state, "live");

    let mut bob = TestClient::new().await;
    bob.sign_up("seed-bob@test.local").await;
    let start = discord_claim::discord_claim_begin(&bob.state, group.clone(), None, Some(token), DiscordClaimReturn::App)
        .await
        .unwrap();
    let q = query(&start.url);
    let (n, guild) = (q.get("n").cloned().unwrap(), q.get("g").cloned().unwrap());
    let att = discord_claim::test_key::attest_with("10000000000000202", &n, chrono::Utc::now().timestamp_millis(), Some((&guild, true)));
    let claim = discord_claim::discord_claim_complete(&bob.state, Some(att), None).await.expect("bob joins");
    assert!(claim.joined && claim.admin);
    bob.poll().await;
    alice.process_commits_for(&general).await;
    let rows = bob.fetch_channel_messages(&general).await;
    let texts: Vec<&str> = imported(&rows).iter().filter_map(|m| m["content"].as_str()).collect();
    // The first carries the test file.
    assert!(
        texts.iter().any(|t| t.contains("Alice in #general, message 1") && t.contains("hello.txt")) && texts.contains(&"Bob in #general, message 2"),
        "{texts:?}"
    );
}

/// #2555: a channel private on Discord comes across as a secret channel. The people who could
/// view it on Discord join it as each claims their account, and read its history; the others
/// never see it, nor its imported records.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_private_discord_channel_moves_as_a_secret_channel_its_viewers_join_by_claiming() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    relay.call("/__test/private", json!({ "channel": ids.quiet }));
    let mut alice = TestClient::new().await;
    alice.sign_up("secret-alice@test.local").await;
    let group = alice.create_group("Secrets").await;
    let general = alice.general_channel_id(&group).await;

    link(&alice, &relay, &group, &ids).await;
    let preview = discord_move::discord_move_preview(&alice.state, group.clone()).await.unwrap();
    let quiet_plan = preview.channels.iter().find(|c| c.discord_id == ids.quiet).unwrap();
    assert!(quiet_plan.private);
    assert_eq!(quiet_plan.proposed, Proposed::Create, "a private channel is proposed as a new secret channel");
    // A private channel never merges into one the whole group reads.
    let refused = discord_move::discord_move_configure(
        &alice.state,
        group.clone(),
        vec![MappingEntry { discord_id: ids.quiet.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }],
    )
    .await;
    assert!(matches!(refused, Err(Error::User(UserError::DiscordMoveFailed))), "{refused:?}");

    let mapping = vec![
        MappingEntry { discord_id: ids.general.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) },
        MappingEntry { discord_id: ids.quiet.clone(), action: MappingAction::Create, pollis_channel_id: None },
    ];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.expect("configure");
    drain(&relay, &group);
    let quiet = alice.list_group_channels(&group).await.into_iter().find(|c| c["name"] == "quiet").expect("created");
    assert_eq!(quiet["visibility"], "secret");
    let quiet = quiet["id"].as_str().unwrap().to_string();
    assert!(
        imported(&alice.fetch_channel_messages(&quiet).await).iter().any(|m| m["content"].as_str().is_some_and(|c| c.contains("quiet 0"))),
        "the admin who moved it reads it"
    );
    capture_posts(&relay);
    let token = invite_token(&alice, &group).await;

    // Bob could view #quiet on Discord (the Mods role): his claim puts him in it.
    let mut bob = TestClient::new().await;
    bob.sign_up("secret-bob@test.local").await;
    let start = discord_claim::discord_claim_begin(&bob.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::App)
        .await
        .unwrap();
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.moderator }));
    let q = query(back["location"].as_str().unwrap());
    let claim = discord_claim::discord_claim_complete(&bob.state, q.get("attestation").cloned(), None).await.unwrap();
    assert!(claim.joined);
    assert!(
        bob.list_group_channels(&group).await.iter().any(|c| c["id"] == quiet.as_str()),
        "a viewer on Discord is in the secret channel"
    );
    alice.process_commits_for(&quiet).await;
    alice.process_commits_for(&general).await;
    bob.poll().await;
    assert!(
        imported(&bob.fetch_channel_messages(&quiet).await).iter().any(|m| m["content"].as_str().is_some_and(|c| c.contains("quiet 0"))),
        "and reads its imported history"
    );
    alice.send_channel_message(&quiet, "welcome bob").await;
    assert!(bob.fetch_channel_messages(&quiet).await.iter().any(|m| m["content"] == "welcome bob"));

    // Carol could not view it on Discord: she joins the group, never the channel.
    let mut carol = TestClient::new().await;
    carol.sign_up("secret-carol@test.local").await;
    let start = discord_claim::discord_claim_begin(&carol.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::App)
        .await
        .unwrap();
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.member }));
    let q = query(back["location"].as_str().unwrap());
    let claim = discord_claim::discord_claim_complete(&carol.state, q.get("attestation").cloned(), None).await.unwrap();
    assert!(claim.joined && !claim.admin);
    carol.poll().await;
    assert!(!carol.list_group_channels(&group).await.iter().any(|c| c["id"] == quiet.as_str()));
    carol.fetch_channel_messages(&general).await;
    assert!(
        !imported(&carol.fetch_channel_messages(&quiet).await).iter().any(|m| m["content"].as_str().is_some_and(|c| c.contains("quiet 0"))),
        "a non-member is served none of its imported records"
    );
    let found = pollis_core::commands::messages::search_messages("quiet".into(), None, Some(group.clone()), None, Some(10), None, &carol.state)
        .await
        .unwrap();
    assert!(found.results.iter().all(|r| r.conversation_id != quiet), "nor finds them");

    // Even served past the DS's filter, the channel's records are sealed to the secret channel's
    // own key: the group's ingest ring, which every member holds, opens none of them.
    let rows = {
        let c = crate::harness::writable_remote().await.conn().await.unwrap();
        let mut rows = c
            .query(
                "SELECT id, conversation_id, seq, kind, target_id, key_id, ciphertext, quiet, sent_at_ms, sig, sig_kid, channel_key \
                 FROM ingest_record WHERE conversation_id = ?1",
                libsql::params![quiet.clone()],
            )
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            let kind: String = r.get(3).unwrap();
            out.push(pollis_api::ingest::IngestRecordWire {
                id: r.get(0).unwrap(),
                conversation_id: r.get(1).unwrap(),
                seq: r.get(2).unwrap(),
                kind: pollis_api::ingest::IngestKind::parse(&kind).unwrap(),
                target_id: r.get(4).unwrap(),
                key_id: r.get(5).unwrap(),
                ciphertext: base64::engine::general_purpose::STANDARD.encode(r.get::<Vec<u8>>(6).unwrap()),
                quiet: r.get::<i64>(7).unwrap() != 0,
                sent_at_ms: r.get(8).unwrap(),
                sig: r.get(9).unwrap(),
                sig_kid: r.get(10).unwrap(),
                channel_key: r.get::<i64>(11).unwrap() != 0,
            });
        }
        out
    };
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r.channel_key), "every record of the channel is sealed to its own key");
    for rec in &rows {
        assert!(
            !pollis_core::commands::discord_move::ingest::test_opens_with_group_ring(&carol.state, &group, carol.user_id(), rec).await,
            "the group's ring must not open a secret channel's record"
        );
    }
}

/// A flat picture of `rgb`, `frames` frames long (a GIF when more than one).
fn emoji_picture(rgb: [u8; 3], frames: usize) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut out = Vec::new();
    if frames == 1 {
        let img = image::RgbaImage::from_pixel(40, 40, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
        image::codecs::png::PngEncoder::new(&mut out).write_image(img.as_raw(), 40, 40, image::ExtendedColorType::Rgba8).unwrap();
        return out;
    }
    {
        let mut gif = image::codecs::gif::GifEncoder::new(&mut out);
        gif.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
        for i in 0..frames {
            let shade = (i * 60) as u8;
            let img = image::RgbaImage::from_pixel(40, 40, image::Rgba([rgb[0], shade, rgb[2], 255]));
            gif.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(80, 1))).unwrap();
        }
    }
    out
}

/// The server's custom emoji become the group's: a name the group has (another picture) is
/// suffixed, a picture the group holds keeps its shortcode and is not stored again, an animated
/// one stays animated, and one Discord will not serve is left out. The moved text draws each as
/// the group's token, and any other custom emoji as its plain shortcode.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_servers_custom_emoji_become_the_groups_and_the_moved_text_draws_them() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    std::env::set_var(discord_move::emoji::CDN_URL_ENV, format!("http://127.0.0.1:{}/__cdn", relay.port));
    let mut alice = TestClient::new().await;
    alice.sign_up("emoji-alice@test.local").await;
    let group = alice.create_group("Dragons").await;
    let general = alice.general_channel_id(&group).await;

    // The group already has a :dragon: (another picture) and :wave: (the server's :hello:).
    let dir = tempfile::tempdir().unwrap();
    let held = |name: &str, bytes: Vec<u8>| {
        let path = dir.path().join(format!("{name}.png"));
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    };
    let dragon_path = held("dragon", emoji_picture([0, 160, 0], 1));
    let wave_path = held("wave", emoji_picture([0, 0, 200], 1));
    pollis_core::commands::emoji::upload_group_emoji(group.clone(), "dragon".into(), dragon_path, &alice.state).await.expect("dragon");
    pollis_core::commands::emoji::upload_group_emoji(group.clone(), "wave".into(), wave_path, &alice.state).await.expect("wave");
    let before: Vec<String> = crate::fake_r2::keys().into_iter().filter(|k| k.starts_with("emoji/")).collect();

    relay.call(
        "/__test/emojis",
        json!({ "emojis": [
            { "id": "501", "name": "Dragon", "animated": false },
            { "id": "502", "name": "hello", "animated": false },
            { "id": "503", "name": "party", "animated": true },
            { "id": "504", "name": "broken", "animated": false },
        ] }),
    );
    let b64 = |b: Vec<u8>| base64::engine::general_purpose::STANDARD.encode(b);
    relay.call("/__test/cdn", json!({ "path": "/emojis/501.png", "bytes_b64": b64(emoji_picture([200, 0, 0], 1)) }));
    relay.call("/__test/cdn", json!({ "path": "/emojis/502.png", "bytes_b64": b64(emoji_picture([0, 0, 200], 1)) }));
    relay.call("/__test/cdn", json!({ "path": "/emojis/503.gif", "bytes_b64": b64(emoji_picture([250, 0, 120], 4)) }));
    relay.call(
        "/__test/message",
        json!({ "channel": ids.general, "content": "hi <:Dragon:501> <:hello:502> <a:party:503> <:broken:504> <:nitro:999>" }),
    );

    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.general.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.expect("configure");
    drain(&relay, &group);
    std::env::remove_var(discord_move::emoji::CDN_URL_ENV);

    let emoji = pollis_core::commands::emoji::list_group_emoji(group.clone(), alice.user_id().into(), &alice.state).await.unwrap();
    let by_code: HashMap<&str, &pollis_core::commands::emoji::CustomEmoji> = emoji.iter().map(|e| (e.shortcode.as_str(), e)).collect();
    let mut codes: Vec<&str> = by_code.keys().copied().collect();
    codes.sort();
    assert_eq!(codes, vec!["dragon", "dragon_2", "party", "wave"], "a clash is suffixed, a held picture is not added again");
    assert!(by_code["party"].animated && by_code["party"].content_type == "image/gif");
    assert!(!by_code["dragon_2"].animated);
    let after: Vec<String> = crate::fake_r2::keys().into_iter().filter(|k| k.starts_with("emoji/")).collect();
    assert_eq!(after.len(), before.len() + 2, "only the two new pictures are stored: {after:?}");

    let rows = alice.fetch_channel_messages(&general).await;
    let moved = imported(&rows).into_iter().find(|m| m["content"].as_str().is_some_and(|c| c.starts_with("hi "))).expect("moved");
    assert_eq!(
        moved["content"],
        format!(
            "hi <:dragon_2:{}> <:wave:{}> <:party:{}> :broken: :nitro:",
            by_code["dragon_2"].content_hash, by_code["wave"].content_hash, by_code["party"].content_hash
        )
    );
    // Stored as an upload stores it: the re-encoded picture under its hash, as every member fetches it.
    let (_, content_type) =
        pollis_core::commands::emoji::download_verified_emoji(&by_code["party"].content_hash, &alice.state).await.expect("stored");
    assert_eq!(content_type, "image/gif");
}

/// `user`'s alias in `group`, as every member reads it: `(name, avatar key)`.
async fn alias_of(reader: &TestClient, group: &str, user: &str) -> (Option<String>, Option<String>) {
    let aliases = pollis_core::commands::groups::list_group_aliases(group.into(), reader.user_id().into(), &reader.state)
        .await
        .expect("aliases");
    aliases.into_iter().find(|a| a.user_id == user).map(|a| (a.display_name, a.avatar_url)).unwrap_or((None, None))
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn imported_authors_show_their_server_name_and_picture_and_claims_and_assignments_set_the_alias_once() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    // On Discord: the owner has a server nickname and picture; the member a nickname and their
    // own picture.
    relay.call("/__test/profile", json!({ "user": ids.owner, "nick": "The Owner", "avatar": "ownerpic" }));
    relay.call("/__test/profile", json!({ "user": ids.member, "nick": "Plain in the Den" }));
    relay.call("/__test/message", json!({ "channel": ids.quiet, "content": "from the member", "author": ids.member }));
    let mut alice = TestClient::new().await;
    alice.sign_up("profiles-alice@test.local").await;
    let group = alice.create_group("Profiles").await;
    let general = alice.general_channel_id(&group).await;
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![
        MappingEntry { discord_id: ids.news.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) },
        MappingEntry { discord_id: ids.quiet.clone(), action: MappingAction::Create, pollis_channel_id: None },
    ];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);

    // Every message shows the server's name and picture, the picture stored in Pollis.
    let rows = alice.fetch_channel_messages(&general).await;
    let owner_rows = imported(&rows);
    assert_eq!(owner_rows.len(), 3);
    for m in &owner_rows {
        assert_eq!(m["origin"]["author_name"], "The Owner");
        assert!(m["origin"]["author_avatar"]["content_hash"].as_str().unwrap().starts_with("v2-"), "{m}");
    }
    let avatar = &owner_rows[0]["origin"]["author_avatar"];
    let picture = pollis_core::commands::r2::download_media(
        avatar["object_key"].as_str().unwrap().into(),
        avatar["content_hash"].as_str().unwrap().into(),
        avatar["sha256"].as_str().unwrap().into(),
        pollis_core::commands::r2::AttachmentKeyScope::Content,
        &alice.state,
    )
    .await
    .expect("the picture opens like a shared file");
    assert!(picture.starts_with(b"\x89PNG"), "the picture from Discord's CDN");

    // Renamed on Discord while live: the new name reaches the older messages too.
    relay.call(
        "/__test/message",
        json!({ "channel": ids.news, "content": "renamed now", "author": ids.owner, "live": true, "member": { "nick": "Owner, renamed" } }),
    );
    let rows = alice.fetch_channel_messages(&general).await;
    let owner_rows = imported(&rows);
    assert_eq!(owner_rows.len(), 4);
    assert!(owner_rows.iter().all(|m| m["origin"]["author_name"] == "Owner, renamed"), "{owner_rows:?}");
    assert!(owner_rows.iter().all(|m| m["origin"]["author_avatar"].is_object()), "their own picture now");
    let authors_now = authors::imported_authors(&alice.state, group.clone()).await.unwrap();
    let owner = authors_now.iter().find(|a| a.external_id == ids.owner).unwrap();
    assert_eq!(owner.display_name, "Owner, renamed");
    assert!(owner.avatar.is_some());

    // Bob joins by claiming the member's identity: his alias becomes their name there, once
    // his device holds the history.
    capture_posts(&relay);
    let token = invite_token(&alice, &group).await;
    let mut bob = TestClient::new().await;
    bob.sign_up("profiles-bob@test.local").await;
    let start = discord_claim::discord_claim_begin(&bob.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::App)
        .await
        .unwrap();
    let back = relay.call("/__test/claim", json!({ "url": start.url, "user": ids.member }));
    let q = query(back["location"].as_str().unwrap());
    let claim = discord_claim::discord_claim_complete(&bob.state, q.get("attestation").cloned(), None).await.unwrap();
    assert!(claim.joined);
    alice.process_commits_for(&general).await;
    bob.poll().await;
    bob.fetch_channel_messages(&general).await;
    let (name, avatar) = alias_of(&alice, &group, bob.user_id()).await;
    assert_eq!(name.as_deref(), Some("Plain in the Den"));
    let key = avatar.expect("their own Discord picture (no server one), as Bob's own avatar object");
    assert!(key.starts_with(&format!("avatars/{}/", bob.user_id())), "{key}");

    // Bob picks another alias: later catch-ups never set it back.
    pollis_core::commands::groups::set_group_alias(bob.user_id().into(), Some(group.clone()), Some("Bobby".into()), None, &bob.state)
        .await
        .unwrap();
    relay.call("/__test/message", json!({ "channel": ids.news, "content": "later", "author": ids.member, "live": true }));
    bob.fetch_channel_messages(&general).await;
    assert_eq!(alias_of(&alice, &group, bob.user_id()).await.0.as_deref(), Some("Bobby"));

    // An admin assigns the owner's messages to Bob: his own device sets the alias, picture too.
    authors::assign_imported_author(&alice.state, group.clone(), "discord".into(), ids.owner.clone(), Some(bob.user_id().into()))
        .await
        .expect("assign");
    assert_eq!(alias_of(&alice, &group, bob.user_id()).await.0.as_deref(), Some("Bobby"), "only Bob sets Bob's alias");
    bob.fetch_channel_messages(&general).await;
    let (name, avatar) = alias_of(&alice, &group, bob.user_id()).await;
    assert_eq!(name.as_deref(), Some("Owner, renamed"));
    let key = avatar.expect("the Discord picture, as Bob's own avatar object");
    assert!(key.starts_with(&format!("avatars/{}/", bob.user_id())), "{key}");
    // Once per assignment.
    pollis_core::commands::groups::set_group_alias(bob.user_id().into(), Some(group.clone()), Some("Bob again".into()), None, &bob.state)
        .await
        .unwrap();
    bob.fetch_channel_messages(&general).await;
    assert_eq!(alias_of(&alice, &group, bob.user_id()).await.0.as_deref(), Some("Bob again"));

    // Undo forgets the profiles with the messages.
    discord_move::discord_move_undo(&alice.state, group.clone()).await.expect("undo");
    assert!(authors::imported_authors(&alice.state, group.clone()).await.unwrap().is_empty());
}

/// A claimer none of whose messages were imported still gets their alias from Discord: the
/// claim's signed guild proof carries their server name and picture (the picture stored in
/// Pollis by the relay), once per claim.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_claimer_with_no_imported_messages_gets_the_alias_from_the_claims_proof() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    relay.call("/__test/profile", json!({ "user": ids.moderator, "nick": "Mod of the Den", "avatar": "modpic" }));
    let mut alice = TestClient::new().await;
    alice.sign_up("proofalias-alice@test.local").await;
    let group = alice.create_group("Proof alias").await;
    let general = alice.general_channel_id(&group).await;
    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.general.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);
    capture_posts(&relay);
    alice.fetch_channel_messages(&general).await;
    let authors_now = authors::imported_authors(&alice.state, group.clone()).await.unwrap();
    assert!(authors_now.iter().all(|a| a.external_id != ids.moderator), "the moderator wrote nothing that was imported");

    let token = invite_token(&alice, &group).await;
    let mut bob = TestClient::new().await;
    bob.sign_up("proofalias-bob@test.local").await;
    let start = discord_claim::discord_claim_begin(&bob.state, group.clone(), None, Some(token), DiscordClaimReturn::Page)
        .await
        .unwrap();
    relay.call("/__test/claim", json!({ "url": start.url, "user": ids.moderator }));
    let claim = discord_claim::discord_claim_pickup(&bob.state, start.nonce.clone()).await.unwrap().expect("collected");
    assert!(claim.joined);
    let (name, avatar) = alias_of(&alice, &group, bob.user_id()).await;
    assert_eq!(name.as_deref(), Some("Mod of the Den"), "set right after the claim, no history needed");
    let key = avatar.expect("the server picture, as Bob's own avatar object");
    assert!(key.starts_with(&format!("avatars/{}/", bob.user_id())), "{key}");
    // Still nobody in the imported authors: the proof's profile only dresses the claimer.
    alice.fetch_channel_messages(&general).await;
    let authors_now = authors::imported_authors(&alice.state, group.clone()).await.unwrap();
    assert!(authors_now.iter().all(|a| a.external_id != ids.moderator));

    // Once per claim: Bob's own change stands through later catch-ups.
    pollis_core::commands::groups::set_group_alias(bob.user_id().into(), Some(group.clone()), Some("Bobby".into()), None, &bob.state)
        .await
        .unwrap();
    alice.process_commits_for(&general).await;
    bob.poll().await;
    bob.fetch_channel_messages(&general).await;
    assert_eq!(alias_of(&alice, &group, bob.user_id()).await.0.as_deref(), Some("Bobby"));
}

/// The members of the tag named `name`, sorted.
fn tag_members(tags: &[pollis_core::commands::groups::GroupRole], name: &str) -> Vec<String> {
    let mut ids = tags.iter().find(|t| t.name == name).map(|t| t.member_ids.clone()).unwrap_or_default();
    ids.sort();
    ids
}

/// #294: the server's roles come in as the group's tags at configure (not `@everyone`, not a
/// bot's or the booster role; "mentionable" as on Discord). A claim puts its holder in the tags of
/// their roles, an admin's assignment of an author does the same for the member, and a role
/// change on Discord while the move is live follows for a claimed member.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_servers_roles_come_across_as_roles_that_claims_assignments_and_role_changes_fill() {
    wipe().await;
    set_shared_attachments(true);
    let relay = Relay::start().await;
    let ids = ids(&relay);
    let roles = relay.call("/__test/ids", json!({}))["roles"].clone();
    let (r_mod, r_member) = (roles["mod"].as_str().unwrap().to_string(), roles["member"].as_str().unwrap().to_string());
    let mut alice = TestClient::new().await;
    alice.sign_up("roles-alice@test.local").await;
    let group = alice.create_group("Roles").await;
    let general = alice.general_channel_id(&group).await;
    // Dave is a member already, and never signs in with Discord.
    let mut dave = TestClient::new().await;
    let dave_p = dave.sign_up("roles-dave@test.local").await;
    alice.invite(&group, &dave_p.username).await;
    let invite = dave.first_pending_invite().await.expect("pending invite");
    dave.accept_invite(invite["id"].as_str().unwrap()).await;
    dave.poll().await;
    alice.poll().await;

    link(&alice, &relay, &group, &ids).await;
    let mapping = vec![MappingEntry { discord_id: ids.general.clone(), action: MappingAction::Merge, pollis_channel_id: Some(general.clone()) }];
    discord_move::discord_move_configure(&alice.state, group.clone(), mapping).await.unwrap();
    drain(&relay, &group);
    capture_posts(&relay);
    let token = invite_token(&alice, &group).await;

    let tags = pollis_core::commands::groups::list_group_roles(&alice.state, group.clone()).await.unwrap();
    let mut seeded: Vec<(String, bool, Option<String>)> =
        tags.iter().filter(|t| !t.builtin).map(|t| (t.name.clone(), t.mentionable, t.discord_role_id.clone())).collect();
    seeded.sort();
    assert_eq!(
        seeded,
        vec![("members".into(), false, Some(r_member.clone())), ("mods".into(), true, Some(r_mod.clone()))],
        "one role per role of the server's own, as mentionable as on Discord"
    );
    assert_eq!(tags[0].id, pollis_core::commands::groups::ADMIN_ROLE_ID, "the built-in Admin role first");
    assert_eq!(tags[0].member_ids, vec![alice.user_id().to_string()]);
    assert!(tags.iter().filter(|t| !t.builtin).all(|t| t.member_ids.is_empty()), "nobody is in a role before they claim");
    assert_eq!(pollis_core::commands::groups::list_group_roles(&dave.state, group.clone()).await.unwrap().len(), 3, "every member reads them");

    // Bob joins as the moderator (Mods and the booster role on Discord): in @mods only.
    let mut bob = TestClient::new().await;
    bob.sign_up("roles-bob@test.local").await;
    let start = discord_claim::discord_claim_begin(&bob.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::Page)
        .await
        .unwrap();
    relay.call("/__test/claim", json!({ "url": start.url, "user": ids.moderator }));
    let claim = discord_claim::discord_claim_pickup(&bob.state, start.nonce.clone()).await.unwrap().expect("collected");
    assert!(claim.joined);
    // Carol joins as the plain member (Members on Discord).
    let mut carol = TestClient::new().await;
    carol.sign_up("roles-carol@test.local").await;
    let start = discord_claim::discord_claim_begin(&carol.state, group.clone(), None, Some(token.clone()), DiscordClaimReturn::Page)
        .await
        .unwrap();
    relay.call("/__test/claim", json!({ "url": start.url, "user": ids.member }));
    discord_claim::discord_claim_pickup(&carol.state, start.nonce.clone()).await.unwrap().expect("collected");

    let tags = pollis_core::commands::groups::list_group_roles(&alice.state, group.clone()).await.unwrap();
    assert_eq!(tag_members(&tags, "mods"), vec![bob.user_id().to_string()]);
    assert_eq!(tag_members(&tags, "members"), vec![carol.user_id().to_string()]);
    // Bob manages the server on Discord, so he is an admin here: in the built-in Admin role.
    let mut admins = vec![alice.user_id().to_string(), bob.user_id().to_string()];
    admins.sort();
    assert_eq!(tag_members(&tags, "admin"), admins);

    // On Discord Carol becomes a mod and stops being a member: her tags follow, live.
    relay.call("/__test/member_roles", json!({ "user": ids.member, "roles": [r_mod] }));
    let tags = pollis_core::commands::groups::list_group_roles(&alice.state, group.clone()).await.unwrap();
    let mut mods = vec![bob.user_id().to_string(), carol.user_id().to_string()];
    mods.sort();
    assert_eq!(tag_members(&tags, "mods"), mods);
    assert!(tag_members(&tags, "members").is_empty());

    // The owner (whose account nobody claimed) gets Members, then an admin assigns the owner's
    // old messages to Dave: Dave joins @members.
    relay.call("/__test/member_roles", json!({ "user": ids.owner, "roles": [r_member] }));
    alice.fetch_channel_messages(&general).await;
    authors::assign_imported_author(&alice.state, group.clone(), "discord".into(), ids.owner.clone(), Some(dave.user_id().into()))
        .await
        .expect("assign");
    let tags = pollis_core::commands::groups::list_group_roles(&alice.state, group.clone()).await.unwrap();
    assert_eq!(tag_members(&tags, "members"), vec![dave.user_id().to_string()]);

    // `@mods` now reaches Bob and Carol, from anyone (Discord lets anyone mention Mods).
    let ping = dave.send_channel_message_id(&general, "@mods help please").await;
    let mut named = crate::harness::sent_push_audience(&ping).expect("sent").push_mentions.unwrap_or_default();
    named.sort();
    assert_eq!(named, mods);
}
