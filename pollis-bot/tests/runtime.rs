//! The runtime end to end over the fake core: the installations limit, and a
//! webhook call through the real router, the runtime's job submission and the
//! job loop.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{FakeCore, FakeDs, PostHandler, BOT, CHANNEL};
use http_body_util::BodyExt;
use pollis_bot::job::Installation;
use pollis_bot::ratelimit::TokenBucket;
use pollis_bot::runtime::Runtime;
use pollis_bot::status::{InstallationState, StatusBoard};
use pollis_bot::webhook::{router, HookEntry, JobSubmitter, WebhookState, DELIVERY_HEADER};
use tower::ServiceExt;
use zeroize::Zeroizing;

const SECRET: &str = "pbw_runtime-test";

fn host(device: &str, ds: Arc<FakeDs>) -> (Arc<Runtime>, Arc<StatusBoard>) {
    let core = FakeCore::new(device, ds);
    let inst = Arc::new(Installation::new(core, Arc::new(PostHandler)));
    let status = Arc::new(StatusBoard::new(None, None));
    (Runtime::new(vec![inst], 8, status.clone()).unwrap(), status)
}

fn app(runtime: Arc<Runtime>) -> axum::Router {
    let mut hooks = HashMap::new();
    hooks.insert(
        BOT.to_string(),
        HookEntry::new(Zeroizing::new(SECRET.as_bytes().to_vec()), TokenBucket::new(30, 10, Instant::now())),
    );
    let submitter: Arc<dyn JobSubmitter> = Arc::new(runtime);
    router(Arc::new(WebhookState::new(hooks, submitter)))
}

async fn call(app: &axum::Router, delivery: &str) -> (StatusCode, serde_json::Value) {
    let req = Request::post(format!("/hooks/{BOT}"))
        .header("authorization", format!("Bearer {SECRET}"))
        .header(DELIVERY_HEADER, delivery)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"channel":"alerts","text":"CPU on fire"}"#))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn the_runtime_refuses_more_installations_than_configured() {
    let ds = Arc::new(FakeDs::default());
    let insts: Vec<_> = (0..3)
        .map(|_| Arc::new(Installation::new(FakeCore::new("01HOST", ds.clone()), Arc::new(PostHandler))))
        .collect();
    let status = Arc::new(StatusBoard::new(None, None));
    let err = Runtime::new(insts, 2, status).err().expect("over the limit");
    assert_eq!((err.count, err.max), (3, 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_webhook_sent_to_two_hosts_of_one_bot_posts_once() {
    let ds = Arc::new(FakeDs::default());
    let (a, status_a) = host("01HOSTA", ds.clone());
    let (b, _) = host("01HOSTB", ds.clone());

    let (status, body) = call(&app(a), "alert-7").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "posted");

    let (status, body) = call(&app(b), "alert-7").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "claimed_elsewhere");

    let posts = ds.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!((posts[0].1.as_str(), posts[0].2.as_str()), (CHANNEL, "CPU on fire"));
    assert_eq!(status_a.snapshot().installations[BOT].state, InstallationState::Connected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_catches_up_without_any_timer() {
    let ds = Arc::new(FakeDs::default());
    let (runtime, status) = host("01HOSTA", ds.clone());
    runtime.wake_all();
    // The wake job runs on its own task; wait for its status to land.
    let deadline = Instant::now() + Duration::from_secs(5);
    while status.snapshot().installations[BOT].state != InstallationState::Connected {
        assert!(Instant::now() < deadline, "the wake job never finished");
        tokio::task::yield_now().await;
    }
}

/// #2394: a post the DS refuses as outside the approved grant answers the
/// webhook's sender with the reason, and `pollis-bot status` shows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_grant_refusal_reaches_the_sender_and_the_status() {
    let ds = Arc::new(FakeDs::default());
    ds.refused_channels.lock().unwrap().push(CHANNEL.into());
    let (runtime, status) = host("01HOSTA", ds.clone());

    let (code, body) = call(&app(runtime), "alert-8").await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["status"], "refused", "{body}");
    assert!(body["refused"][0].as_str().unwrap().contains("refused by the server"), "{body}");
    assert!(ds.posts().is_empty());

    let snapshot = status.snapshot();
    let inst = &snapshot.installations[BOT];
    assert_eq!(inst.state, InstallationState::ActionRefused);
    assert!(inst.last_error.as_deref().unwrap().contains("not granted"), "{inst:?}");
    assert!(inst.fix.as_deref().unwrap().contains("approval"), "{inst:?}");
}

/// #2391: once Pollis no longer accepts this host for the bot (deleted, or this host revoked),
/// the installation stops once, with its own state, instead of failing again at every wake-up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_bot_stops_once_and_ignores_later_wake_ups() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    core.removed.store(true, std::sync::atomic::Ordering::SeqCst);
    let inst = Arc::new(Installation::new(core.clone(), Arc::new(PostHandler)));
    let status = Arc::new(StatusBoard::new(None, None));
    let runtime = Runtime::new(vec![inst], 8, status.clone()).unwrap();

    runtime.start_all();
    tokio::time::timeout(Duration::from_secs(10), runtime.all_removed()).await.expect("every installation removed");
    assert_eq!(runtime.removed_ids(), vec![BOT.to_string()]);
    assert_eq!(status.snapshot().installations[BOT].state, InstallationState::Removed);

    let attempts = core.open_attempts.load(std::sync::atomic::Ordering::SeqCst);
    runtime.wake(BOT);
    runtime.approvals(BOT);
    runtime.wake_all();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(core.open_attempts.load(std::sync::atomic::Ordering::SeqCst), attempts, "nothing runs for it again");
    assert!(ds.posts().is_empty());
}

/// A passing failure to open is not a removal: the next run tries again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passing_failure_to_open_is_retried_not_removed() {
    let ds = Arc::new(FakeDs::default());
    let core = FakeCore::new("01HOSTA", ds.clone());
    core.fail_open.store(true, std::sync::atomic::Ordering::SeqCst);
    let inst = Arc::new(Installation::new(core.clone(), Arc::new(PostHandler)));
    let status = Arc::new(StatusBoard::new(None, None));
    let runtime = Runtime::new(vec![inst], 8, status.clone()).unwrap();

    assert!(!runtime.run_once().await);
    assert!(runtime.removed_ids().is_empty());
    assert_eq!(status.snapshot().installations[BOT].state, InstallationState::JobFailed);
    assert!(!runtime.run_once().await);
    assert_eq!(core.open_attempts.load(std::sync::atomic::Ordering::SeqCst), 2, "tried again");
}
