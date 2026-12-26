//! The cross-process state lock (#1599): an exclusive `flock` on `<data_dir>/state.lock`.
//!
//! Decrypting consumes MLS secret-tree keys and encrypting advances this device's own ratchet,
//! and both are read-modify-writes of `mls_kv`. Two processes doing that to the same group at
//! once (the app and a notification extension) would each write back a state the other had
//! already advanced past: a rollback, the #1571 class of bug, and on the send side a reused
//! nonce. The in-process MLS mutexes cannot see another process, so every MLS-mutating step also
//! holds this lock.
//!
//! The lock lives on an open file description, so the OS drops it when the holder exits or is
//! killed; a crashed extension can never wedge the app. `flock` locks two descriptors of one
//! process against each other too, so an in-process headless fetch (Android) is excluded the
//! same way a second process is.
//!
//! Two shapes:
//! - [`StateLock`]: one exclusive hold, for the headless fetch, which holds it for its whole run.
//! - [`SharedStateLock`]: the app's. Many concurrent tasks of one `AppState` share a single
//!   hold (a count), so nested MLS sections in one process never wait on themselves; the hold
//!   is released when the last section ends.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The lock file's name inside the data dir.
pub const LOCK_FILE: &str = "state.lock";

/// How often a waiter retries a held lock. `flock` has no timed wait, and a blocking wait could
/// not be abandoned at a deadline.
const RETRY: Duration = Duration::from_millis(25);

/// How long the app waits for a notification extension to finish before an MLS step gives up.
///
/// Longer than any extension may run (iOS stops a Notification Service Extension at ~30 s), so in
/// practice this only fires if something is badly wrong; the step then fails and is retried
/// later rather than racing the other process.
pub const APP_WAIT: Duration = Duration::from_secs(45);

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another holder kept the lock past the deadline.
    #[error("the state lock is held by another process")]
    Busy,
    #[error("state lock: {0}")]
    Io(#[from] std::io::Error),
}

impl From<LockError> for crate::error::Error {
    fn from(e: LockError) -> Self {
        crate::error::Error::Other(anyhow::anyhow!("{e}"))
    }
}

/// An exclusive hold on `<data_dir>/state.lock`. Released on drop (the descriptor closes).
#[derive(Debug)]
pub struct StateLock {
    _file: File,
}

impl StateLock {
    /// One non-blocking attempt. `Ok(None)` when someone else holds it.
    pub fn try_acquire_in(data_dir: &Path) -> Result<Option<Self>, LockError> {
        crate::private_fs::create_dir_all(data_dir)?;
        let path = data_dir.join(LOCK_FILE);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        if sys::try_lock_exclusive(&file)? {
            Ok(Some(Self { _file: file }))
        } else {
            Ok(None)
        }
    }

    /// Retry until `deadline`, sleeping the thread between attempts. For non-async hosts.
    pub fn acquire_blocking_in(data_dir: &Path, timeout: Duration) -> Result<Self, LockError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(lock) = Self::try_acquire_in(data_dir)? {
                return Ok(lock);
            }
            if Instant::now() >= deadline {
                return Err(LockError::Busy);
            }
            std::thread::sleep(RETRY);
        }
    }

    /// Retry until `deadline` without blocking the runtime.
    pub async fn try_acquire_until_in(data_dir: &Path, deadline: Instant) -> Result<Self, LockError> {
        loop {
            if let Some(lock) = Self::try_acquire_in(data_dir)? {
                return Ok(lock);
            }
            if Instant::now() >= deadline {
                return Err(LockError::Busy);
            }
            tokio::time::sleep(RETRY).await;
        }
    }

    /// [`Self::acquire_blocking_in`] on this process's data dir.
    pub fn acquire_blocking(timeout: Duration) -> Result<Self, LockError> {
        Self::acquire_blocking_in(&crate::db::local::dirs_path(), timeout)
    }

    /// [`Self::try_acquire_until_in`] on this process's data dir.
    pub async fn try_acquire_until(deadline: Instant) -> Result<Self, LockError> {
        Self::try_acquire_until_in(&crate::db::local::dirs_path(), deadline).await
    }
}

/// Unix only: the Windows arm below always grants, so nothing else may rely on it there.
#[cfg(unix)]
pub use sys::try_lock_exclusive;

#[cfg(unix)]
mod sys {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    /// `flock(LOCK_EX | LOCK_NB)`: `Ok(false)` when another descriptor holds it.
    pub fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
        loop {
            // SAFETY: a valid, open descriptor owned by `file` for the duration of the call.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return Ok(true);
            }
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EWOULDBLOCK) => return Ok(false),
                Some(libc::EINTR) => continue,
                _ => return Err(err),
            }
        }
    }
}

// Windows runs one Pollis process per data dir and has no notification extension; the lock is
// only ever contended on mobile. Always granted there.
#[cfg(not(unix))]
mod sys {
    pub fn try_lock_exclusive(_file: &std::fs::File) -> std::io::Result<bool> {
        Ok(true)
    }
}

/// Who takes the cross-process lock for an `AppState`'s MLS sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockPolicy {
    /// The app: every MLS section takes (a share of) the lock.
    PerSection,
    /// The headless fetch: it already holds a [`StateLock`] for its whole run, and a second
    /// descriptor would wait on that first one forever.
    HeldByCaller,
}

#[derive(Default)]
struct Shared {
    holders: usize,
    lock: Option<StateLock>,
}

/// The app's refcounted hold. One per `AppState` (so one descriptor per `AppState`).
pub struct SharedStateLock {
    policy: LockPolicy,
    inner: Mutex<Shared>,
}

impl SharedStateLock {
    pub fn new(policy: LockPolicy) -> Arc<Self> {
        Arc::new(Self {
            policy,
            inner: Mutex::new(Shared::default()),
        })
    }

    pub fn policy(&self) -> LockPolicy {
        self.policy
    }

    /// One attempt to join the hold, taking the file lock if nobody in this `AppState` has it
    /// yet. `Ok(None)` when another process holds it, or while suspending with no hold to join.
    /// Never blocks.
    pub fn try_acquire_now(
        self: &Arc<Self>,
        data_dir: &Path,
    ) -> Result<Option<SharedStateGuard>, LockError> {
        if self.policy == LockPolicy::HeldByCaller {
            return Ok(Some(SharedStateGuard { owner: None }));
        }
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        // Joining an existing hold is always allowed, even while suspending: the joiner
        // may be nested inside the very section the suspend is waiting to drain. A hold
        // whose file lock was force-released (#1599, `force_release`) is not joined: it
        // no longer excludes anyone, so the file lock is taken again first.
        if inner.holders > 0 && inner.lock.is_some() {
            inner.holders += 1;
            return Ok(Some(SharedStateGuard {
                owner: Some(self.clone()),
            }));
        }
        if !suspend::is_suspending() {
            if let Some(lock) = StateLock::try_acquire_in(data_dir)? {
                inner.lock = Some(lock);
                inner.holders += 1;
                suspend::hold_started();
                return Ok(Some(SharedStateGuard {
                    owner: Some(self.clone()),
                }));
            }
        }
        Ok(None)
    }

    /// Join the hold, taking the file lock if nobody in this `AppState` has it yet. Waits up to
    /// `wait` for another process.
    ///
    /// Never holds the inner mutex across an await, so a waiter never blocks a runtime thread
    /// another section of this process needs.
    pub async fn acquire(
        self: &Arc<Self>,
        data_dir: &Path,
        wait: Duration,
    ) -> Result<SharedStateGuard, LockError> {
        let mut deadline = Instant::now() + wait;
        let mut logged = false;
        loop {
            if let Some(guard) = self.try_acquire_now(data_dir)? {
                return Ok(guard);
            }
            if suspend::is_suspending() {
                // Going to the background: start no new hold until the host says we are back.
                // Time spent here is not time another process kept the lock.
                deadline = Instant::now() + wait;
                tokio::time::sleep(RETRY).await;
                continue;
            }
            if !logged {
                crate::diag!("[state-lock] another process holds {LOCK_FILE}; waiting");
                logged = true;
            }
            if Instant::now() >= deadline {
                crate::diag!("[state-lock] gave up after {}s", wait.as_secs());
                return Err(LockError::Busy);
            }
            tokio::time::sleep(RETRY).await;
        }
    }

    /// How many sections currently share the hold. Tests only.
    #[cfg(test)]
    pub fn holders(&self) -> usize {
        self.inner.lock().unwrap().holders
    }

    /// Drop the file lock now, whoever still shares the hold (#1599: the app's background time
    /// is expiring and it must not be suspended holding it). Sections still running lose their
    /// exclusion; the next acquisition takes the file lock again. Never blocks on the file.
    pub fn force_release(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.lock.take().is_some() {
            suspend::hold_ended();
        }
    }

    fn release(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.holders = inner.holders.saturating_sub(1);
        if inner.holders == 0 && inner.lock.take().is_some() {
            suspend::hold_ended();
        }
    }
}

/// The app going to the background (#1599, iOS `0xdead10cc`).
///
/// iOS kills a suspended app that still holds a file lock in an App Group container. The host
/// takes a [`ticket`](suspend::ticket) the moment the app enters the background, then (off the
/// main thread, inside a background-task assertion) calls [`begin`](suspend::begin) with it; it
/// calls [`end`](suspend::end) when the app returns. Between `begin` and `end` no NEW hold
/// starts, and `begin` waits for the holds in flight to finish.
///
/// The ticket closes the race between a slow `begin` and a quick return to the foreground:
/// every `end` advances the resume count, and a `begin` whose ticket is older than the current
/// count does nothing, so a stale `begin` can never leave the app gated after it came back.
///
/// A hold in flight may be doing network I/O (each DS request is bounded by the shared
/// client's 10 s connect and 30 s read-stall timeouts), so `begin` waits with a deadline.
///
/// Sends come first: a send takes and lets go of the hold several times (catch-up, seal,
/// re-seal) with network steps between, so a gate closed between two of its sections would
/// leave it frozen until the next foreground. The host therefore calls [`enter`], which lets
/// every send in flight ([`send_started`]) finish while holds may still start, and only then
/// closes the gate.
pub mod suspend {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    struct Gate {
        /// Advanced by every [`end`].
        resumes: u64,
        /// Closed by a current [`begin`], opened by [`end`].
        closed: bool,
        /// Set by a current [`enter`], cleared by [`end`]: the app is on its way to the background.
        leaving: bool,
    }

    static GATE: Mutex<Gate> = Mutex::new(Gate {
        resumes: 0,
        closed: false,
        leaving: false,
    });
    /// App-side holds of `state.lock` currently open, across every `AppState` in the process.
    static OPEN_HOLDS: AtomicUsize = AtomicUsize::new(0);

    fn gate() -> std::sync::MutexGuard<'static, Gate> {
        GATE.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether the gate is closed: no new hold starts, and the database is (or is about to be)
    /// closed for the suspension.
    pub fn is_suspending() -> bool {
        gate().closed
    }

    /// Whether the app is on its way to the background ([`enter`] ran, no [`end`] since).
    /// The outbox stops retrying in place then (#2055), so no wait outlives the app's time.
    pub fn is_leaving() -> bool {
        gate().leaving
    }

    fn leaving_signal() -> &'static tokio::sync::Notify {
        static SIGNAL: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
        SIGNAL.get_or_init(tokio::sync::Notify::new)
    }

    /// Resolves once the app starts leaving for the background. It wakes for every [`enter`]
    /// after it was created, polled or not; check [`is_leaving`] after creating it for one before.
    pub fn left() -> tokio::sync::futures::Notified<'static> {
        leaving_signal().notified()
    }

    pub(super) fn hold_started() {
        OPEN_HOLDS.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn hold_ended() {
        OPEN_HOLDS.fetch_sub(1, Ordering::SeqCst);
    }

    /// Taken when the app enters the background, before anything asynchronous.
    pub fn ticket() -> u64 {
        gate().resumes
    }

    /// Whether `ticket` is still the suspension in force (no `end` since it was taken).
    pub fn is_current(ticket: u64) -> bool {
        let g = gate();
        g.closed && g.resumes == ticket
    }

    /// Close the gate for `ticket` without waiting. `false` when the app came back since.
    pub fn close(ticket: u64) -> bool {
        let mut g = gate();
        if g.resumes != ticket {
            return false;
        }
        g.closed = true;
        true
    }

    /// Close the gate for `ticket`, then block up to `timeout` for the open holds to end.
    /// `true` when the gate is closed for this ticket and no hold is open.
    pub fn begin(ticket: u64, timeout: Duration) -> bool {
        if !close(ticket) {
            // The app came back before this ran.
            return false;
        }
        let deadline = Instant::now() + timeout;
        loop {
            if !is_current(ticket) {
                return false;
            }
            if OPEN_HOLDS.load(Ordering::SeqCst) == 0 {
                return true;
            }
            if Instant::now() >= deadline {
                crate::diag!("[state-lock] still held as the app goes to the background");
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Back in the foreground: holds may start again, and any `begin` not yet run is void.
    pub fn end() {
        {
            let mut g = gate();
            g.resumes = g.resumes.wrapping_add(1);
            g.closed = false;
            g.leaving = false;
        }
        // Wake an `enter` still letting sends finish: it stops at once.
        let _sends = sends();
        SENDS_CHANGED.notify_all();
    }

    /// Outgoing work the user asked for and is not done yet: sends, Retry, edits, discards, the
    /// outbox drain. `ids` counts the messages among them by id, for [`enter`] to report.
    struct Sends {
        count: usize,
        ids: Option<HashMap<String, usize>>,
    }

    static SENDS: Mutex<Sends> = Mutex::new(Sends {
        count: 0,
        ids: None,
    });
    static SENDS_CHANGED: Condvar = Condvar::new();

    fn sends() -> std::sync::MutexGuard<'static, Sends> {
        SENDS.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// How long [`enter`] waits for a send the app's JS queued just before it left to reach
    /// the core, when none is in flight yet. A send is `new_message_id` then `send_message`,
    /// two bridge calls of a few milliseconds each.
    pub const SEND_GRACE: Duration = Duration::from_millis(300);

    /// One send in flight; it counts until dropped.
    #[must_use = "the send counts only while the guard lives"]
    pub struct SendGuard {
        id: Option<String>,
    }

    /// Register outgoing work for [`enter`] to wait for. `id` is the message, when there is
    /// one, so a send still out when the background time runs short can be marked unsent.
    pub fn send_started(id: Option<&str>) -> SendGuard {
        let mut s = sends();
        s.count += 1;
        if let Some(id) = id {
            *s.ids.get_or_insert_with(HashMap::new).entry(id.to_string()).or_default() += 1;
        }
        SendGuard {
            id: id.map(str::to_string),
        }
    }

    impl Drop for SendGuard {
        fn drop(&mut self) {
            let mut s = sends();
            s.count = s.count.saturating_sub(1);
            if let (Some(id), Some(ids)) = (self.id.take(), s.ids.as_mut()) {
                if let Some(n) = ids.get_mut(&id) {
                    *n -= 1;
                    if *n == 0 {
                        ids.remove(&id);
                    }
                }
            }
            drop(s);
            SENDS_CHANGED.notify_all();
        }
    }

    /// Sends in flight. Diagnostics and tests.
    pub fn sends_in_flight() -> usize {
        sends().count
    }

    fn ids_of(s: &Sends) -> Vec<String> {
        let mut ids: Vec<String> = s
            .ids
            .as_ref()
            .map(|ids| ids.keys().cloned().collect())
            .unwrap_or_default();
        ids.sort();
        ids
    }

    /// The messages whose send is still out, by id: what the database marks unsent as it
    /// closes for a suspension.
    pub fn unfinished_sends() -> Vec<String> {
        ids_of(&sends())
    }

    /// Let the sends in flight finish, for at most `timeout`, while holds may still start.
    /// `Ok` when none is left (having waited at least [`SEND_GRACE`] for one about to arrive),
    /// `Err(ids)` with the messages still out at the deadline. `Ok` at once if the app came
    /// back since `ticket`. Waits on a condition variable, woken by every send that ends and
    /// by [`end`].
    fn let_sends_finish(ticket: u64, timeout: Duration) -> Result<(), Vec<String>> {
        let started = Instant::now();
        let grace = SEND_GRACE.min(timeout);
        let mut s = sends();
        loop {
            if gate().resumes != ticket {
                return Ok(());
            }
            let elapsed = started.elapsed();
            if s.count == 0 && elapsed >= grace {
                return Ok(());
            }
            if elapsed >= timeout {
                return Err(ids_of(&s));
            }
            let wait = if s.count == 0 {
                grace - elapsed
            } else {
                timeout - elapsed
            };
            s = SENDS_CHANGED
                .wait_timeout(s, wait)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Wait up to `timeout` for the sends in flight, for a host that needs no gate: Android
    /// holding the network open, the desktop about to quit. True when none is left.
    pub fn wait_for_sends(timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut s = sends();
        while s.count > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            s = SENDS_CHANGED
                .wait_timeout(s, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        true
    }

    /// What [`enter`] managed.
    #[derive(Debug, Default, PartialEq, Eq)]
    pub struct Entered {
        /// The gate is closed for this ticket and no hold is open.
        pub drained: bool,
        /// Messages whose send was still out when the time for sends ran out.
        pub unfinished: Vec<String>,
    }

    /// The share of [`enter`]'s budget that sends may use; the rest drains the holds.
    const SENDS_SHARE: (u32, u32) = (3, 4);

    /// The app is going to the background with `timeout` to spare: let the sends in flight
    /// finish (most of the budget, holds still allowed), then close the gate and drain the
    /// holds (the rest). Does nothing if the app came back since `ticket`.
    pub fn enter(ticket: u64, timeout: Duration) -> Entered {
        let started = Instant::now();
        {
            let mut g = gate();
            if g.resumes == ticket {
                g.leaving = true;
            }
        }
        leaving_signal().notify_waiters();
        let for_sends = timeout * SENDS_SHARE.0 / SENDS_SHARE.1;
        let unfinished = match let_sends_finish(ticket, for_sends) {
            Ok(()) => Vec::new(),
            Err(ids) => {
                crate::diag!(
                    "[state-lock] {} send(s) still out as the app goes to the background",
                    ids.len()
                );
                ids
            }
        };
        let left = timeout.saturating_sub(started.elapsed());
        Entered {
            drained: begin(ticket, left),
            unfinished,
        }
    }

    /// Open app-side holds. Diagnostics and tests.
    pub fn open_holds() -> usize {
        OPEN_HOLDS.load(Ordering::SeqCst)
    }
}

/// One section's share of a [`SharedStateLock`]. The file lock is released with the last share.
pub struct SharedStateGuard {
    owner: Option<Arc<SharedStateLock>>,
}

impl Drop for SharedStateGuard {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.release();
        }
    }
}

/// The lock file for `data_dir`. Diagnostics and tests.
pub fn lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join(LOCK_FILE)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Whether the lock can be taken once its holders drop. Retries briefly: a sibling test
    /// that spawns a process forks this one, and until that child execs it shares every open
    /// descriptor, so a just-dropped `flock` can stay held for a moment.
    fn released(data_dir: &Path) -> bool {
        StateLock::acquire_blocking_in(data_dir, Duration::from_secs(5)).is_ok()
    }

    #[test]
    fn a_second_descriptor_is_refused_while_the_first_holds_it() {
        let d = dir();
        let first = StateLock::try_acquire_in(d.path()).unwrap().expect("free");
        assert!(StateLock::try_acquire_in(d.path()).unwrap().is_none());
        drop(first);
        assert!(released(d.path()));
    }

    #[test]
    fn a_blocking_acquire_times_out_as_busy() {
        let d = dir();
        let _held = StateLock::try_acquire_in(d.path()).unwrap().unwrap();
        let started = Instant::now();
        let err = StateLock::acquire_blocking_in(d.path(), Duration::from_millis(120)).unwrap_err();
        assert!(matches!(err, LockError::Busy));
        assert!(started.elapsed() >= Duration::from_millis(120));
    }

    /// The lock held by another process (the app, to a headless open in this one) until
    /// dropped, which kills and reaps it.
    ///
    /// Deterministic where an in-process [`StateLock`] is not: a sibling test that forks shares
    /// that one's descriptor until its child execs, so its lock can outlive its drop (see
    /// [`released`]). A killed and reaped process holds nothing, and the child's own `flock`
    /// blocks, so a lingering earlier hold only delays [`ProcessHold::take`].
    pub(crate) struct ProcessHold(std::process::Child);

    impl ProcessHold {
        /// Returns once the child holds the lock.
        pub(crate) fn take(data_dir: &Path) -> Self {
            let path = lock_path(data_dir);
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .unwrap();
            let mut child = std::process::Command::new("perl")
                .arg("-e")
                .arg("use Fcntl ':flock'; open(my $f, '<', $ARGV[0]) or die; flock($f, LOCK_EX) or die; print \"locked\\n\"; $|=1; sleep 60;")
                .arg(&path)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("perl is available on every dev and CI host");
            let mut out = child.stdout.take().unwrap();
            let mut buf = [0u8; 7];
            std::io::Read::read_exact(&mut out, &mut buf).unwrap();
            assert_eq!(&buf, b"locked\n");
            Self(child)
        }
    }

    impl Drop for ProcessHold {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_killed_holder_releases_the_lock() {
        // A child process takes the lock and is killed; the OS must release it.
        let d = dir();
        let child = ProcessHold::take(d.path());
        assert!(StateLock::try_acquire_in(d.path()).unwrap().is_none(), "the child holds it");
        drop(child);
        StateLock::acquire_blocking_in(d.path(), Duration::from_secs(5))
            .expect("a killed holder's lock is released by the OS");
    }

    #[tokio::test]
    async fn sections_of_one_state_share_a_single_hold() {
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let a = shared.acquire(d.path(), Duration::from_millis(50)).await.unwrap();
        let b = shared.acquire(d.path(), Duration::from_millis(50)).await.unwrap();
        assert_eq!(shared.holders(), 2);
        assert!(StateLock::try_acquire_in(d.path()).unwrap().is_none());
        drop(a);
        assert!(StateLock::try_acquire_in(d.path()).unwrap().is_none(), "b still holds");
        drop(b);
        assert!(released(d.path()), "released with the last share");
    }

    #[tokio::test]
    async fn the_app_waits_for_a_headless_holder_then_proceeds() {
        let d = dir();
        let headless = StateLock::try_acquire_in(d.path()).unwrap().unwrap();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let path = d.path().to_path_buf();
        let s2 = shared.clone();
        let waiter = tokio::spawn(async move { s2.acquire(&path, Duration::from_secs(5)).await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiter.is_finished(), "the app waits while the extension holds the lock");
        drop(headless);
        waiter.await.unwrap().expect("acquired once the extension let go");
    }

    /// The suspend gate is process-global: the tests that close it run one at a time.
    pub(crate) static GATE_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test(flavor = "multi_thread")]
    async fn going_to_the_background_drains_holds_and_survives_a_quick_return() {
        let _serial = GATE_TESTS.lock().await;
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);

        // An in-flight hold is drained.
        let held = shared.acquire(d.path(), Duration::from_secs(1)).await.unwrap();
        assert!(suspend::open_holds() >= 1);
        let releaser = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(held);
        });
        let t = suspend::ticket();
        let drained = tokio::task::spawn_blocking(move || suspend::begin(t, Duration::from_secs(5)))
            .await
            .unwrap();
        releaser.await.unwrap();
        assert!(drained, "the in-flight hold ended");
        assert!(released(d.path()), "nothing holds the file");

        // While suspended a new hold waits, without timing out, until the app is back.
        let s2 = shared.clone();
        let path = d.path().to_path_buf();
        let waiter = tokio::spawn(async move {
            s2.acquire(&path, Duration::from_millis(50)).await.map(|_| ())
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!waiter.is_finished(), "no new hold while suspended");
        suspend::end();
        waiter.await.unwrap().expect("acquired after resume");

        // A quick background -> foreground: the background's `begin` runs only after the
        // return. It must do nothing, or the app would stay gated for good.
        let stale = suspend::ticket();
        suspend::end();
        assert!(!suspend::begin(stale, Duration::from_millis(10)));
        assert!(!suspend::is_suspending(), "a stale begin never closes the gate");
        shared
            .acquire(d.path(), Duration::from_millis(200))
            .await
            .expect("holds still start");

        // Two backgrounds in a row: the older ticket cannot undo the newer suspension.
        let old = suspend::ticket();
        suspend::end();
        let new = suspend::ticket();
        assert!(suspend::begin(new, Duration::from_millis(10)));
        assert!(!suspend::begin(old, Duration::from_millis(10)));
        assert!(suspend::is_current(new), "the newer suspension stands");
        suspend::end();
        assert!(!suspend::is_suspending());
    }

    /// A send as the core runs it: a catch-up section, a network step holding nothing, then the
    /// seal section. Returns once all of it is done.
    fn spawn_send(
        shared: &Arc<SharedStateLock>,
        data_dir: &Path,
        id: &str,
        network: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let (shared, path) = (shared.clone(), data_dir.to_path_buf());
        // Registered before the task runs, as `send_message_with_id` does before its first await.
        let guard = suspend::send_started(Some(id));
        tokio::spawn(async move {
            let _guard = guard;
            drop(shared.acquire(&path, Duration::from_secs(1)).await.unwrap());
            tokio::time::sleep(network).await;
            drop(shared.acquire(&path, Duration::from_secs(1)).await.unwrap());
        })
    }

    /// The tester's report: send, then leave the app at once. Before the fix the host closed
    /// the gate while the send was between its sections (no hold open, so the drain returned
    /// at once) and the seal waited for the next foreground.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_between_its_sections_finishes_before_the_gate_closes() {
        let _serial = GATE_TESTS.lock().await;
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let send = spawn_send(&shared, d.path(), "m1", Duration::from_millis(200));
        // Into its network step, where it holds nothing.
        tokio::time::sleep(Duration::from_millis(50)).await;

        let t = suspend::ticket();
        let entered = tokio::task::spawn_blocking(move || suspend::enter(t, Duration::from_secs(5)))
            .await
            .unwrap();
        assert!(send.is_finished(), "the send completed before the gate closed");
        assert_eq!(
            entered,
            suspend::Entered {
                drained: true,
                unfinished: Vec::new()
            }
        );
        assert!(suspend::is_suspending());
        assert_eq!(suspend::sends_in_flight(), 0);
        suspend::end();
        send.await.unwrap();
    }

    /// A send waiting out an in-place retry (#2055) is woken the moment the app starts leaving,
    /// so it settles at once instead of holding the background time until the budget runs out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_waiting_to_retry_stops_as_the_app_leaves() {
        let _serial = GATE_TESTS.lock().await;
        assert!(!suspend::is_leaving());
        let guard = suspend::send_started(Some("retrying"));
        let waiting = tokio::spawn(async move {
            let _guard = guard;
            let left = suspend::left();
            if suspend::is_leaving() {
                return true;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(30)) => false,
                _ = left => true,
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let t = suspend::ticket();
        let started = Instant::now();
        let entered = tokio::task::spawn_blocking(move || suspend::enter(t, Duration::from_secs(10)))
            .await
            .unwrap();
        assert!(waiting.await.unwrap(), "woken by the app leaving, not the delay");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert!(entered.unfinished.is_empty(), "{entered:?}");
        assert!(suspend::is_leaving());
        suspend::end();
        assert!(!suspend::is_leaving(), "back in the foreground");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_that_outlasts_the_budget_is_reported_and_the_gate_still_closes() {
        let _serial = GATE_TESTS.lock().await;
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let send = spawn_send(&shared, d.path(), "slow", Duration::from_millis(800));
        tokio::time::sleep(Duration::from_millis(50)).await;

        let t = suspend::ticket();
        let started = Instant::now();
        let entered =
            tokio::task::spawn_blocking(move || suspend::enter(t, Duration::from_millis(400)))
                .await
                .unwrap();
        assert!(started.elapsed() < Duration::from_millis(700), "bounded by the budget");
        assert_eq!(entered.unfinished, vec!["slow".to_string()]);
        assert!(entered.drained, "no hold was open, so the gate closed drained");
        assert!(suspend::is_suspending(), "0xdead10cc: the gate closes regardless");
        // The send's seal now waits for the foreground, as it must while suspended.
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!send.is_finished());
        suspend::end();
        send.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_arriving_just_after_the_background_is_waited_for() {
        let _serial = GATE_TESTS.lock().await;
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let t = suspend::ticket();
        let entering =
            tokio::task::spawn_blocking(move || suspend::enter(t, Duration::from_secs(5)));
        // The JS thread's `send_message` reaches the core a moment after the host's ticket.
        tokio::time::sleep(suspend::SEND_GRACE / 3).await;
        let send = spawn_send(&shared, d.path(), "late", Duration::from_millis(300));
        let entered = entering.await.unwrap();
        assert!(send.is_finished(), "waited for although none was in flight at first");
        assert!(entered.unfinished.is_empty());
        suspend::end();
        send.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn returning_while_sends_finish_never_closes_the_gate() {
        let _serial = GATE_TESTS.lock().await;
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let send = spawn_send(&shared, d.path(), "m2", Duration::from_millis(500));
        let t = suspend::ticket();
        let started = Instant::now();
        let entering =
            tokio::task::spawn_blocking(move || suspend::enter(t, Duration::from_secs(10)));
        tokio::time::sleep(Duration::from_millis(100)).await;
        suspend::end();
        let entered = entering.await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(450), "woken by the return");
        assert!(!entered.drained);
        assert!(!suspend::is_suspending(), "a stale suspension never closes the gate");
        send.await.unwrap();
    }

    #[tokio::test]
    async fn a_force_release_frees_the_file_and_the_next_section_retakes_it() {
        let d = dir();
        let shared = SharedStateLock::new(LockPolicy::PerSection);
        let in_flight = shared.acquire(d.path(), Duration::from_millis(50)).await.unwrap();
        shared.force_release();
        let other = StateLock::acquire_blocking_in(d.path(), Duration::from_secs(5))
            .expect("the file lock is gone although a section still runs");
        // A new section does not join the released hold; it waits for the file lock.
        let s2 = shared.clone();
        let path = d.path().to_path_buf();
        let next = tokio::spawn(async move {
            s2.acquire(&path, Duration::from_secs(5)).await.map(drop)
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!next.is_finished(), "it must not run unexcluded");
        drop(other);
        next.await.unwrap().expect("retook the file lock");
        drop(in_flight);
        assert!(released(d.path()), "all released");
    }

    #[tokio::test]
    async fn a_caller_held_policy_never_touches_the_file() {
        let d = dir();
        let _outer = StateLock::try_acquire_in(d.path()).unwrap().unwrap();
        let shared = SharedStateLock::new(LockPolicy::HeldByCaller);
        shared
            .acquire(d.path(), Duration::from_millis(10))
            .await
            .expect("does not wait on the caller's own hold");
    }
}
