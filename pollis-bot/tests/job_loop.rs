//! The job loop against a fake core: lock exclusivity, handler errors, grant
//! refusals, lost claims, retries. Several "hosts" of one bot share a fake DS
//! (claims + posts), as real hosts share the Delivery Service.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use common::{hook_call, CursorHandler, EchoHandler, FailingHandler, FakeCore, FakeDs, MixedHandler, PostHandler, BOT, CHANNEL};
use pollis_bot::action::Refusal;
use pollis_bot::job::{action_message_id, Installation, JobError, JobInput, TriggerOutcome};
use pollis_bot::trigger::{IncomingMessage, Trigger};

fn hook(delivery: &str, channel: &str, text: &str) -> JobInput {
    JobInput::Webhook(hook_call(delivery, channel, text))
}

fn webhook_outcome(report: &pollis_bot::job::JobReport) -> TriggerOutcome {
    report.webhook().expect("webhook trigger").result.clone().expect("no transient error")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_job_per_installation_at_a_time() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::slow("01HOSTA", ds.clone());
    let inst = Arc::new(Installation::new(core.clone(), Arc::new(PostHandler)));
    let mut jobs = Vec::new();
    for i in 0..6 {
        let inst = inst.clone();
        jobs.push(tokio::spawn(async move { inst.run_job(hook(&format!("d{i}"), "alerts", "x")).await }));
    }
    for job in jobs {
        job.await.unwrap().unwrap();
    }
    assert_eq!(core.max_active.load(Ordering::SeqCst), 1, "two jobs of one installation overlapped");
    assert_eq!(ds.posts().len(), 6);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn different_installations_do_not_wait_on_each_other() {
    let ds = Arc::new(FakeDs::default());
    let a = FakeCore::slow("01HOSTA", ds.clone());
    let b = FakeCore::slow("01HOSTB", ds.clone());
    let ia = Installation::new(a.clone(), Arc::new(PostHandler));
    let ib = Installation::new(b.clone(), Arc::new(PostHandler));
    let start = std::time::Instant::now();
    let (ra, rb) = tokio::join!(ia.run_job(JobInput::Wake), ib.run_job(JobInput::Wake));
    ra.unwrap();
    rb.unwrap();
    // Each catch-up sleeps 20ms; serialised they would take 40ms.
    assert!(start.elapsed() < Duration::from_millis(38), "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_webhook_posts_once_through_the_claim() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(PostHandler));
    let report = inst.run_job(hook("d1", "#alerts", "disk full")).await.unwrap();
    assert_eq!(webhook_outcome(&report), TriggerOutcome::Applied { posted: 1, refused: vec![] });
    let posts = ds.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!((posts[0].1.as_str(), posts[0].2.as_str()), (CHANNEL, "disk full"));
}

#[tokio::test]
async fn a_handler_error_discards_every_action_and_claims_nothing() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(FailingHandler));
    let report = inst.run_job(hook("d1", "alerts", "x")).await.unwrap();
    assert_eq!(webhook_outcome(&report), TriggerOutcome::HandlerFailed { error: "boom".into() });
    assert!(ds.posts().is_empty());
    assert_eq!(core.claim_calls.load(Ordering::SeqCst), 0);
}

/// #2557: one channel kind. A former voice channel is an ordinary channel of the group, so a bot
/// posts there like anywhere else in its group.
#[tokio::test]
async fn a_former_voice_channel_takes_posts() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let alerts = Installation::new(core, Arc::new(PostHandler));
    let report = alerts.run_job(hook("d2", "standup", "hello")).await.unwrap();
    assert!(matches!(webhook_outcome(&report), TriggerOutcome::Applied { posted: 1, .. }), "{report:?}");
    let posts = ds.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1, "01VOICE");
}

#[tokio::test]
async fn an_action_outside_the_grants_is_refused_and_never_applied() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());

    let alerts = Installation::new(core.clone(), Arc::new(PostHandler));
    let report = alerts.run_job(hook("d1", "01OTHERGROUPCHANNEL", "leak")).await.unwrap();
    assert_eq!(
        webhook_outcome(&report),
        TriggerOutcome::Applied {
            posted: 0,
            refused: vec![Refusal::ChannelNotGranted { channel: "01OTHERGROUPCHANNEL".into() }],
        }
    );
    assert!(ds.posts().is_empty());

    // Refusing one action does not take the granted one with it.
    let mixed = Installation::new(core.clone(), Arc::new(MixedHandler));
    let report = mixed.run_job(hook("d3", "", "")).await.unwrap();
    assert!(matches!(webhook_outcome(&report), TriggerOutcome::Applied { posted: 1, ref refused } if refused.len() == 1));
    let posts = ds.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].2, "ok");
}

#[tokio::test]
async fn two_hosts_handling_the_same_message_post_exactly_once() {
    let ds = Arc::new(FakeDs::default());
    let a = Installation::new(FakeCore::new("01HOSTA", ds.clone()), Arc::new(EchoHandler));
    let b = Installation::new(FakeCore::new("01HOSTB", ds.clone()), Arc::new(EchoHandler));
    ds.deliver("01MSG1", "01ALICE", "hi");

    let (ra, rb) = tokio::join!(a.run_job(JobInput::Wake), b.run_job(JobInput::Wake));
    let outcomes: Vec<TriggerOutcome> = [ra.unwrap(), rb.unwrap()]
        .iter()
        .flat_map(|r| r.triggers.iter().map(|t| t.result.clone().unwrap()))
        .collect();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes.iter().filter(|o| **o == TriggerOutcome::ClaimedElsewhere).count(), 1);
    assert_eq!(ds.posts().len(), 1, "exactly one host may post");

    // Both hosts moved past the message: neither handles it again.
    for inst in [&a, &b] {
        assert!(inst.run_job(JobInput::Wake).await.unwrap().triggers.is_empty());
    }
}

#[tokio::test]
async fn the_bots_own_messages_are_not_triggers() {
    let ds = Arc::new(FakeDs::default());
    let inst = Installation::new(FakeCore::new("01HOSTA", ds.clone()), Arc::new(EchoHandler));
    ds.deliver("01MSG1", BOT, "my own post");
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert!(report.triggers.is_empty());
    assert!(ds.posts().is_empty());
}

#[tokio::test]
async fn a_transient_claim_failure_is_retried_on_the_next_wake_without_skipping() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(EchoHandler));
    ds.deliver("01MSG1", "01ALICE", "one");
    ds.deliver("01MSG2", "01ALICE", "two");

    core.fail_claim.store(true, Ordering::SeqCst);
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    // Stopped at the first message; the second was not attempted out of order.
    assert_eq!(report.triggers.len(), 1);
    assert!(matches!(report.triggers[0].result, Err(JobError::Claim(_))));
    assert!(ds.posts().is_empty());

    core.fail_claim.store(false, Ordering::SeqCst);
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(report.triggers.len(), 2);
    let texts: Vec<String> = ds.posts().into_iter().map(|p| p.2).collect();
    assert_eq!(texts, ["echo: one", "echo: two"]);
}

#[tokio::test]
async fn a_send_that_failed_after_winning_the_claim_is_retried_under_the_same_id() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(EchoHandler));
    ds.deliver("01MSG1", "01ALICE", "hi");

    core.fail_post.store(true, Ordering::SeqCst);
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert!(matches!(report.triggers[0].result, Err(JobError::Post(_))));

    core.fail_post.store(false, Ordering::SeqCst);
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    // The winner's retry wins the claim again.
    assert_eq!(report.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 1, refused: vec![] }));
    // A third run (say after a crash before the cursor moved) changes nothing.
    *core.cursor.lock().unwrap() = 0;
    inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(ds.posts().len(), 1);
}

/// #2442: one failed send must not cost the rest of the job's posts. The App's state is
/// committed before anything is sent, so the re-run asks for nothing; every post has to be
/// applied in the first run, the failed one going out from the outbox at the next job.
#[tokio::test]
async fn a_failed_send_does_not_stop_the_rest_of_the_jobs_posts() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(CursorHandler));
    ds.deliver("01MSG1", "01ALICE", "go");

    *core.fail_post_text.lock().unwrap() = Some("post 3".into());
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert!(matches!(report.triggers[0].result, Err(JobError::Post(_))));
    let mut texts: Vec<String> = ds.posts().into_iter().map(|p| p.2).collect();
    assert_eq!(texts, ["post 1", "post 2", "post 4", "post 5"]);

    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(report.triggers[0].result, Ok(TriggerOutcome::NoActions));
    texts = ds.posts().into_iter().map(|p| p.2).collect();
    texts.sort();
    assert_eq!(texts, ["post 1", "post 2", "post 3", "post 4", "post 5"]);
}

/// #2462: an App that forwards three Discord messages, the second with a file, and commits a
/// cursor; once the cursor moved it forwards nothing more, except that `again` forwards the
/// second message, file and all, once more (as a re-run of a pull that saw it again would).
struct ForwardFilesHandler;

fn discord_origin(id: &str) -> pollis_app_manifest::MessageOrigin {
    pollis_app_manifest::MessageOrigin {
        source: "discord".into(),
        author_id: "80351110224678912".into(),
        author_name: "Ash".into(),
        author_username: None,
        author_is_bot: false,
        message_id: id.into(),
        sent_at: 1_764_000_000_000,
        edited_at: None,
        reply_to: None,
        thread_parent: None,
        reactions: Vec::new(),
    }
}

fn forward(channel: &str, id: &str, files: &[&str]) -> pollis_bot::action::Action {
    pollis_bot::action::Action::Forward {
        channel: channel.into(),
        text: if files.is_empty() { format!("message {id}") } else { String::new() },
        origin: discord_origin(id),
        files: files
            .iter()
            .map(|name| pollis_bot::action::FileUpload {
                name: (*name).into(),
                mime_type: "image/png".into(),
                bytes: Arc::new(vec![7; 16]),
            })
            .collect(),
    }
}

#[async_trait::async_trait]
impl pollis_bot::handler::Handler for ForwardFilesHandler {
    fn kind(&self) -> &'static str {
        "forward-files"
    }

    async fn handle(&self, _trigger: &Trigger) -> Result<Vec<pollis_bot::action::Action>, pollis_bot::handler::HandlerError> {
        Ok(Vec::new())
    }

    async fn handle_job(
        &self,
        trigger: &Trigger,
        ctx: &pollis_bot::handler::HandlerContext,
    ) -> Result<pollis_bot::handler::HandlerOutput, pollis_bot::handler::HandlerError> {
        let Trigger::Message(m) = trigger else {
            return Ok(Default::default());
        };
        if m.text.as_deref() == Some("again") {
            return Ok(pollis_bot::handler::HandlerOutput {
                actions: vec![forward(&m.channel_id, "1002", &["cat.png"])],
                state: Vec::new(),
            });
        }
        let read = ctx.core.state_read("cursor").await.map_err(|e| pollis_bot::handler::HandlerError(e.0))?;
        if read.0.version > 0 {
            return Ok(Default::default());
        }
        Ok(pollis_bot::handler::HandlerOutput {
            actions: vec![
                forward(&m.channel_id, "1001", &[]),
                forward(&m.channel_id, "1002", &["cat.png"]),
                forward(&m.channel_id, "1003", &[]),
            ],
            state: vec![pollis_bot::core::StateWrite {
                key: "cursor".into(),
                expected_version: 0,
                value: Some(b"1003".to_vec()),
            }],
        })
    }
}

/// #2462: a forward whose file fails to upload is neither lost nor posted twice. The App's
/// cursor is committed before anything is sent, so its re-run asks for nothing: the other
/// forwards go out in the same job, the failed one stays stored (files and all) and goes out
/// when the next job opens the store, and forwarding the same Discord message again is the
/// same message.
#[tokio::test]
async fn a_failed_file_upload_neither_loses_nor_duplicates_the_forward() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(ForwardFilesHandler));
    ds.deliver("01MSG1", "01ALICE", "go");
    core.fail_upload_once.store(true, Ordering::SeqCst);

    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert!(matches!(&report.triggers[0].result, Err(JobError::Post(e)) if e.0.contains("R2 PUT")), "{:?}", report.triggers);
    let sources = |ds: &FakeDs| -> Vec<String> {
        let mut ids: Vec<String> = ds.forwards.lock().unwrap().iter().map(|f| f.3.message_id.clone()).collect();
        ids.sort();
        ids
    };
    assert_eq!(sources(&ds), ["1001", "1003"], "the other forwards were not held up");
    assert_eq!(core.unsent_forwards.lock().unwrap().len(), 1, "the failed forward is kept");

    // The next job flushes it, with its file; the App itself asks for nothing again.
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(report.triggers[0].result, Ok(TriggerOutcome::NoActions));
    assert_eq!(sources(&ds), ["1001", "1002", "1003"]);
    let forwards = ds.forwards.lock().unwrap().clone();
    let with_file = forwards.iter().find(|f| f.3.message_id == "1002").unwrap();
    assert_eq!(ds.forward_files.lock().unwrap()[&with_file.0], ["cat.png"]);
    assert_eq!(
        with_file.0,
        pollis_core::commands::messages::forwarded_message_id(BOT, CHANNEL, &discord_origin("1002"))
    );

    // Forwarded again from another trigger: the same message, not a second one.
    ds.deliver("01MSG2", "01ALICE", "again");
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(report.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 1, refused: vec![] }));
    assert_eq!(sources(&ds), ["1001", "1002", "1003"]);
}

/// #2394: the DS refusing a post as outside the approved grant (say an admin
/// narrowed it after this job checked it) is final: reported with the DS's
/// reason, never retried, and the messages behind it still run.
#[tokio::test]
async fn a_server_grant_refusal_is_final_and_does_not_hold_up_later_messages() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(EchoHandler));
    ds.refused_channels.lock().unwrap().push(CHANNEL.into());
    ds.deliver("01MSG1", "01ALICE", "one");
    ds.deliver("01MSG2", "01ALICE", "two");

    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(report.triggers.len(), 2, "the refusal did not stop the job at the first message");
    for t in &report.triggers {
        match &t.result {
            Ok(TriggerOutcome::Applied { posted: 0, refused }) => {
                assert!(
                    matches!(&refused[..], [Refusal::ServerRefused { action: "post", channel, why }]
                        if channel == CHANNEL && why.contains("not granted")),
                    "{refused:?}"
                );
                assert!(refused[0].to_string().contains("not retried"));
            }
            other => panic!("expected a final refusal, got {other:?}"),
        }
    }
    assert!(ds.posts().is_empty());

    // Final: the next job neither retries them nor posts anything.
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert!(report.triggers.is_empty(), "{:?}", report.triggers);

    // A message after the grant is restored is handled as usual.
    ds.refused_channels.lock().unwrap().clear();
    ds.deliver("01MSG3", "01ALICE", "three");
    let report = inst.run_job(JobInput::Wake).await.unwrap();
    assert_eq!(report.triggers[0].result, Ok(TriggerOutcome::Applied { posted: 1, refused: vec![] }));
    assert_eq!(ds.posts().len(), 1);
}

#[tokio::test]
async fn wake_ups_fold_into_a_queued_job() {
    let ds = Arc::new(FakeDs::default());
    let inst = Installation::new(FakeCore::new("01HOSTA", ds), Arc::new(PostHandler));
    assert!(inst.queue_wake());
    assert!(!inst.queue_wake(), "a second wake-up before the job starts must not queue another");
    inst.run_job(JobInput::Wake).await.unwrap();
    assert!(inst.queue_wake(), "once the job has started catching up, a new wake-up needs a new job");
}

#[test]
fn a_triggers_message_ids_are_stable_valid_ulids() {
    let t = Trigger::Message(IncomingMessage {
        envelope_id: ulid::Ulid::new().to_string(),
        channel_id: CHANNEL.into(),
        sender_id: "u".into(),
        text: None,
        reply_to_id: None,
        thread_id: None,
        sent_at: String::new(),
    });
    let a = action_message_id(BOT, &t, 0);
    assert_eq!(a, action_message_id(BOT, &t, 0));
    assert_ne!(a, action_message_id(BOT, &t, 1));
    assert_ne!(a, action_message_id("01OTHERBOT", &t, 0));
    assert!(ulid::Ulid::from_string(&a).is_ok());
}

#[tokio::test]
async fn the_store_is_open_only_during_a_job_and_sealed_on_every_path() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    let inst = Installation::new(core.clone(), Arc::new(EchoHandler));
    ds.deliver("01MSG1", "01ALICE", "hi");

    // A transient failure mid-job still seals.
    core.fail_claim.store(true, Ordering::SeqCst);
    inst.run_job(JobInput::Wake).await.unwrap();
    assert!(!core.open.load(Ordering::SeqCst));
    core.fail_claim.store(false, Ordering::SeqCst);

    // A handler failure seals too.
    let failing = Installation::new(core.clone(), Arc::new(FailingHandler));
    failing.run_job(JobInput::Wake).await.unwrap();
    assert!(!core.open.load(Ordering::SeqCst));

    inst.run_job(hook("d1", "alerts", "x")).await.unwrap();
    assert!(!core.open.load(Ordering::SeqCst));
    assert_eq!(core.opens.load(Ordering::SeqCst), 3);
    assert_eq!(core.closes.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_store_that_will_not_open_runs_nothing() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    core.fail_open.store(true, Ordering::SeqCst);
    let inst = Installation::new(core.clone(), Arc::new(PostHandler));
    let err = inst.run_job(hook("d1", "alerts", "x")).await.unwrap_err();
    assert!(matches!(err, JobError::Open(_)), "{err:?}");
    assert!(err.fix().contains("forget"));
    assert!(ds.posts().is_empty());
    assert_eq!(core.claim_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_approvals_job_checks_approvals_then_catches_up() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    *core.approvals_retry_at.lock().unwrap() = Some(1_900_000_000);
    let inst = Installation::new(core.clone(), Arc::new(EchoHandler));
    ds.deliver("01MSG1", "01ALICE", "hi");
    let report = inst.run_job(JobInput::Approvals { wrap_now: false }).await.unwrap();
    assert_eq!(report.approvals_retry_at, Some(1_900_000_000));
    assert_eq!(*core.approval_calls.lock().unwrap(), vec![false]);
    assert_eq!(report.triggers.len(), 1, "the same job also caught up");
    assert_eq!(ds.posts().len(), 1);
}
