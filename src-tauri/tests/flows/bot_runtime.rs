//! The `pollis-bot` job loop over the real core and the in-process DS (#1182).
//! Every job unseals the installation at its start and seals it at its end, and
//! nothing assumes a host stayed up: hosts here are "asleep" (sealed, no
//! process state) between jobs.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serial_test::serial;

use pollis_bot::action::Action;
use pollis_bot::core_host::installation_core;
use pollis_bot::app_handler::{ActionKind, AdminGrants, AppHandler, ChannelGrant, EventKind};
use pollis_bot::handler::{Handler, HandlerError};
use pollis_bot::job::{Installation, JobInput, TriggerOutcome};
use pollis_bot::trigger::{Trigger, WebhookCall};
use pollis_core::commands::bots;

use crate::harness::{pair_new_bot, wipe, world, writable_remote, BotHostClient, TestClient};

/// Replies to every message: an action every host derives from the same trigger.
struct Ack;

#[async_trait]
impl Handler for Ack {
    fn kind(&self) -> &'static str {
        "ack"
    }

    async fn handle(&self, trigger: &Trigger) -> Result<Vec<Action>, HandlerError> {
        match trigger {
            Trigger::Message(m) => Ok(vec![Action::Post {
                channel: m.channel_id.clone(),
                text: format!("ack: {}", m.text.clone().unwrap_or_default()),
            }]),
            Trigger::Webhook(_) | Trigger::Schedule(_) => Ok(Vec::new()),
        }
    }
}

/// Put `host` to sleep (seal its harness state) and return the runtime's
/// handle on it, which unseals a fresh state for each job.
async fn asleep(host: &BotHostClient, handler: Arc<dyn Handler>) -> Installation {
    bots::stop_unattended(&host.state).await;
    let core = installation_core(
        world().await.config.clone(),
        host.keystore.clone(),
        host.dir.clone(),
        host.session().clone(),
    );
    Installation::new(core, handler)
}

async fn file_add_host(bot_user_id: &str, name: &str) -> (BotHostClient, bots::PairingHandle) {
    let host = BotHostClient::new().await;
    let handle = bots::start_add_host_pairing(&host.state, bot_user_id, Some(name.to_string()))
        .await
        .expect("start_add_host_pairing");
    (host, handle)
}

async fn set_last_seen(device_id: &str, modifier: &str) {
    let conn = writable_remote().await.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE user_device SET last_seen = datetime('now', ?1) WHERE device_id = ?2",
        libsql::params![modifier.to_string(), device_id.to_string()],
    )
    .await
    .expect("set last_seen");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn two_hosts_handling_the_same_message_post_exactly_once() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let group = alice.create_group("Ops").await;
    let general = alice.general_channel_id(&group).await;

    let (host1, _) = pair_new_bot(&alice, &group, "Ack").await;
    let bot = host1.bot_user_id().to_string();
    let (mut host2, handle) = file_add_host(&bot, "host-2").await;
    alice
        .invoke_try("add_bot_host", serde_json::json!({ "botUserId": bot, "code": handle.code }))
        .await
        .expect("add_bot_host");
    host1.handle_approvals().await;
    host2.finish_pairing(&handle, Duration::from_secs(2)).await;

    let a = asleep(&host1, Arc::new(Ack)).await;
    let b = asleep(&host2, Arc::new(Ack)).await;
    // The first job seeds each host's cursor at "now": nothing earlier is a trigger.
    let seed = a.run_job(JobInput::Wake).await.expect("seed host 1");
    b.run_job(JobInput::Wake).await.expect("seed host 2");

    alice.send_channel_message(&general, "deploy started").await;
    let (ra, rb) = tokio::join!(a.run_job(JobInput::Wake), b.run_job(JobInput::Wake));
    let (ra, rb) = (ra.expect("host 1 job"), rb.expect("host 2 job"));
    let outcomes: Vec<TriggerOutcome> = [&ra, &rb]
        .iter()
        .flat_map(|r| r.triggers.iter().map(|t| t.result.clone().expect("no transient failure")))
        .collect();
    assert_eq!(outcomes.len(), 2, "each host saw the message once: {outcomes:?}");
    assert_eq!(outcomes.iter().filter(|o| **o == TriggerOutcome::ClaimedElsewhere).count(), 1, "{outcomes:?}");

    let acks: Vec<String> = alice
        .fetch_channel_messages(&general)
        .await
        .into_iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .filter(|t| t.starts_with("ack: "))
        .collect();
    assert_eq!(acks, vec!["ack: deploy started".to_string()], "exactly one host posts");

    // The per-job unseal + seal cost, for the record.
    let samples = [seed.open_close, ra.open_close, rb.open_close];
    eprintln!("[bot-runtime] per-job open+close: {samples:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_only_host_asleep_wakes_on_the_nudge_and_wraps() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let group = alice.create_group("Ops").await;

    let (host1, _) = pair_new_bot(&alice, &group, "Alerts").await;
    let bot = host1.bot_user_id().to_string();
    // Host 1 goes to sleep, and stays unseen long enough to look gone.
    let sleeper = asleep(&host1, Arc::new(Ack)).await;
    set_last_seen(host1.device_id(), "-2 hours").await;

    let (mut host2, handle) = file_add_host(&bot, "host-2").await;
    alice
        .invoke_try("add_bot_host", serde_json::json!({ "botUserId": bot, "code": handle.code }))
        .await
        .expect("add_bot_host");

    // The nudge (or a start) wakes host 1 cold: it unseals, verifies and wraps at once.
    let report = sleeper.run_job(JobInput::Approvals { wrap_now: false }).await.expect("approvals job");
    assert_eq!(report.approvals_error, None);
    assert_eq!(report.approvals_retry_at, None, "the only host never waits for anyone");
    host2.finish_pairing(&handle, Duration::from_secs(2)).await;
    assert_eq!(host2.bot_user_id(), bot);
    eprintln!("[bot-runtime] cold approvals job open+close: {:?}", report.open_close);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_asleep_peer_that_ranks_first_never_blocks_the_wrap() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let group = alice.create_group("Ops").await;

    let (host1, _) = pair_new_bot(&alice, &group, "Alerts").await;
    let bot = host1.bot_user_id().to_string();
    let (mut host2, handle2) = file_add_host(&bot, "host-2").await;
    alice
        .invoke_try("add_bot_host", serde_json::json!({ "botUserId": bot, "code": handle2.code }))
        .await
        .expect("add_bot_host");
    host1.handle_approvals().await;
    host2.finish_pairing(&handle2, Duration::from_secs(2)).await;
    assert!(host1.device_id() < host2.device_id(), "host 1 ranks first");

    // Host 1 was seen moments ago but is asleep now; host 2 is woken.
    let _host1 = asleep(&host1, Arc::new(Ack)).await;
    let woken = asleep(&host2, Arc::new(Ack)).await;

    let (mut host3, handle3) = file_add_host(&bot, "host-3").await;
    alice
        .invoke_try("add_bot_host", serde_json::json!({ "botUserId": bot, "code": handle3.code }))
        .await
        .expect("add_bot_host");
    // Staggered, it defers by a bounded amount, never past the approval's life.
    let report = woken.run_job(JobInput::Approvals { wrap_now: false }).await.expect("approvals job");
    let retry_at = report.approvals_retry_at.expect("defers behind the first-ranked peer");
    let now = chrono::Utc::now().timestamp();
    assert!(retry_at - now <= bots::WRAP_STAGGER_SECS, "a bounded stagger: {}", retry_at - now);
    // Its retry (or a one-pass run that will not be up then) wraps without host 1.
    let report = woken.run_job(JobInput::Approvals { wrap_now: true }).await.expect("approvals job");
    assert_eq!((report.approvals_error, report.approvals_retry_at), (None, None));
    host3.finish_pairing(&handle3, Duration::from_secs(2)).await;
    assert_eq!(host3.bot_user_id(), bot);

    // Host 1 unseen for long: host 2 no longer waits for it at all.
    set_last_seen(host1.device_id(), "-2 hours").await;
    let (mut host4, handle4) = file_add_host(&bot, "host-4").await;
    alice
        .invoke_try("add_bot_host", serde_json::json!({ "botUserId": bot, "code": handle4.code }))
        .await
        .expect("add_bot_host");
    let report = woken.run_job(JobInput::Approvals { wrap_now: false }).await.expect("approvals job");
    assert_eq!((report.approvals_error, report.approvals_retry_at), (None, None), "wraps at once");
    host4.finish_pairing(&handle4, Duration::from_secs(2)).await;
    assert_eq!(host4.bot_user_id(), bot);
}

// ---------------------------------------------------------------- #2004 Apps

/// The fixture App (`pollis-app-host/fixtures/test-app`): its handlers run a
/// script from the message, here `incr` (read, add one, write back the shared
/// counter), `post-kv` (post the counter) and `ack` (reply to the trigger).
fn counter_app(channel_id: &str) -> Arc<dyn Handler> {
    let wasm = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-app-host/fixtures/test-app.wasm"))
        .expect("fixture App");
    let manifest = br#"{
        "name": "counter", "version": "0.1.0",
        "triggers": ["messages"],
        "read": { "channels": ["*"] },
        "actions": ["post", "reply"],
        "state": { "quota": 4096 }
    }"#;
    let grants = AdminGrants {
        channels: vec![ChannelGrant { id: channel_id.to_string(), name: "general".into() }],
        events: [EventKind::Created].into(),
        actions: [ActionKind::Post, ActionKind::Reply].into(),
        ..Default::default()
    };
    Arc::new(AppHandler::new(wasm, manifest, grants).expect("App handler"))
}

async fn contents(alice: &TestClient, channel: &str) -> Vec<String> {
    alice
        .fetch_channel_messages(channel)
        .await
        .into_iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_app_runs_on_asleep_hosts_that_share_its_state_beside_the_alerts_handler() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let group = alice.create_group("Ops").await;
    let general = alice.general_channel_id(&group).await;

    let (host1, _) = pair_new_bot(&alice, &group, "Counter").await;
    let bot = host1.bot_user_id().to_string();
    let (mut host2, handle) = file_add_host(&bot, "host-2").await;
    alice
        .invoke_try("add_bot_host", serde_json::json!({ "botUserId": bot, "code": handle.code }))
        .await
        .expect("add_bot_host");
    host1.handle_approvals().await;
    host2.finish_pairing(&handle, Duration::from_secs(2)).await;

    let a = asleep(&host1, counter_app(&general)).await;
    let b = asleep(&host2, counter_app(&general)).await;
    a.run_job(JobInput::Wake).await.expect("seed host 1");
    b.run_job(JobInput::Wake).await.expect("seed host 2");

    // Host 1 alone: the App counts, posts, and replies to the trigger.
    alice
        .send_channel_message(&general, &format!("incr n; post-kv {general} n; ack thanks"))
        .await;
    let r = a.run_job(JobInput::Wake).await.expect("host 1 job");
    assert_eq!(
        r.triggers.last().unwrap().result,
        Ok(TriggerOutcome::Applied { posted: 2, refused: vec![] })
    );

    // Host 2 alone reads the state host 1 sealed on the DS.
    alice.send_channel_message(&general, &format!("incr n; post-kv {general} n")).await;
    b.run_job(JobInput::Wake).await.expect("host 2 job");

    // Both at once: one claim, one commit, one post.
    alice.send_channel_message(&general, &format!("incr n; post-kv {general} n")).await;
    let (ra, rb) = tokio::join!(a.run_job(JobInput::Wake), b.run_job(JobInput::Wake));
    ra.expect("host 1 job");
    rb.expect("host 2 job");

    let all = contents(&alice, &general).await;
    let counts: Vec<&String> = all.iter().filter(|t| t.starts_with("kv n=")).collect();
    // Newest first.
    assert_eq!(counts, vec!["kv n=3", "kv n=2", "kv n=1"], "{all:?}");
    assert_eq!(all.iter().filter(|t| *t == "thanks").count(), 1, "{all:?}");

    // The published alerts App beside it in the same group, naming the channel as a sender does.
    let (alerts_host, _) = pair_new_bot(&alice, &group, "Alerts").await;
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-bot/tests/fixtures/alerts-app");
    let wasm = std::fs::read(format!("{fixture}/app.wasm")).expect("alerts App");
    let manifest = std::fs::read(format!("{fixture}/pollis-app.json")).expect("alerts App manifest");
    let grants = AdminGrants {
        channels: vec![ChannelGrant { id: general.clone(), name: "general".into() }],
        events: [EventKind::Created].into(),
        actions: [ActionKind::Post].into(),
        ..Default::default()
    };
    let handler: Arc<dyn Handler> = Arc::new(AppHandler::new(wasm, &manifest, grants).expect("alerts App handler"));
    let alerts = asleep(&alerts_host, handler).await;
    let call = WebhookCall {
        delivery_id: "01DELIVERY".into(),
        content_type: Some("application/json".into()),
        headers: Vec::new(),
        body: br#"{"channel":"general","text":"disk full"}"#.to_vec(),
    };
    let r = alerts.run_job(JobInput::Webhook(call)).await.expect("alerts job");
    assert_eq!(r.webhook().unwrap().result, Ok(TriggerOutcome::Applied { posted: 1, refused: vec![] }));
    assert!(contents(&alice, &general).await.contains(&"disk full".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_cold_host_runs_the_schedule_slots_it_slept_through() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let group = alice.create_group("Ops").await;
    let (host, _) = pair_new_bot(&alice, &group, "Ticker").await;
    let bot = host.bot_user_id().to_string();

    let wasm = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-app-host/fixtures/test-app.wasm"))
        .expect("fixture App");
    let manifest = br#"{
        "name": "ticker", "version": "0.1.0",
        "triggers": ["schedule"],
        "schedules": [{ "name": "incr-ticks", "every": 60 }],
        "state": { "quota": 4096 }
    }"#;
    let grants = AdminGrants { events: [EventKind::Created].into(), ..Default::default() };
    let ticker: Arc<dyn Handler> = Arc::new(AppHandler::new(wasm, manifest, grants).expect("App handler"));
    let job = asleep(&host, ticker).await;
    // First sight seeds the cursor in the encrypted store and runs nothing.
    let r = job.run_job(JobInput::Wake).await.expect("seed");
    assert!(r.triggers.is_empty(), "{:?}", r.triggers);

    // The host "slept" through two slots: move its cursor back two periods.
    bots::start_unattended(&host.state, &bot).await.expect("open");
    let seeded = bots::schedule_cursor(&host.state, "incr-ticks").await.unwrap().expect("seeded");
    bots::set_schedule_cursor(&host.state, "incr-ticks", seeded - 120).await.unwrap();
    bots::stop_unattended(&host.state).await;

    let r = job.run_job(JobInput::Wake).await.expect("cold job");
    let ran: Vec<&str> = r.triggers.iter().map(|t| t.key.as_str()).collect();
    assert!(ran.len() >= 2 && ran.iter().all(|k| k.starts_with("slot:incr-ticks@")), "{ran:?}");
    assert!(r.triggers.iter().all(|t| t.result == Ok(TriggerOutcome::Applied { posted: 0, refused: vec![] })));

    // The App's counter, sealed on the DS, saw every slot that ran.
    bots::start_unattended(&host.state, &bot).await.expect("open");
    let keys = bots::app_state::app_state_keys(&host.state, &bot).await.unwrap();
    let (ticks, _) = bots::app_state::read_app_state(&host.state, &keys, "ticks").await.unwrap();
    bots::stop_unattended(&host.state).await;
    assert_eq!(ticks.value, Some(ran.len().to_string().into_bytes()));
}

/// #2394: everything a bot's host asks of the DS over a normal life (pairing
/// and joining, catching up across other members' commits, a removal that
/// rotates the file keys, handling and answering a message) is on the bot
/// allow-list, so a normal pass costs no refusal. Smoke runs found keystate
/// re-wraps and identity lookups refused on every pass before.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_bots_normal_pass_makes_no_call_the_allow_list_refuses() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    // Creating the group mints its pin and file keys, which members re-wrap.
    let group = alice.create_group("Ops").await;
    let general = alice.general_channel_id(&group).await;
    alice.invite(&group, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.poll().await;

    let mark = crate::harness::ds_request_mark();
    let (host, _) = pair_new_bot(&alice, &group, "Ack").await;
    let device = host.device_id().to_string();
    let inst = asleep(&host, Arc::new(Ack)).await;
    inst.run_job(JobInput::Wake).await.expect("seed");

    alice.send_channel_message(&general, "one").await;
    inst.run_job(JobInput::Wake).await.expect("job after a message");
    // Another member's commit, and a removal that rotates the file keys.
    alice.remove_member(&group, &bob_p.id).await;
    alice.send_channel_message(&general, "two").await;
    let r = inst.run_job(JobInput::Wake).await.expect("job after the removal");
    assert!(r.triggers.iter().all(|t| t.result.is_ok()), "{:?}", r.triggers);

    let paths = crate::harness::ds_requests_since(mark, &device);
    assert!(!paths.is_empty());
    let refused: Vec<&String> =
        paths.iter().filter(|p| pollis_delivery::bot_policy::bot_may_call(p).is_none()).collect();
    assert!(refused.is_empty(), "the allow-list refuses {refused:?} (all calls: {paths:?})");
    let distinct: std::collections::BTreeSet<&String> = paths.iter().collect();
    eprintln!("[bot-runtime] a bot host's calls: {distinct:?}");
}
