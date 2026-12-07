//! #2004: a sandboxed App as the installation's handler, through the job loop
//! (fake core; the real core is in the flows harness, `bot_runtime.rs`).

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use common::*;
use pollis_app_manifest::{ActionKind, AdminGrants, ChannelGrant, EventKind};
use pollis_bot::action::Action;
use pollis_bot::app_handler::AppHandler;
use pollis_bot::core::StateWrite;
use pollis_bot::handler::{Handler, HandlerContext, HandlerError, HandlerOutput};
use pollis_bot::job::{Installation, JobInput, TriggerOutcome, STATE_CONFLICT_ATTEMPTS};
use pollis_bot::trigger::Trigger;

const MANIFEST: &[u8] = br##"{
    "name": "counter", "version": "0.1.0",
    "triggers": ["messages"],
    "read": { "channels": ["#alerts"] },
    "actions": ["post", "reply"],
    "state": { "quota": 4096 }
}"##;

fn grants() -> AdminGrants {
    AdminGrants {
        channels: vec![ChannelGrant {
            id: CHANNEL.into(),
            name: "alerts".into(),
        }],
        events: [EventKind::Created].into(),
        actions: [ActionKind::Post, ActionKind::Reply].into(),
        ..Default::default()
    }
}

fn app() -> Arc<dyn Handler> {
    let wasm = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pollis-app-host/fixtures/test-app.wasm"
    ))
    .unwrap();
    Arc::new(AppHandler::new(wasm, MANIFEST, grants()).unwrap())
}

fn texts(ds: &FakeDs) -> Vec<String> {
    ds.posts().into_iter().map(|(_, _, t)| t).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_runs_in_the_job_loop_and_two_hosts_share_its_state() {
    let ds = Arc::new(FakeDs::default());
    let host1 = Installation::new(FakeCore::new("host-1", ds.clone()), app());
    let host2 = Installation::new(FakeCore::new("host-2", ds.clone()), app());

    ds.deliver(
        "01MSG1",
        "alice",
        &format!("incr n; post-kv {CHANNEL} n; ack thanks"),
    );
    let r = host1.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(
        r.triggers[0].result,
        Ok(TriggerOutcome::Applied {
            posted: 2,
            refused: vec![]
        })
    );
    // Host 2 handles the same message too, and loses the claim.
    let r = host2.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::ClaimedElsewhere));

    // Host 2 alone reads what host 1 wrote.
    ds.deliver("01MSG2", "alice", &format!("incr n; post-kv {CHANNEL} n"));
    host2.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(
        texts(&ds),
        vec![
            "kv n=1".to_string(),
            "reply to 01MSG1: thanks".into(),
            "kv n=2".into()
        ]
    );
    assert_eq!(ds.state.lock().unwrap().get("n").map(|(v, _)| *v), Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_outside_the_apps_grants_runs_nothing() {
    let ds = Arc::new(FakeDs::default());
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), app());
    // The bot's own message is never a trigger; an ungranted channel is not delivered.
    ds.log
        .lock()
        .unwrap()
        .push(pollis_bot::trigger::IncomingMessage {
            envelope_id: "01ELSEWHERE".into(),
            channel_id: "01VOICE".into(),
            sender_id: "alice".into(),
            text: Some(format!("post {CHANNEL} leak")),
            reply_to_id: None,
            thread_id: None,
            sent_at: String::new(),
        });
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::NoActions));
    assert!(ds.posts().is_empty());
    assert!(ds.claims.lock().unwrap().is_empty(), "nothing to claim");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trapped_app_applies_nothing_and_writes_no_state() {
    let ds = Arc::new(FakeDs::default());
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), app());
    ds.deliver(
        "01MSG1",
        "alice",
        &format!("incr n; post {CHANNEL} queued; trap"),
    );
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert!(
        matches!(
            r.triggers[0].result,
            Ok(TriggerOutcome::HandlerFailed { .. })
        ),
        "{:?}",
        r.triggers
    );
    assert!(ds.posts().is_empty());
    assert!(ds.state.lock().unwrap().is_empty());
}

/// Reads `n` like an App would, then (first run only) lets another host move it
/// before the commit.
struct Racy {
    ds: Arc<FakeDs>,
    runs: AtomicUsize,
}

#[async_trait]
impl Handler for Racy {
    fn kind(&self) -> &'static str {
        "racy"
    }

    async fn handle(&self, _: &Trigger) -> Result<Vec<Action>, HandlerError> {
        unreachable!()
    }

    async fn handle_job(
        &self,
        _: &Trigger,
        ctx: &HandlerContext,
    ) -> Result<HandlerOutput, HandlerError> {
        let run = self.runs.fetch_add(1, Ordering::SeqCst);
        let (read, _) = ctx
            .core
            .state_read("n")
            .await
            .map_err(|e| HandlerError(e.0))?;
        if run == 0 {
            self.ds
                .state
                .lock()
                .unwrap()
                .insert("n".into(), (read.version + 1, b"moved".to_vec()));
        }
        Ok(HandlerOutput {
            actions: vec![Action::Post {
                channel: CHANNEL.into(),
                text: format!("run {run}"),
            }],
            state: vec![StateWrite {
                key: "n".into(),
                expected_version: read.version,
                value: Some(b"mine".to_vec()),
            }],
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_conflict_reruns_the_handler_on_the_new_state() {
    let ds = Arc::new(FakeDs::default());
    let racy = Arc::new(Racy {
        ds: ds.clone(),
        runs: AtomicUsize::new(0),
    });
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), racy.clone());
    ds.deliver("01MSG1", "alice", "go");
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(
        r.triggers[0].result,
        Ok(TriggerOutcome::Applied {
            posted: 1,
            refused: vec![]
        })
    );
    assert_eq!(racy.runs.load(Ordering::SeqCst), 2);
    // Only the second run's action was applied, on top of the moved value.
    assert_eq!(texts(&ds), vec!["run 1".to_string()]);
    assert_eq!(
        ds.state.lock().unwrap().get("n").cloned(),
        Some((2, b"mine".to_vec()))
    );
    const { assert!(STATE_CONFLICT_ATTEMPTS >= 2) };
}

fn roster(ds: &FakeDs) {
    *ds.members.lock().unwrap() = vec![
        pollis_bot::core::Member { user_id: "alice".into(), username: Some("alice".into()), is_bot: false },
        pollis_bot::core::Member { user_id: "helper".into(), username: Some("helper_bot".into()), is_bot: true },
        pollis_bot::core::Member { user_id: BOT.into(), username: Some("counter_bot".into()), is_bot: true },
    ];
}

#[tokio::test(flavor = "multi_thread")]
async fn the_app_sees_authors_from_the_roster() {
    let ds = Arc::new(FakeDs::default());
    roster(&ds);
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), app());
    ds.deliver("01MSG1", "alice", &format!("post-author {CHANNEL}"));
    ds.deliver("01MSG2", "helper", &format!("post-author {CHANNEL}"));
    ds.deliver("01MSG3", "gone", &format!("post-author {CHANNEL}"));
    host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(
        texts(&ds),
        vec!["author alice bot=false".to_string(), "author helper_bot bot=true".into(), "author gone bot=false".into()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mention_of_the_bot_reaches_on_mention_only_when_the_app_takes_mentions() {
    let mentions_only = br##"{
        "name": "pager", "version": "0.1.0",
        "triggers": ["mentions"],
        "read": { "channels": ["#alerts"] },
        "actions": ["post"]
    }"##;
    let wasm = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-app-host/fixtures/test-app.wasm")).unwrap();
    let mut post_only = grants();
    post_only.actions = [ActionKind::Post].into();
    let handler: Arc<dyn Handler> = Arc::new(AppHandler::new(wasm, mentions_only, post_only).unwrap());
    let ds = Arc::new(FakeDs::default());
    roster(&ds);
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), handler);
    ds.deliver("01MSG1", "alice", &format!("post {CHANNEL} plain"));
    ds.deliver("01MSG2", "alice", &format!("post {CHANNEL} everyone; @all"));
    ds.deliver("01MSG3", "alice", &format!("post {CHANNEL} paged; @Counter_bot"));
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::NoActions), "a plain message is not a mention");
    assert_eq!(r.triggers[1].result, Ok(TriggerOutcome::NoActions), "@all is not a mention of the bot");
    assert_eq!(texts(&ds), vec!["paged".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_apps_webhook_receives_the_raw_request() {
    let hooks = br##"{
        "name": "hooks", "version": "0.1.0",
        "triggers": ["webhook"],
        "read": { "channels": ["#alerts"] },
        "actions": ["post"]
    }"##;
    let wasm = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-app-host/fixtures/test-app.wasm")).unwrap();
    let mut post_only = grants();
    post_only.actions = [ActionKind::Post].into();
    let handler: Arc<dyn Handler> = Arc::new(AppHandler::new(wasm, hooks, post_only).unwrap());
    let ds = Arc::new(FakeDs::default());
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), handler);
    // The fixture runs its webhook body as a script: plain text.
    let call = pollis_bot::trigger::WebhookCall {
        delivery_id: "d-1".into(),
        content_type: Some("text/plain".into()),
        headers: vec![("x-github-event".into(), "push".into())],
        body: format!("post {CHANNEL} from the hook").into_bytes(),
    };
    let r = host.run_job(JobInput::Webhook(call)).await.unwrap();
    assert_eq!(r.webhook().unwrap().result, Ok(TriggerOutcome::Applied { posted: 1, refused: vec![] }));
    assert_eq!(texts(&ds), vec!["from the hook".to_string()]);
}

// ------------------------------------------------------------- #2018 commands

/// The fixture App's `on-command` runs the command's arguments as its script,
/// so `/ticket post <channel> filed` posts "filed" only if the arguments
/// reached `on-command`.
fn commands_app() -> Arc<dyn Handler> {
    let manifest = br##"{
        "name": "tickets", "version": "0.1.0",
        "triggers": ["commands", "requests"],
        "read": { "channels": ["#alerts"] },
        "actions": ["post"],
        "commands": [
            { "name": "ticket", "description": "File a ticket", "arg_hint": "<title>" },
            { "name": "forget-me", "description": "Ask for your data", "request": true }
        ]
    }"##;
    let wasm = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-app-host/fixtures/test-app.wasm")).unwrap();
    let mut post_only = grants();
    post_only.actions = [ActionKind::Post].into();
    Arc::new(AppHandler::new(wasm, manifest, post_only).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_command_reaches_on_command_with_its_arguments() {
    let ds = Arc::new(FakeDs::default());
    roster(&ds);
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), commands_app());
    ds.deliver("01MSG1", "alice", &format!("/ticket post {CHANNEL} filed"));
    ds.deliver("01MSG2", "alice", &format!("/Ticket @counter_bot post {CHANNEL} targeted"));
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 1, refused: vec![] }));
    assert_eq!(texts(&ds), vec!["filed".to_string(), "targeted".into()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_the_app_did_not_declare_or_aimed_at_another_bot_runs_nothing() {
    let ds = Arc::new(FakeDs::default());
    roster(&ds);
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), commands_app());
    // Undeclared; another bot's (the duplicate-name case); a request command
    // typed into the channel; a plain message; a command-looking mid-text slash.
    ds.deliver("01MSG1", "alice", &format!("/deploy post {CHANNEL} undeclared"));
    ds.deliver("01MSG2", "alice", &format!("/ticket @helper_bot post {CHANNEL} not-mine"));
    ds.deliver("01MSG3", "alice", &format!("/forget-me post {CHANNEL} request"));
    ds.deliver("01MSG4", "alice", &format!("post {CHANNEL} plain"));
    ds.deliver("01MSG5", "alice", &format!("please /ticket post {CHANNEL} inline"));
    let r = host.run_job(JobInput::Wake).await.unwrap();
    for t in &r.triggers {
        assert_eq!(t.result, Ok(TriggerOutcome::NoActions), "{t:?}");
    }
    assert!(ds.posts().is_empty(), "{:?}", ds.posts());
    assert!(ds.claims.lock().unwrap().is_empty(), "nothing to claim");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_in_a_channel_the_app_is_not_granted_runs_nothing() {
    let ds = Arc::new(FakeDs::default());
    roster(&ds);
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), commands_app());
    ds.log.lock().unwrap().push(pollis_bot::trigger::IncomingMessage {
        envelope_id: "01ELSEWHERE".into(),
        channel_id: "01RANDOM".into(),
        sender_id: "alice".into(),
        text: Some(format!("/ticket post {CHANNEL} leak")),
        reply_to_id: None,
        thread_id: None,
        sent_at: String::new(),
    });
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::NoActions));
    assert!(ds.posts().is_empty());
}

// ---------------------------------------------------------------- schedules

const TICKER: &[u8] = br##"{
    "name": "ticker", "version": "0.1.0",
    "triggers": ["schedule"],
    "schedules": [{ "name": "incr-ticks", "every": 60 }],
    "state": { "quota": 4096 }
}"##;

fn ticker() -> Arc<dyn Handler> {
    let wasm = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-app-host/fixtures/test-app.wasm")).unwrap();
    Arc::new(AppHandler::new(wasm, TICKER, grants_without_channels()).unwrap())
}

fn grants_without_channels() -> AdminGrants {
    AdminGrants { events: [EventKind::Created].into(), ..Default::default() }
}

#[test]
fn due_slots_seed_at_first_sight_and_run_at_most_the_newest_missed() {
    use pollis_bot::job::{due_slots, DueSlots, MAX_MISSED_SLOTS};
    let spec = pollis_app_manifest::ScheduleSpec { name: "s".into(), every: 60, offset: 0 };
    assert_eq!(due_slots(&spec, None, 6_030), DueSlots { seed: Some(6_000), ..Default::default() });
    assert_eq!(due_slots(&spec, Some(6_000), 6_059), DueSlots::default());
    assert_eq!(due_slots(&spec, Some(5_940), 6_000), DueSlots { run: vec![6_000], ..Default::default() });
    let late = due_slots(&spec, Some(5_400), 6_010);
    assert_eq!(late.run, vec![5_880, 5_940, 6_000]);
    assert_eq!(late.skipped, 10 - MAX_MISSED_SLOTS as u64);
}

#[tokio::test(flavor = "multi_thread")]
async fn missed_slots_run_once_across_hosts_when_a_host_wakes() {
    let ds = Arc::new(FakeDs::default());
    let core1 = FakeCore::new("host-1", ds.clone());
    let core2 = FakeCore::new("host-2", ds.clone());
    let host1 = Installation::new(core1.clone(), ticker());
    let host2 = Installation::new(core2.clone(), ticker());
    // First sight: each host starts its cursor at the current slot, runs nothing.
    host1.run_job(JobInput::Wake).await.unwrap();
    host2.run_job(JobInput::Wake).await.unwrap();
    assert!(ds.state.lock().unwrap().is_empty());
    let seeded = *core1.schedule_cursors.lock().unwrap().get("incr-ticks").unwrap();

    // Both hosts slept through five slots.
    for core in [&core1, &core2] {
        core.schedule_cursors.lock().unwrap().insert("incr-ticks".into(), seeded - 5 * 60);
    }
    let (r1, r2) = tokio::join!(host1.run_job(JobInput::Wake), host2.run_job(JobInput::Wake));
    let (r1, r2) = (r1.unwrap(), r2.unwrap());
    // Each ran the newest three (keys `slot:incr-ticks@<time>`), skipped two,
    // and the claim let exactly one host apply each slot.
    for r in [&r1, &r2] {
        assert_eq!(r.triggers.len(), 3, "{:?}", r.triggers);
        assert!(r.triggers.iter().all(|t| t.key.as_str().starts_with("slot:incr-ticks@")));
        // Two, or more if a slot boundary passed during the test.
        assert!(r.skipped_slots >= 2, "{}", r.skipped_slots);
    }
    assert_eq!(ds.state.lock().unwrap().get("ticks").map(|(_, v)| v.clone()), Some(b"3".to_vec()));
    assert!(*core1.schedule_cursors.lock().unwrap().get("incr-ticks").unwrap() >= seeded);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_slot_is_the_one_timer_the_runtime_sets() {
    let host = Installation::new(FakeCore::new("host-1", Arc::new(FakeDs::default())), ticker());
    assert_eq!(host.next_slot(6_000), Some(6_060));
    assert_eq!(host.next_slot(6_059), Some(6_060));
    let plain = Installation::new(FakeCore::new("host-1", Arc::new(FakeDs::default())), Arc::new(PostHandler));
    assert_eq!(plain.next_slot(6_000), None, "no schedules, no timer");
}

// ---------------------------------------------------------------------------
// #1180: forwarded messages. `post-forwarded` posts with its origin under a
// deterministic id; `edit-forwarded` / `delete-forwarded` resolve the source
// message through the bot's own store, and one not found is a final refusal.
// ---------------------------------------------------------------------------

const FORWARD_MANIFEST: &[u8] = br##"{
    "name": "bridge", "version": "0.1.0",
    "triggers": ["messages"],
    "read": { "channels": ["#alerts"] },
    "actions": ["post", "edit_own", "delete_own"]
}"##;

fn forwarder() -> Arc<dyn Handler> {
    let wasm = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pollis-app-host/fixtures/test-app.wasm"
    ))
    .unwrap();
    let grants = AdminGrants {
        channels: vec![ChannelGrant {
            id: CHANNEL.into(),
            name: "alerts".into(),
        }],
        events: [EventKind::Created].into(),
        actions: [ActionKind::Post, ActionKind::EditOwn, ActionKind::DeleteOwn].into(),
        ..Default::default()
    };
    Arc::new(AppHandler::new(wasm, FORWARD_MANIFEST, grants).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forward_posts_with_its_origin_and_edits_and_deletes_find_it_by_source_id() {
    let ds = Arc::new(FakeDs::default());
    let host = Installation::new(FakeCore::new("host-1", ds.clone()), forwarder());

    ds.deliver(
        "01MSG1",
        "alice",
        "fwd #alerts 1001,80351110224678912,Ash,-,hello from discord; \
         fwd alerts 1002,80351110224678912,Ash,1001,a reply",
    );
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 2, refused: vec![] }));
    let forwards = ds.forwards.lock().unwrap().clone();
    assert_eq!(forwards.len(), 2);
    let (first_id, channel, text, origin) = &forwards[0];
    assert_eq!((channel.as_str(), text.as_str()), (CHANNEL, "hello from discord"));
    assert_eq!((origin.author_name.as_str(), origin.message_id.as_str()), ("Ash", "1001"));
    assert_eq!(forwards[1].3.reply_to.as_deref(), Some("1001"));
    // #2432: the id comes from the source message, not from the trigger that forwarded it.
    assert_eq!(first_id, &pollis_core::commands::messages::forwarded_message_id(BOT, CHANNEL, origin));
    assert!(ulid::Ulid::from_string(first_id).is_ok(), "{first_id}");

    // The same source messages forwarded again from another trigger (a second pull
    // that sees them, a re-run slot) answer the earlier delivery: nothing posts twice.
    ds.deliver(
        "01MSG1B",
        "alice",
        "fwd #alerts 1001,80351110224678912,Ash,-,hello from discord; \
         fwd alerts 1002,80351110224678912,Ash,1001,a reply",
    );
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 2, refused: vec![] }));
    assert_eq!(*ds.forwards.lock().unwrap(), forwards, "forwarded twice");

    ds.deliver("01MSG2", "alice", &format!("fwd-edit {CHANNEL} 1001 hello, edited; fwd-del {CHANNEL} 1002"));
    let r = host.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(r.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 2, refused: vec![] }));
    assert_eq!(*ds.edits.lock().unwrap(), vec![(first_id.clone(), "hello, edited".to_string())]);
    assert_eq!(*ds.deletes.lock().unwrap(), vec![forwards[1].0.clone()]);

    // Deleted already, or never forwarded: refused, and nothing is retried.
    ds.deliver("01MSG3", "alice", &format!("fwd-del {CHANNEL} 1002; fwd-edit {CHANNEL} 9999 nope"));
    let r = host.run_job(JobInput::Wake).await.unwrap();
    let Ok(TriggerOutcome::Applied { posted, refused }) = &r.triggers[0].result else {
        panic!("{:?}", r.triggers[0].result);
    };
    assert_eq!(*posted, 0);
    assert_eq!(
        refused.iter().map(ToString::to_string).collect::<Vec<_>>(),
        vec![
            format!("`delete-forwarded` of `1002` in `{CHANNEL}` refused: this bot forwarded no such message (or it was deleted)"),
            format!("`edit-forwarded` of `9999` in `{CHANNEL}` refused: this bot forwarded no such message (or it was deleted)"),
        ]
    );
    assert_eq!(ds.deletes.lock().unwrap().len(), 1);
    assert_eq!(ds.edits.lock().unwrap().len(), 1);
}
