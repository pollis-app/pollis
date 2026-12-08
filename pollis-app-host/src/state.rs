//! Per-job state and the host functions, each checked against the grants.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use pollis_app_manifest::{ActionKind, EffectiveGrants};
use wasmtime::ResourceLimiter;

use crate::bindings::pollis::app::{host, types as wit};
use crate::egress;
use crate::types::*;

/// Every function the host imports into an App. `tests/enforcement.rs`
/// checks this against the WIT and that none of them moderates.
pub const HOST_IMPORTS: [&str; 20] = [
    "post",
    "reply",
    "react",
    "edit-own",
    "delete-own",
    "post-forwarded",
    "edit-forwarded",
    "delete-forwarded",
    "fetch-file",
    "stage-file",
    "post-forwarded-files",
    "edit-forwarded-files",
    "query-messages",
    "kv-get",
    "kv-set",
    "kv-delete",
    "http-fetch",
    "log",
    "now",
    "random",
];

#[derive(Debug)]
pub struct HostCallLimitHit(pub String);

impl fmt::Display for HostCallLimitHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostCallLimitHit {}

#[derive(Debug)]
pub struct DeadlineHit;

impl fmt::Display for DeadlineHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("job deadline reached")
    }
}

impl std::error::Error for DeadlineHit {}

#[derive(Debug)]
pub struct MemoryCapHit;

impl fmt::Display for MemoryCapHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("memory cap reached")
    }
}

impl std::error::Error for MemoryCapHit {}

/// Caps linear memory across all of the App's memories; growth past the cap
/// traps (rather than returning -1 to the guest).
pub struct Limiter {
    cap: usize,
    used: usize,
    pub exceeded: bool,
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total = self.used - current.min(self.used) + desired;
        if total > self.cap {
            self.exceeded = true;
            return Err(wasmtime::Error::new(MemoryCapHit));
        }
        self.used = total;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= 100_000)
    }

    fn instances(&self) -> usize {
        64
    }

    fn tables(&self) -> usize {
        64
    }

    fn memories(&self) -> usize {
        4
    }
}

/// A job's deadline. Only `fetch-file` moves it, by the time it spent
/// downloading (#2462): the deadline bounds the App's own work, and file
/// downloads have their own budget (`JobLimits::file_fetch_time`). Shared
/// with the epoch callback and the watchdog.
#[derive(Debug)]
pub struct Deadline(std::sync::Mutex<Instant>);

impl Deadline {
    pub fn new(at: Instant) -> Arc<Deadline> {
        Arc::new(Deadline(std::sync::Mutex::new(at)))
    }

    pub fn get(&self) -> Instant {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn extend(&self, by: std::time::Duration) {
        let mut at = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *at += by;
    }
}

#[derive(Default)]
struct Counters {
    host: u32,
    http: u32,
    queries: u32,
    /// #2462: `fetch-file` and `stage-file` calls.
    files: u32,
}

/// What a fetch is for.
#[derive(Clone, Copy)]
enum FetchMode {
    /// `http-fetch`: the response goes to the App.
    Http,
    /// `fetch-file` (#2462): the body is held for a post, up to `max` bytes.
    File { max: usize },
}

impl FetchMode {
    fn op(&self) -> &'static str {
        match self {
            FetchMode::Http => "http-fetch",
            FetchMode::File { .. } => "fetch-file",
        }
    }
}

/// The longest file name a file may carry, in bytes.
pub const MAX_FILE_NAME_BYTES: usize = 255;

/// A file name members will see: 1 to 255 bytes, no path and no control
/// characters.
fn check_file_name(op: &str, name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > MAX_FILE_NAME_BYTES {
        return Err(format!(
            "`{op}` refused: a file name is 1 to {MAX_FILE_NAME_BYTES} bytes"
        ));
    }
    if name.chars().any(|c| c.is_control() || c == '/' || c == '\\') || name == "." || name == ".." {
        return Err(format!(
            "`{op}` refused: a file name has no path separators or control characters"
        ));
    }
    Ok(())
}

/// A media type `type/subtype` (parameters allowed), or empty for "type it
/// by the name".
fn check_mime_type(op: &str, mime: &str) -> Result<(), String> {
    if mime.is_empty() {
        return Ok(());
    }
    let essence = mime.split(';').next().unwrap_or("").trim();
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    let ok = mime.len() <= 127
        && mime.is_ascii()
        && !mime.chars().any(|c| c.is_control())
        && essence
            .split_once('/')
            .is_some_and(|(t, s)| token(t) && token(s));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "`{op}` refused: `mime-type` must be a media type like `image/png`, or empty"
        ))
    }
}

/// #2462: the files this job holds for `post-forwarded-files`, by handle.
#[derive(Default)]
struct Files {
    staged: HashMap<String, FileUpload>,
    /// Bytes of every file staged in this job, used or not.
    bytes: u64,
    /// Time `fetch-file` has spent downloading.
    fetch_time: std::time::Duration,
}

struct Kv {
    /// Committed usage, read once on the first state call.
    base_usage: Option<u64>,
    /// This job's writes, applied only on ok.
    writes: BTreeMap<String, Option<Vec<u8>>>,
    /// Usage change from `writes`.
    delta: i64,
}

pub struct JobState {
    pub(crate) ctx: InstallationContext,
    grants: EffectiveGrants,
    pub(crate) limits: JobLimits,
    pub(crate) services: Arc<dyn HostServices>,
    pub(crate) deadline: Arc<Deadline>,
    /// WASI stub state (see `crate::wasi`).
    pub(crate) wasi: crate::wasi::WasiState,
    counters: Counters,
    files: Files,
    actions: Vec<Action>,
    kv: Kv,
    /// Messages this job has been shown, by id: the trigger's and query
    /// results. Actions on them need no lookup.
    seen: HashMap<String, MessageMeta>,
    /// The trigger's own message, already delivered, so exempt from the
    /// history window in queries.
    trigger_messages: HashSet<String>,
    pub limiter: Limiter,
}

impl JobState {
    pub fn new(
        ctx: InstallationContext,
        grants: EffectiveGrants,
        limits: JobLimits,
        services: Arc<dyn HostServices>,
        deadline: Arc<Deadline>,
        trigger: &Trigger,
    ) -> JobState {
        let mut seen = HashMap::new();
        let mut trigger_messages = HashSet::new();
        if let Some(m) = crate::trigger_message(trigger) {
            seen.insert(m.id.clone(), meta(m));
            trigger_messages.insert(m.id.clone());
        }
        let limiter = Limiter {
            cap: limits.memory_bytes,
            used: 0,
            exceeded: false,
        };
        JobState {
            ctx,
            grants,
            limits,
            services,
            deadline,
            wasi: crate::wasi::WasiState::new(),
            counters: Counters::default(),
            files: Files::default(),
            actions: Vec::new(),
            kv: Kv {
                base_usage: None,
                writes: BTreeMap::new(),
                delta: 0,
            },
            seen,
            trigger_messages,
            limiter,
        }
    }

    pub fn into_outcome(self) -> JobOutcome {
        JobOutcome {
            actions: self.actions,
            kv_writes: self
                .kv
                .writes
                .into_iter()
                .map(|(key, value)| KvWrite { key, value })
                .collect(),
        }
    }

    /// Every host call starts here: the deadline and the total call cap.
    pub(crate) fn enter(&mut self, op: &str) -> wasmtime::Result<()> {
        if Instant::now() >= self.deadline.get() {
            return Err(wasmtime::Error::new(DeadlineHit));
        }
        self.counters.host += 1;
        if self.counters.host > self.limits.max_host_calls {
            return Err(cap_hit(op, "host calls", self.limits.max_host_calls));
        }
        Ok(())
    }

    fn require_action(&self, op: &str, kind: ActionKind) -> Result<(), String> {
        if self.grants.actions.contains(&kind) {
            Ok(())
        } else {
            Err(format!("`{op}` refused: not in `actions`"))
        }
    }

    fn check_text(&self, op: &str, text: &str) -> Result<(), String> {
        if text.len() > self.limits.max_text_bytes {
            Err(format!(
                "`{op}` refused: text exceeds {} bytes",
                self.limits.max_text_bytes
            ))
        } else {
            Ok(())
        }
    }

    fn queue(&mut self, op: &str, action: Action) -> wasmtime::Result<Result<(), String>> {
        if self.actions.len() as u32 >= self.limits.max_actions {
            return Err(cap_hit(op, "actions", self.limits.max_actions));
        }
        self.actions.push(action);
        Ok(Ok(()))
    }

    /// Find a message an action addresses; refuse it unless it is in a
    /// granted channel.
    fn resolve(&mut self, op: &str, id: &str) -> Result<MessageMeta, String> {
        let refused = || format!("`{op}` on `{id}` refused: not a message in `read.channels`");
        let found = match self.seen.get(id) {
            Some(m) => Some(m.clone()),
            None => self
                .services
                .lookup_message(&self.ctx.installation_id, id)
                .map_err(|e| format!("`{op}` failed: {}", e.0))?,
        };
        let meta = found.ok_or_else(refused)?;
        if !self.grants.channels.contains_key(&meta.channel) {
            return Err(refused());
        }
        Ok(meta)
    }

    fn message_action(
        &mut self,
        op: &str,
        kind: ActionKind,
        id: &str,
        text: Option<&str>,
        own_only: bool,
    ) -> Result<MessageMeta, String> {
        self.require_action(op, kind)?;
        if let Some(text) = text {
            self.check_text(op, text)?;
        }
        let meta = self.resolve(op, id)?;
        if own_only && meta.author_id != self.ctx.bot_user_id {
            return Err(format!(
                "`{op}` on `{id}` refused: not a message this bot sent"
            ));
        }
        Ok(meta)
    }

    fn kv_ready(&mut self, op: &str, key: &str) -> Result<u64, String> {
        if self.grants.state_quota == 0 {
            return Err(format!("`{op}` refused: no `state.quota` declared"));
        }
        if key.is_empty() || key.len() > self.limits.max_kv_key_bytes {
            return Err(format!(
                "`{op}` refused: keys are 1 to {} bytes",
                self.limits.max_kv_key_bytes
            ));
        }
        match self.kv.base_usage {
            Some(u) => Ok(u),
            None => {
                let u = self
                    .services
                    .kv_usage(&self.ctx.installation_id)
                    .map_err(|e| format!("`{op}` failed: {}", e.0))?;
                self.kv.base_usage = Some(u);
                Ok(u)
            }
        }
    }

    fn kv_current(&self, op: &str, key: &str) -> Result<Option<Vec<u8>>, String> {
        match self.kv.writes.get(key) {
            Some(v) => Ok(v.clone()),
            None => self
                .services
                .kv_get(&self.ctx.installation_id, key)
                .map_err(|e| format!("`{op}` failed: {}", e.0)),
        }
    }

    fn kv_write(&mut self, op: &str, key: String, value: Option<Vec<u8>>) -> Result<(), String> {
        let base = self.kv_ready(op, &key)?;
        let old = self.kv_current(op, &key)?;
        let size = |v: &Option<Vec<u8>>| v.as_ref().map_or(0, |v| (key.len() + v.len()) as i64);
        let delta = self.kv.delta - size(&old) + size(&value);
        let projected = base as i64 + delta;
        if value.is_some() && projected > self.grants.state_quota as i64 {
            return Err(format!(
                "`{op}` refused: would exceed `state.quota` ({} bytes)",
                self.grants.state_quota
            ));
        }
        self.kv.delta = delta;
        self.kv.writes.insert(key, value);
        Ok(())
    }

    fn fetch(
        &mut self,
        request: wit::HttpRequest,
    ) -> wasmtime::Result<Result<wit::HttpResponse, String>> {
        self.fetch_as(FetchMode::Http, request)
    }

    /// One request and its same-host redirects, for `http-fetch` or, with
    /// [`FetchMode::File`], `fetch-file` (#2462): a file's own size cap, its
    /// own time budget (which moves the deadline by the time spent), GET only,
    /// and a 2xx answer required. Refusals name the calling function.
    fn fetch_as(
        &mut self,
        mode: FetchMode,
        request: wit::HttpRequest,
    ) -> wasmtime::Result<Result<wit::HttpResponse, String>> {
        let op = mode.op();
        let is_file = matches!(mode, FetchMode::File { .. });
        let named = |e: String| {
            if is_file {
                e.replacen("`http-fetch`", "`fetch-file`", 1)
            } else {
                e
            }
        };
        let checked = (|| {
            let method = egress::check_method(&request.method)?;
            egress::check_headers(&request.headers)?;
            let url = egress::check_url(&request.url, &self.grants.egress)?;
            Ok::<_, String>((method, url))
        })();
        let (mut method, checked) = match checked {
            Ok(v) => v,
            Err(e) => return Ok(Err(named(e))),
        };
        if is_file && method != "GET" {
            return Ok(Err(format!("`{op}` refused: only GET fetches a file")));
        }
        let host = checked.host.clone();
        let mut url = checked.url;
        let mut body = request.body;
        for _ in 0..=self.limits.max_redirects {
            let (max, timeout) = match mode {
                FetchMode::Http => {
                    self.counters.http += 1;
                    if self.counters.http > self.limits.max_http_fetches {
                        return Err(cap_hit(
                            "http-fetch",
                            "HTTP fetches",
                            self.limits.max_http_fetches,
                        ));
                    }
                    (
                        self.limits.max_http_response_bytes,
                        self.deadline.get().saturating_duration_since(Instant::now()),
                    )
                }
                FetchMode::File { max } => {
                    let left = self
                        .limits
                        .file_fetch_time
                        .saturating_sub(self.files.fetch_time);
                    if left.is_zero() {
                        return Ok(Err(format!(
                            "`{op}` refused: this job's {:?} of file downloads is spent",
                            self.limits.file_fetch_time
                        )));
                    }
                    (max, left)
                }
            };
            let outbound = OutboundRequest {
                method: method.clone(),
                url: url.to_string(),
                headers: request.headers.clone(),
                body: body.clone(),
            };
            let started = Instant::now();
            let response = self.services.http_fetch(&outbound, max, timeout);
            if is_file {
                // Download time is the file budget's, not the App's deadline's.
                let spent = started.elapsed();
                self.files.fetch_time += spent;
                self.deadline.extend(spent);
            }
            let response = match response {
                Ok(r) => r,
                Err(e) => return Ok(Err(format!("`{op}` to `{host}` failed: {}", e.0))),
            };
            if Instant::now() >= self.deadline.get() {
                return Err(wasmtime::Error::new(DeadlineHit));
            }
            if response.body.len() > max {
                return Ok(Err(format!(
                    "`{op}` to `{host}` refused: response exceeds {max} bytes"
                )));
            }
            let next = match egress::redirect_target(&url, response.status, &response.headers) {
                None => {
                    if is_file && !(200..300).contains(&response.status) {
                        return Ok(Err(format!(
                            "`{op}` to `{host}` failed: answered {}",
                            response.status
                        )));
                    }
                    return Ok(Ok(wit::HttpResponse {
                        status: response.status,
                        headers: response.headers,
                        body: response.body,
                    }));
                }
                Some(Err(e)) => return Ok(Err(named(e))),
                Some(Ok(next)) => next,
            };
            let next_host = url::Url::parse(&next)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_string()));
            if next_host.as_deref() != Some(host.as_str()) {
                let shown = next_host.unwrap_or_else(|| next.clone());
                return Ok(Err(format!(
                    "`{op}` redirect from `{host}` to `{shown}` refused: redirects may not leave the requested host"
                )));
            }
            url = match egress::check_url(&next, &self.grants.egress) {
                Ok(c) => c.url,
                Err(e) => return Ok(Err(named(e))),
            };
            if response.status == 303 {
                method = "GET".to_string();
                body = None;
            }
        }
        Ok(Err(format!(
            "`{op}` to `{host}` refused: more than {} redirects",
            self.limits.max_redirects
        )))
    }

    /// The checks `fetch-file` and `stage-file` share (#2462): the `post`
    /// grant, the name and type, and the job's file count. The count is a cap
    /// like the others: past it the job traps.
    fn file_checks(&mut self, op: &str, name: &str, mime_type: &str) -> wasmtime::Result<Result<(), String>> {
        self.counters.files += 1;
        if self.counters.files > self.limits.max_files {
            return Err(cap_hit(op, "files", self.limits.max_files));
        }
        Ok(self
            .require_action(op, ActionKind::Post)
            .and_then(|_| check_file_name(op, name))
            .and_then(|_| check_mime_type(op, mime_type)))
    }

    /// The most the next file may hold: a member's per-file limit, and what
    /// is left of the job's file bytes.
    fn file_room(&self) -> u64 {
        self.limits
            .max_file_bytes
            .min(self.limits.max_job_file_bytes.saturating_sub(self.files.bytes))
    }

    /// Hold `bytes` for a later `post-forwarded-files`, refusing them past
    /// the per-file limit or the job's file bytes.
    fn stage(&mut self, op: &str, name: String, mime_type: String, bytes: Vec<u8>) -> Result<wit::StagedFile, String> {
        let size = bytes.len() as u64;
        if size > self.limits.max_file_bytes {
            return Err(format!(
                "`{op}` refused: the file is {size} bytes, the limit is {}",
                self.limits.max_file_bytes
            ));
        }
        if size > self.file_room() {
            return Err(format!(
                "`{op}` refused: this job's files would pass {} bytes",
                self.limits.max_job_file_bytes
            ));
        }
        self.files.bytes += size;
        let id = format!("file-{}", self.counters.files);
        self.files.staged.insert(
            id.clone(),
            FileUpload {
                name,
                mime_type,
                bytes: Arc::new(bytes),
            },
        );
        Ok(wit::StagedFile { id, size })
    }

    /// Take the staged files `ids` names for one post: each once, together
    /// within a member's per-message limit. Nothing is taken on a refusal.
    fn take_files(&mut self, op: &str, ids: &[String]) -> Result<Vec<FileUpload>, String> {
        let mut seen = HashSet::new();
        let mut total: u64 = 0;
        for id in ids {
            if !seen.insert(id.as_str()) {
                return Err(format!("`{op}` refused: file `{id}` is listed twice"));
            }
            let file = self.files.staged.get(id).ok_or_else(|| {
                format!("`{op}` refused: no staged file `{id}` (each is used once, in the job that staged it)")
            })?;
            total = total.saturating_add(file.bytes.len() as u64);
        }
        if total > self.limits.max_post_file_bytes {
            return Err(format!(
                "`{op}` refused: the files add up to {total} bytes, the limit for one message is {}",
                self.limits.max_post_file_bytes
            ));
        }
        Ok(ids
            .iter()
            .filter_map(|id| self.files.staged.remove(id))
            .collect())
    }

    fn query(&mut self, filter: wit::MessageFilter) -> Result<Vec<wit::Message>, String> {
        let channels: Vec<String> = match filter.channel {
            Some(c) => {
                if !self.grants.channels.contains_key(&c) {
                    return Err(format!(
                        "`query-messages` on `{c}` refused: not in `read.channels`"
                    ));
                }
                vec![c]
            }
            None => self.grants.channels.keys().cloned().collect(),
        };
        let now = self.services.now_ms();
        let window_start = now.saturating_sub(u64::from(self.grants.history_days) * 86_400_000);
        let since = filter.since.unwrap_or(0).max(window_start);
        let limit = filter.limit.min(self.limits.max_query_results);
        if channels.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let query = MessageQuery {
            channels: channels.clone(),
            since,
            until: filter.until,
            limit,
        };
        let found = self
            .services
            .query_messages(&self.ctx.installation_id, &query)
            .map_err(|e| format!("`query-messages` failed: {}", e.0))?;
        // Filter again: the host never relies on the runtime to have narrowed.
        let mut out = Vec::new();
        for m in found {
            let in_window = m.sent_at >= since || self.trigger_messages.contains(&m.id);
            let before_until = filter.until.is_none_or(|u| m.sent_at < u);
            let event_ok = self.grants.events.contains(&crate::event_kind(&m));
            if channels.contains(&m.channel) && in_window && before_until && event_ok {
                self.seen.insert(m.id.clone(), meta(&m));
                out.push(to_wit_message(&m));
                if out.len() as u32 >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }
}

pub(crate) fn cap_hit(op: &str, what: &str, cap: u32) -> wasmtime::Error {
    wasmtime::Error::new(HostCallLimitHit(format!(
        "`{op}` exceeded the per-job limit of {cap} {what}"
    )))
}

fn meta(m: &Message) -> MessageMeta {
    MessageMeta {
        channel: m.channel.clone(),
        author_id: m.author.id.clone(),
    }
}

impl JobState {
    /// The id of the granted channel `channel` names: an exact id wins, else a
    /// case-insensitive name with `#` optional. A name two granted channels
    /// share names neither. Only granted channels are ever considered, so a
    /// name reveals nothing and reaches nothing an id could not.
    fn granted_channel(&self, channel: &str) -> Option<String> {
        if self.grants.channels.contains_key(channel) {
            return Some(channel.to_string());
        }
        let wanted = channel.trim().trim_start_matches('#');
        let mut named = self
            .grants
            .channels
            .iter()
            .filter(|(_, name)| name.trim_start_matches('#').eq_ignore_ascii_case(wanted));
        let (id, _) = named.next()?;
        if named.next().is_some() {
            return None;
        }
        Some(id.clone())
    }
}

impl JobState {
    /// A granted channel named by id or name, or the refusal `op` reports.
    fn forward_channel(&self, op: &str, channel: &str) -> Result<String, String> {
        self.granted_channel(channel)
            .ok_or_else(|| format!("`{op}` to `{channel}` refused: not in `read.channels`"))
    }

    /// The checks every `*-forwarded` call shares: the action grant, the
    /// text (when there is one) and the channel.
    fn forward_checks(
        &self,
        op: &str,
        kind: ActionKind,
        channel: &str,
        text: Option<&str>,
    ) -> Result<String, String> {
        self.require_action(op, kind)?;
        if let Some(text) = text {
            self.check_text(op, text)?;
        }
        self.forward_channel(op, channel)
    }
}

/// A source message id as `edit-forwarded` and `delete-forwarded` take it.
fn check_source_id(op: &str, id: &str) -> Result<(), String> {
    if pollis_app_manifest::origin::is_origin_id(id) {
        Ok(())
    } else {
        Err(format!(
            "`{op}` refused: `source-message-id` must be 1 to {} digits",
            pollis_app_manifest::origin::MAX_ORIGIN_ID_DIGITS
        ))
    }
}

/// The WIT origin as the client stores it, validated. Refusals name the
/// field as the WIT spells it.
fn to_origin(op: &str, o: wit::Origin) -> Result<pollis_app_manifest::MessageOrigin, String> {
    let ms = |field: &str, v: u64| {
        i64::try_from(v).map_err(|_| format!("`{op}` refused: origin `{field}` is out of range"))
    };
    let origin = pollis_app_manifest::MessageOrigin {
        source: o.source,
        author_id: o.author_id,
        author_name: o.author_name,
        author_username: o.author_username,
        author_is_bot: o.author_is_bot,
        message_id: o.message_id,
        sent_at: ms("sent-at", o.sent_at)?,
        edited_at: o.edited_at.map(|e| ms("edited-at", e)).transpose()?,
        reply_to: o.reply_to,
        thread_parent: None,
        reactions: Vec::new(),
    };
    origin
        .validate()
        .map_err(|e| format!("`{op}` refused: {}", e.0.replace('_', "-")))?;
    Ok(origin)
}

impl wit::Host for JobState {}

impl host::Host for JobState {
    fn post(&mut self, channel: String, text: String) -> wasmtime::Result<Result<(), String>> {
        self.enter("post")?;
        let checked = self
            .require_action("post", ActionKind::Post)
            .and_then(|_| self.check_text("post", &text))
            .and_then(|_| {
                self.granted_channel(&channel).ok_or_else(|| {
                    format!("`post` to `{channel}` refused: not in `read.channels`")
                })
            });
        match checked {
            Ok(channel) => self.queue("post", Action::Post { channel, text }),
            Err(e) => Ok(Err(e)),
        }
    }

    fn reply(&mut self, message: String, text: String) -> wasmtime::Result<Result<(), String>> {
        self.enter("reply")?;
        match self.message_action("reply", ActionKind::Reply, &message, Some(&text), false) {
            Ok(meta) => self.queue(
                "reply",
                Action::Reply {
                    channel: meta.channel,
                    message,
                    text,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn react(&mut self, message: String, emoji: String) -> wasmtime::Result<Result<(), String>> {
        self.enter("react")?;
        match self.message_action("react", ActionKind::React, &message, Some(&emoji), false) {
            Ok(meta) => self.queue(
                "react",
                Action::React {
                    channel: meta.channel,
                    message,
                    emoji,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn edit_own(&mut self, message: String, text: String) -> wasmtime::Result<Result<(), String>> {
        self.enter("edit-own")?;
        match self.message_action("edit-own", ActionKind::EditOwn, &message, Some(&text), true) {
            Ok(meta) => self.queue(
                "edit-own",
                Action::EditOwn {
                    channel: meta.channel,
                    message,
                    text,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn delete_own(&mut self, message: String) -> wasmtime::Result<Result<(), String>> {
        self.enter("delete-own")?;
        match self.message_action("delete-own", ActionKind::DeleteOwn, &message, None, true) {
            Ok(meta) => self.queue(
                "delete-own",
                Action::DeleteOwn {
                    channel: meta.channel,
                    message,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn post_forwarded(
        &mut self,
        channel: String,
        text: String,
        origin: wit::Origin,
    ) -> wasmtime::Result<Result<(), String>> {
        const OP: &str = "post-forwarded";
        self.enter(OP)?;
        let checked = self
            .forward_checks(OP, ActionKind::Post, &channel, Some(&text))
            .and_then(|channel| Ok((channel, to_origin(OP, origin)?)));
        match checked {
            Ok((channel, origin)) => self.queue(
                OP,
                Action::PostForwarded {
                    channel,
                    text,
                    origin,
                    files: Vec::new(),
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn edit_forwarded(
        &mut self,
        channel: String,
        source_message_id: String,
        text: String,
    ) -> wasmtime::Result<Result<(), String>> {
        const OP: &str = "edit-forwarded";
        self.enter(OP)?;
        let checked = self
            .forward_checks(OP, ActionKind::EditOwn, &channel, Some(&text))
            .and_then(|channel| check_source_id(OP, &source_message_id).map(|_| channel));
        match checked {
            Ok(channel) => self.queue(
                OP,
                Action::EditForwarded {
                    channel,
                    source_message_id,
                    text,
                    keep_files: None,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn fetch_file(
        &mut self,
        request: wit::HttpRequest,
        name: String,
        mime_type: String,
    ) -> wasmtime::Result<Result<wit::StagedFile, String>> {
        const OP: &str = "fetch-file";
        self.enter(OP)?;
        if let Err(e) = self.file_checks(OP, &name, &mime_type)? {
            return Ok(Err(e));
        }
        let room = self.file_room();
        if room == 0 {
            return Ok(Err(format!(
                "`{OP}` refused: this job's files already hold {} bytes",
                self.limits.max_job_file_bytes
            )));
        }
        let max = usize::try_from(room).unwrap_or(usize::MAX);
        match self.fetch_as(FetchMode::File { max }, request)? {
            Ok(response) => Ok(self.stage(OP, name, mime_type, response.body)),
            Err(e) => Ok(Err(e)),
        }
    }

    fn stage_file(
        &mut self,
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<wit::StagedFile, String>> {
        const OP: &str = "stage-file";
        self.enter(OP)?;
        if let Err(e) = self.file_checks(OP, &name, &mime_type)? {
            return Ok(Err(e));
        }
        Ok(self.stage(OP, name, mime_type, bytes))
    }

    fn post_forwarded_files(
        &mut self,
        channel: String,
        text: String,
        origin: wit::Origin,
        files: Vec<String>,
    ) -> wasmtime::Result<Result<(), String>> {
        const OP: &str = "post-forwarded-files";
        self.enter(OP)?;
        let checked = self
            .forward_checks(OP, ActionKind::Post, &channel, Some(&text))
            .and_then(|channel| Ok((channel, to_origin(OP, origin)?)))
            .and_then(|(channel, origin)| Ok((channel, origin, self.take_files(OP, &files)?)));
        match checked {
            Ok((channel, origin, files)) => self.queue(
                OP,
                Action::PostForwarded {
                    channel,
                    text,
                    origin,
                    files,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn edit_forwarded_files(
        &mut self,
        channel: String,
        source_message_id: String,
        text: String,
        keep: Vec<wit::Attachment>,
    ) -> wasmtime::Result<Result<(), String>> {
        const OP: &str = "edit-forwarded-files";
        self.enter(OP)?;
        let max_keep = self.limits.max_files as usize;
        let checked = self
            .forward_checks(OP, ActionKind::EditOwn, &channel, Some(&text))
            .and_then(|channel| check_source_id(OP, &source_message_id).map(|_| channel))
            .and_then(|channel| {
                if keep.len() > max_keep {
                    return Err(format!("`{OP}` refused: `keep` lists more than {max_keep} files"));
                }
                for k in &keep {
                    check_file_name(OP, &k.name)?;
                }
                Ok(channel)
            });
        match checked {
            Ok(channel) => self.queue(
                OP,
                Action::EditForwarded {
                    channel,
                    source_message_id,
                    text,
                    keep_files: Some(
                        keep.into_iter()
                            .map(|k| KeptFile {
                                name: k.name,
                                size: k.size,
                            })
                            .collect(),
                    ),
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn delete_forwarded(
        &mut self,
        channel: String,
        source_message_id: String,
    ) -> wasmtime::Result<Result<(), String>> {
        const OP: &str = "delete-forwarded";
        self.enter(OP)?;
        let checked = self
            .forward_checks(OP, ActionKind::DeleteOwn, &channel, None)
            .and_then(|channel| check_source_id(OP, &source_message_id).map(|_| channel));
        match checked {
            Ok(channel) => self.queue(
                OP,
                Action::DeleteForwarded {
                    channel,
                    source_message_id,
                },
            ),
            Err(e) => Ok(Err(e)),
        }
    }

    fn query_messages(
        &mut self,
        filter: wit::MessageFilter,
    ) -> wasmtime::Result<Result<Vec<wit::Message>, String>> {
        self.enter("query-messages")?;
        self.counters.queries += 1;
        if self.counters.queries > self.limits.max_queries {
            return Err(cap_hit(
                "query-messages",
                "queries",
                self.limits.max_queries,
            ));
        }
        Ok(self.query(filter))
    }

    fn kv_get(&mut self, key: String) -> wasmtime::Result<Result<Option<Vec<u8>>, String>> {
        self.enter("kv-get")?;
        Ok(self
            .kv_ready("kv-get", &key)
            .and_then(|_| self.kv_current("kv-get", &key)))
    }

    fn kv_set(&mut self, key: String, value: Vec<u8>) -> wasmtime::Result<Result<(), String>> {
        self.enter("kv-set")?;
        Ok(self.kv_write("kv-set", key, Some(value)))
    }

    fn kv_delete(&mut self, key: String) -> wasmtime::Result<Result<(), String>> {
        self.enter("kv-delete")?;
        Ok(self.kv_write("kv-delete", key, None))
    }

    fn http_fetch(
        &mut self,
        request: wit::HttpRequest,
    ) -> wasmtime::Result<Result<wit::HttpResponse, String>> {
        self.enter("http-fetch")?;
        self.fetch(request)
    }

    fn log(&mut self, level: wit::LogLevel, text: String) -> wasmtime::Result<()> {
        self.enter("log")?;
        let mut text = text;
        if text.len() > self.limits.max_log_bytes {
            let mut cut = self.limits.max_log_bytes;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
        }
        let level = match level {
            wit::LogLevel::Trace => LogLevel::Trace,
            wit::LogLevel::Debug => LogLevel::Debug,
            wit::LogLevel::Info => LogLevel::Info,
            wit::LogLevel::Warn => LogLevel::Warn,
            wit::LogLevel::Error => LogLevel::Error,
        };
        self.services.log(&self.ctx.installation_id, level, &text);
        Ok(())
    }

    fn now(&mut self) -> wasmtime::Result<u64> {
        self.enter("now")?;
        Ok(self.services.now_ms())
    }

    fn random(&mut self) -> wasmtime::Result<u64> {
        self.enter("random")?;
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| wasmtime::Error::msg(format!("random: {e}")))?;
        Ok(u64::from_le_bytes(bytes))
    }
}

pub fn to_wit_message(m: &Message) -> wit::Message {
    wit::Message {
        id: m.id.clone(),
        channel: m.channel.clone(),
        author: to_wit_author(&m.author),
        text: m.text.clone(),
        attachments: m
            .attachments
            .iter()
            .map(|a| wit::Attachment {
                name: a.name.clone(),
                mime_type: a.mime_type.clone(),
                size: a.size,
            })
            .collect(),
        reply_to: m.reply_to.clone(),
        thread: m.thread.clone(),
        sent_at: m.sent_at,
        edited_at: m.edited_at,
    }
}

fn to_wit_author(a: &Author) -> wit::Author {
    wit::Author {
        id: a.id.clone(),
        display_name: a.display_name.clone(),
        is_bot: a.is_bot,
    }
}

pub fn to_wit_command(c: &Command) -> wit::Command {
    wit::Command {
        name: c.name.clone(),
        args: c.args.clone(),
        message: to_wit_message(&c.message),
    }
}

pub fn to_wit_schedule(s: &Schedule) -> wit::Schedule {
    wit::Schedule {
        name: s.name.clone(),
        slot: s.slot,
    }
}

pub fn to_wit_request(r: &Request) -> wit::Request {
    wit::Request {
        id: r.id.clone(),
        requester: to_wit_author(&r.requester),
        body: r.body.clone(),
    }
}

pub fn to_wit_webhook(w: &Webhook) -> wit::Webhook {
    wit::Webhook {
        delivery_id: w.delivery_id.clone(),
        headers: w.headers.clone(),
        body: w.body.clone(),
    }
}
