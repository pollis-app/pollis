//! Discord forwarding end to end (#1180): a Pollis group on the in-process DS, an admin on
//! the setup commands, the built Discord bridge App on a real bot host (approved like any
//! App, run through the job loop), and the Discord relay over a mocked Discord
//! (`pollis-discord-relay/worker-tests/e2e-server.ts`, the Worker's own code on in-memory
//! Durable Objects) between them.
//!
//! Needs `node` and the built App: `cd apps/discord-bridge && pnpm install --ignore-workspace
//! && pnpm build` (writes `dist/app.wasm` and `dist/pollis-app.json`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use serial_test::serial;

use pollis_app_host::{HttpResponse, OutboundRequest, ServiceError};
use pollis_bot::app_approval::ArtifactLocation;
use pollis_bot::app_handler::AppHandler;
use pollis_bot::core_host::installation_core;
use pollis_bot::handler::Handler;
use pollis_bot::job::{Installation, JobInput};
use pollis_core::commands::bots;

use crate::harness::{pair_new_bot_with, set_shared_attachments, wipe, world, BotHostClient, TestClient};

const APP_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../apps/discord-bridge/dist");
const RELAY_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-discord-relay");
const DEV_RELAY_HOST: &str = "discord-relay-dev.pollis.com";

/// The relay over a mocked Discord, on a loopback port; killed when dropped.
struct Relay {
    child: Child,
    port: u16,
}

impl Relay {
    fn start() -> Relay {
        let mut child = Command::new("node")
            .arg("worker-tests/e2e-server.ts")
            .current_dir(RELAY_DIR)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node: the relay's e2e server needs Node 22+");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).expect("relay port");
        let port = line.trim().strip_prefix("listening ").and_then(|p| p.parse().ok()).expect("listening <port>");
        Relay { child, port }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn call(&self, method: &str, path: &str, body: &serde_json::Value) -> (u16, String) {
        let r = http_call(self.port, method, path, &[], Some(body.to_string().into_bytes())).expect("relay call");
        (r.status, String::from_utf8_lossy(&r.body).into_owned())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A minimal HTTP/1.1 exchange with the loopback relay (it always sends a length and closes).
fn http_call(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
) -> Result<HttpResponse, ServiceError> {
    let err = |e: std::io::Error| ServiceError(e.to_string());
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(err)?;
    s.set_read_timeout(Some(Duration::from_secs(20))).map_err(err)?;
    let body = body.unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.1\r\nhost: 127.0.0.1\r\nconnection: close\r\ncontent-length: {}\r\n", body.len());
    for (k, v) in headers {
        if !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("host") {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).map_err(err)?;
    s.write_all(&body).map_err(err)?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(err)?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| ServiceError("no header end".into()))?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| ServiceError("bad status line".into()))?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Ok(HttpResponse { status, headers, body: raw[split + 4..].to_vec() })
}

/// The mocked Discord's one attachment link (`worker-tests/harness.ts`: every message whose text
/// ends in `0` carries `a.png`, 1234 bytes, at this signed link).
const CDN_FILE_URL: &str = "https://cdn.discordapp.com/signed?ex=1";

/// The bytes Discord's CDN serves for [`CDN_FILE_URL`].
fn cdn_file() -> Vec<u8> {
    (0..1234u32).map(|i| (i * 7 % 251) as u8).collect()
}

/// The App's `http-fetch`, with the dev relay's host answered by the loopback relay and
/// Discord's CDN by [`cdn_file`]. Anything else is refused, as a host with no network would.
fn relay_fetcher(port: u16) -> pollis_bot::app_handler::HttpFetcher {
    Arc::new(move |req: &OutboundRequest, _max: usize, _timeout: Duration| {
        if req.url == CDN_FILE_URL && req.method == "GET" {
            return Ok(HttpResponse { status: 200, headers: vec![("content-type".into(), "image/png".into())], body: cdn_file() });
        }
        let prefix = format!("https://{DEV_RELAY_HOST}");
        let path = req
            .url
            .strip_prefix(&prefix)
            .ok_or_else(|| ServiceError(format!("no route to {} in this test", req.url)))?;
        http_call(port, &req.method, path, &req.headers, req.body.clone())
    })
}

/// The built App as its host files it, and its handler: approved like any App, every job.
fn discord_bridge_app() -> (pollis_api::bots::PairingApp, ArtifactLocation, ArtifactLocation) {
    let component = format!("{APP_DIR}/app.wasm");
    let manifest_path = format!("{APP_DIR}/pollis-app.json");
    let wasm = std::fs::read(&component).expect("apps/discord-bridge/dist/app.wasm: build the App first (pnpm build)");
    let manifest = std::fs::read_to_string(&manifest_path).expect("dist/pollis-app.json");
    let hash = pollis_app_manifest::app_hash(&wasm, manifest.as_bytes()).expect("app hash");
    let app = pollis_api::bots::PairingApp {
        app_hash: pollis_app_manifest::hex(&hash),
        manifest,
        source: Some(component.clone()),
        developer_key: None,
    };
    (app, ArtifactLocation(component), ArtifactLocation(manifest_path))
}

async fn asleep(host: &BotHostClient, handler: Arc<dyn Handler>) -> Installation {
    bots::stop_unattended(&host.state).await;
    let core = installation_core(world().await.config.clone(), host.keystore.clone(), host.dir.clone(), host.session().clone());
    Installation::new(core, handler)
}

/// Make the next job run a pull: move the schedule cursor back `n` periods, so the job runs
/// the slot the cursor is at again (a slot that already ran is claimed again, and re-run
/// against the App's state as it is now) and, for n > 1, older slots it has never run.
async fn due_pull(host: &BotHostClient, bot: &str, n: u64) {
    bots::start_unattended(&host.state, bot).await.expect("open");
    let seeded = bots::schedule_cursor(&host.state, "pull").await.unwrap().expect("schedule seeded");
    bots::set_schedule_cursor(&host.state, "pull", seeded - 60 * n).await.unwrap();
    bots::stop_unattended(&host.state).await;
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_discord_server_is_linked_by_its_admin_backfilled_and_forwarded_with_unclaimed_authors() {
    let relay = Relay::start();
    // The admin's device talks to the same relay the App reaches as its dev host.
    std::env::set_var(pollis_core::commands::discord_bridge::RELAY_URL_ENV, relay.base());
    let (_, ids) = relay.call("GET", "/__test/ids", &json!({}));
    let ids: serde_json::Value = serde_json::from_str(&ids).unwrap();
    let general_d = ids["channels"]["GENERAL"].as_str().unwrap().to_string();
    let news_d = ids["channels"]["NEWS"].as_str().unwrap().to_string();

    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let group = alice.create_group("Den").await;
    let general = alice.general_channel_id(&group).await;

    // The relay answers its health check, so the apps offer the entry; a relay that does not
    // answer (here: nothing listening) hides it, and is never an error.
    assert_eq!(alice.invoke_json("discord_bridge_available", json!({})).await, json!(true));
    std::env::set_var(pollis_core::commands::discord_bridge::RELAY_URL_ENV, "http://127.0.0.1:9");
    assert_eq!(alice.invoke_json("discord_bridge_available", json!({})).await, json!(false));
    std::env::set_var(pollis_core::commands::discord_bridge::RELAY_URL_ENV, relay.base());

    // No bridge bot yet: the page says so, and nothing can start.
    let status = alice.invoke_json("discord_bridge_status", json!({ "groupId": group })).await;
    assert_eq!(status["bot"], serde_json::Value::Null);
    let err = alice
        .invoke_try("discord_bridge_begin", json!({ "groupId": group, "channelId": general }))
        .await
        .unwrap_err();
    assert!(err.contains("discord_bridge_no_bot"), "{err}");

    // The admin adds the Discord bridge App's bot, approving what it asks for.
    let (app, component, manifest) = discord_bridge_app();
    let (host, _) = pair_new_bot_with(&alice, &group, "Discord", app).await;
    let bot = host.bot_user_id().to_string();
    let handler: Arc<dyn Handler> = Arc::new(AppHandler::approved(component, manifest).with_fetcher(relay_fetcher(relay.port)));
    let job = asleep(&host, handler).await;
    job.run_job(JobInput::Wake).await.expect("seed the bot's cursors");

    let status = alice.invoke_json("discord_bridge_status", json!({ "groupId": group })).await;
    assert_eq!(status["bot"]["userId"], bot);
    assert!(status["bot"]["channels"].as_array().unwrap().iter().any(|c| c["id"] == general.as_str()), "{status}");

    // 1. The admin starts the link: only the challenge goes to the bot.
    let session = alice.invoke_json("discord_bridge_begin", json!({ "groupId": group, "channelId": general })).await;
    assert_eq!(session["state"], "waiting_for_bot");
    // 2. The bot answers with Discord's Add to server URL.
    job.run_job(JobInput::Wake).await.expect("command job");
    alice.poll().await;
    // The admin's app reads the channel, as the realtime wake makes it do.
    alice.fetch_channel_messages(&general).await;
    let status = alice.invoke_json("discord_bridge_status", json!({ "groupId": group })).await;
    let session = &status["session"];
    assert_eq!(session["state"], "ready_to_authorize", "{status}");
    let url = session["authorizeUrl"].as_str().unwrap().to_string();
    assert!(url.starts_with("https://discord.com/oauth2/authorize?"), "{url}");
    let state = url::Url::parse(&url).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();

    // A pull runs before anything is linked, as a host that wakes on its schedule between
    // the command and the link does: it commits the App's cursors with nothing forwarded.
    // The next pull re-runs that slot, so it forwards under a slot whose state is already
    // committed, and a later slot forwards from the same cursors again (#2432).
    due_pull(&host, &bot, 1).await;
    job.run_job(JobInput::Wake).await.expect("pull before the link");

    // Before Discord's step the preview is pending.
    let preview = alice.invoke_json("discord_bridge_preview", json!({ "groupId": group })).await;
    assert_eq!(preview["status"], "pending");

    // 3. The server's owner (Manage Server) finishes Discord's step.
    let (code, page) = relay.call("POST", "/__test/authorize", &json!({ "state": state }));
    assert_eq!(code, 200, "{page}");

    // 4. Preview: the server's text and announcement channels (no forum, no voice), each
    // mapped by category and name. Discord's #general sits under "Text Channels", so it
    // becomes a new channel there, beside the group's own uncategorised #general.
    let preview = alice.invoke_json("discord_bridge_preview", json!({ "groupId": group })).await;
    assert_eq!(preview["status"], "linked", "{preview}");
    let channels = preview["channels"].as_array().unwrap();
    let names: Vec<&str> = channels.iter().filter_map(|c| c["name"].as_str()).collect();
    assert!(!names.contains(&"help") && !names.iter().any(|n| n.eq_ignore_ascii_case("lounge")), "{names:?}");
    let general_row = channels.iter().find(|c| c["discordChannelId"] == general_d.as_str()).expect("#general");
    assert_eq!(general_row["pollisChannelId"], serde_json::Value::Null, "created on apply");
    assert_eq!(general_row["category"], "Text Channels");

    // 5. Apply: #announcements is created, the bot is granted both, and backfill starts
    // at the last five #general messages (and every #announcements one after that time).
    let since_ms = 1_793_491_200_000i64 + 245 * 60_000 - 1;
    let result = alice
        .invoke_json(
            "discord_bridge_apply",
            json!({ "groupId": group, "input": { "channels": [general_d, news_d], "backfill": { "mode": "since", "sinceMs": since_ms } } }),
        )
        .await;
    assert_eq!(result["channelsCreated"], 2, "{result}");
    assert_eq!(result["categoriesCreated"], 1, "{result}");
    assert_eq!(result["failures"], json!([]), "{result}");
    let mapped_id = |d: &str| {
        result["mapped"].as_array().unwrap().iter().find(|m| m["discordChannelId"] == d).unwrap()["pollisChannelId"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let forwarded_general = mapped_id(&general_d);
    let news = mapped_id(&news_d);
    // The bot is now granted the channels it forwards into.
    let status = alice.invoke_json("discord_bridge_status", json!({ "groupId": group })).await;
    assert_eq!(status["session"]["state"], "configured");
    let granted: Vec<&str> = status["bot"]["channels"].as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    assert!(granted.contains(&forwarded_general.as_str()) && granted.contains(&news.as_str()), "{status}");
    // Applying again creates nothing.
    let again = alice
        .invoke_json(
            "discord_bridge_apply",
            json!({ "groupId": group, "input": { "channels": [general_d, news_d], "backfill": { "mode": "since", "sinceMs": since_ms } } }),
        )
        .await;
    assert_eq!(again["channelsCreated"], 0, "{again}");

    // A live message arrives on Discord before the bot's next run.
    relay.call("POST", "/__test/message", &json!({ "content": "live from discord" }));

    // 6. The bot's next pull forwards the backfill and the live message, oldest first.
    due_pull(&host, &bot, 1).await;
    let report = job.run_job(JobInput::Wake).await.expect("pull job");
    assert!(!report.triggers.is_empty(), "{:?}", report.triggers);
    alice.poll().await;
    let msgs = alice.fetch_channel_messages(&forwarded_general).await;
    let forwarded: Vec<&serde_json::Value> = msgs.iter().filter(|m| !m["origin"].is_null()).collect();
    let texts: Vec<&str> = forwarded.iter().filter_map(|m| m["content"].as_str()).collect();
    assert!(texts.iter().any(|t| t.starts_with("general 249")), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("general 245")), "{texts:?}");
    assert!(!texts.iter().any(|t| t.starts_with("general 244")), "before the backfill point: {texts:?}");
    assert!(texts.contains(&"live from discord"), "{texts:?}");
    // Unclaimed authors: the Discord user, never the bot or a Pollis member.
    let live = forwarded.iter().find(|m| m["content"] == "live from discord").unwrap();
    assert_eq!(live["sender_id"], bot.as_str());
    assert_eq!(live["origin"]["source"], "discord");
    assert_eq!(live["origin"]["author_id"], ids["member"]);
    // Nothing from the other Discord server, linked to no one here, ever arrives.
    assert!(!texts.iter().any(|t| t.contains("other place")), "{texts:?}");

    // 7. A second pull posts nothing twice, though it forwards the same messages again:
    // a forward's id comes from the Discord message, so the repeat is the same message.
    due_pull(&host, &bot, 2).await;
    job.run_job(JobInput::Wake).await.expect("second pull");
    alice.poll().await;
    let again = alice.fetch_channel_messages(&forwarded_general).await;
    let live: Vec<&serde_json::Value> = again.iter().filter(|m| m["content"] == "live from discord").collect();
    assert_eq!(live.len(), 1, "{live:?}");
    let forwarded_again = again.iter().filter(|m| !m["origin"].is_null()).count();
    assert_eq!(forwarded_again, forwarded.len(), "{again:?}");
    // #announcements got nothing older than the backfill point (its three are older).
    let news_msgs = alice.fetch_channel_messages(&news).await;
    assert!(news_msgs.iter().all(|m| m["origin"].is_null()), "{news_msgs:?}");

    // 7b. #2462: a Discord message's file comes across as a real attachment, downloaded from
    // Discord's CDN by the App and uploaded the way a member's file is: a shared object the
    // group's members open, stored once however many messages carry it.
    set_shared_attachments(true);
    let (_, first) = relay.call("POST", "/__test/message", &json!({ "content": "the map, page 10" }));
    let (_, second) = relay.call("POST", "/__test/message", &json!({ "content": "the same map, page 20" }));
    let first_id = serde_json::from_str::<serde_json::Value>(&first).unwrap()["id"].as_str().unwrap().to_string();
    let second_id = serde_json::from_str::<serde_json::Value>(&second).unwrap()["id"].as_str().unwrap().to_string();
    due_pull(&host, &bot, 4).await;
    job.run_job(JobInput::Wake).await.expect("pull with files");
    alice.poll().await;
    let msgs = alice.fetch_channel_messages(&forwarded_general).await;
    let forwarded_from = |msgs: &[serde_json::Value], id: &str| -> serde_json::Value {
        msgs.iter()
            .find(|m| m["origin"]["message_id"] == id)
            .unwrap_or_else(|| panic!("no forward of {id}: {msgs:?}"))
            .clone()
    };
    let attachment = |m: &serde_json::Value| -> serde_json::Value {
        let content: serde_json::Value = serde_json::from_str(m["content"].as_str().unwrap()).expect("an attachment envelope");
        assert_eq!(content["_att"].as_array().map(Vec::len), Some(1), "{content}");
        content
    };
    let one = attachment(&forwarded_from(&msgs, &first_id));
    let two = attachment(&forwarded_from(&msgs, &second_id));
    assert_eq!(one["_txt"], "the map, page 10");
    let att = &one["_att"][0];
    assert_eq!((att["name"].as_str(), att["size"].as_u64(), att["v"].as_u64()), (Some("a.png"), Some(1234), Some(2)), "{att}");
    assert_eq!(att["hash"], two["_att"][0]["hash"], "the same file is one stored object");
    let bytes = pollis_core::commands::r2::download_media(
        att["key"].as_str().unwrap().to_string(),
        att["hash"].as_str().unwrap().to_string(),
        att["sha"].as_str().unwrap().to_string(),
        pollis_core::commands::r2::AttachmentKeyScope::Content,
        &alice.state,
    )
    .await
    .expect("a member opens the forwarded file");
    assert_eq!(bytes, cdn_file(), "the file as Discord served it");

    // An edit on Discord that removes the file removes it here; the words stay.
    let (code, body) = relay.call(
        "POST",
        "/__test/edit",
        &json!({ "id": first_id, "content": "the map, page 10 (moved)", "attachments": [] }),
    );
    assert_eq!(code, 200, "{body}");
    due_pull(&host, &bot, 5).await;
    job.run_job(JobInput::Wake).await.expect("pull with the edit");
    alice.poll().await;
    let msgs = alice.fetch_channel_messages(&forwarded_general).await;
    assert_eq!(forwarded_from(&msgs, &first_id)["content"], "the map, page 10 (moved)");
    // The other message still holds its copy of the file.
    attachment(&forwarded_from(&msgs, &second_id));

    // A file the DS refuses for good (an operator removed it) never loses the message: it is
    // forwarded without the file, with the file's line in its place.
    let remote = crate::harness::writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    pollis_delivery::messages::remove_stored_object(&conn, &crate::attachment_dedup::OpsBucket, att["hash"].as_str().unwrap())
        .await
        .expect("operator removal");
    let (_, third) = relay.call("POST", "/__test/message", &json!({ "content": "the map, page 30" }));
    let third_id = serde_json::from_str::<serde_json::Value>(&third).unwrap()["id"].as_str().unwrap().to_string();
    due_pull(&host, &bot, 6).await;
    job.run_job(JobInput::Wake).await.expect("pull with a refused file");
    alice.poll().await;
    let msgs = alice.fetch_channel_messages(&forwarded_general).await;
    assert_eq!(
        forwarded_from(&msgs, &third_id)["content"],
        "the map, page 30\nAttachment: a.png (1.2 KB)",
        "forwarded without the refused file"
    );
    set_shared_attachments(false);

    // 8. Stop forwarding: the relay forgets the link; the next pull forwards nothing new.
    alice.invoke_json("discord_bridge_unlink", json!({ "groupId": group })).await;
    relay.call("POST", "/__test/message", &json!({ "content": "after unlink" }));
    due_pull(&host, &bot, 3).await;
    job.run_job(JobInput::Wake).await.expect("pull after unlink");
    alice.poll().await;
    let after = alice.fetch_channel_messages(&forwarded_general).await;
    assert!(!after.iter().any(|m| m["content"] == "after unlink"), "forwarded after unlink");
    let status = alice.invoke_json("discord_bridge_status", json!({ "groupId": group })).await;
    assert_eq!(status["session"], serde_json::Value::Null);
    std::env::remove_var(pollis_core::commands::discord_bridge::RELAY_URL_ENV);
}
