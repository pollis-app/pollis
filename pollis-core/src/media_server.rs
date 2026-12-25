//! Local-loopback HTTP server for cached media.
//!
//! The webview loads media from `http://127.0.0.1:<port>/<token>/<hash>`; the per-session token, not origin checks, is the protection.
//!
//! A server because `asset://` fails for WebKitGTK `<audio>/<video>` and IPC blobs can't do HTTP Range.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, RawQuery, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::commands::{r2 as r2cmd, thumbnail};
use crate::state::AppState;
use pollis_device_cert::constant_time_eq;

/// Screenshare fan-out counters (#480), read via [`frame_fanout_counters`].
static FRAMES_SENT: AtomicU64 = AtomicU64::new(0);
static FRAMES_DROPPED: AtomicU64 = AtomicU64::new(0);

/// `(frames_sent, frames_dropped)`, relaxed loads.
pub fn frame_fanout_counters() -> (u64, u64) {
    (
        FRAMES_SENT.load(Ordering::Relaxed),
        FRAMES_DROPPED.load(Ordering::Relaxed),
    )
}

/// Send buffer for every accepted loopback socket. Frames are big (3 MB at 1080p) and the
/// pump sends one at a time; a small buffer means a stalled renderer backpressures the
/// pump within a frame or two instead of a tunable 4 MB behind it.
const FRAME_SOCKET_SNDBUF: usize = 256 * 1024;

/// The media server's listener: a `TcpListener` whose accepted sockets get a small
/// `SO_SNDBUF` (see [`FRAME_SOCKET_SNDBUF`]).
struct FrameListener(tokio::net::TcpListener);

impl axum::serve::Listener for FrameListener {
    type Io = tokio::net::TcpStream;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok((stream, addr)) => {
                    if let Err(e) =
                        socket2::SockRef::from(&stream).set_send_buffer_size(FRAME_SOCKET_SNDBUF)
                    {
                        crate::diag!("[media_server] SO_SNDBUF: {e}");
                    }
                    return (stream, addr);
                }
                Err(e) => {
                    crate::diag!("[media_server] accept: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

/// Spawn the loopback media server on an OS-assigned port; returns it.
///
/// `AppState::shutdown()` drains it gracefully so the host process can exit (#335).
pub async fn spawn(state: Arc<AppState>) -> std::io::Result<u16> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let listener = FrameListener(listener);

    let shutdown_signal = state.shutdown_signal.clone();
    let app = Router::new()
        .route("/{token}/{hash}", get(serve_media))
        // A file the composer is previewing, straight from the user's disk.
        .route("/file/{token}/{id}", get(serve_file_preview))
        // Decoded screenshare frames for the WebGL path. 3 segments so matchit can't collide with `/{token}/{hash}`.
        .route("/ws/screenshare/{token}", get(ws_screenshare))
        .with_state(state);

    tokio::spawn(async move {
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown_signal.notified().await;
            })
            .await;
        if let Err(e) = result {
            crate::diag!("[media_server] axum::serve exited: {e}");
        }
    });

    Ok(port)
}

/// The loopback URL the renderer fetches `content_hash` from.
pub(crate) async fn loopback_url(
    state: &Arc<AppState>,
    content_hash: &str,
) -> crate::error::Result<String> {
    let (port, token) = endpoint(state).await?;
    Ok(format!("http://127.0.0.1:{port}/{token}/{content_hash}"))
}

/// The loopback URL of an open file preview (`commands::staging::open_file_preview`).
pub(crate) async fn file_preview_url(state: &Arc<AppState>, id: &str) -> crate::error::Result<String> {
    let (port, token) = endpoint(state).await?;
    Ok(format!("http://127.0.0.1:{port}/file/{token}/{id}"))
}

/// The server's port and this unlock's token.
async fn endpoint(state: &Arc<AppState>) -> crate::error::Result<(u16, String)> {
    use crate::error::Error;
    let port = state
        .media_server_port
        .lock()
        .await
        .ok_or_else(|| Error::Other(anyhow::anyhow!("media server not started")))?;
    let token = state
        .media_server_token
        .lock()
        .await
        .clone()
        .ok_or_else(|| Error::Other(anyhow::anyhow!("media server token not set; not unlocked")))?;
    Ok((port, token))
}

/// The loopback server's only gate: the caller's path token must equal the
/// secret minted at unlock, compared in constant time.
///
/// One copy for every route. A missing token is a `false` too; both collapse to 403.
async fn token_ok(state: &Arc<AppState>, token: &str) -> bool {
    let Some(expected) = state.media_server_token.lock().await.clone() else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected.as_bytes())
}

/// `GET /<token>/<hash>` — serves the decrypted bytes for a cached
/// content-addressed media file. Honours single-range `Range` requests.
///
/// Reads only the chunks the response covers (#2164), off the async workers, and streams them.
/// No byte of a chunk is sent before its tag has been checked. The first chunk is checked before
/// the status line, so a damaged file is a clean error; a later chunk that fails ends the body
/// early (the connection resets) rather than send it. Either way the file is evicted, and the
/// next `get_media_url` fetches and checks the object again.
///
/// `?thumb` asks for a small still ([`thumbnail`]); a file with none is served as it is.
async fn serve_media(
    State(state): State<Arc<AppState>>,
    Path((token, hash)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    if !token_ok(&state, &token).await {
        return StatusCode::FORBIDDEN.into_response();
    }

    // An attachment id (64 hex, or a shared `v2-` id), or we never touch the FS.
    if !pollis_api::messages::is_attachment_id(&hash) {
        return StatusCode::BAD_REQUEST.into_response();
    }

    let db_key = match state.unlock.lock().await.as_ref() {
        Some(u) => zeroize::Zeroizing::new(u.db_key.to_vec()),
        None => return StatusCode::FORBIDDEN.into_response(),
    };

    // The cache stores `<hash>.<ext>.enc`; the ext only sets Content-Type.
    let (path, ext) = match r2cmd::find_cached_file(&hash) {
        Some(p) => p,
        None => return StatusCode::NOT_FOUND.into_response(),
    };

    // Header and size only; a file that is not a valid v2 file is a miss, evicted.
    let opened = {
        let (path, hash) = (path.clone(), hash.clone());
        tokio::task::spawn_blocking(move || r2cmd::open_cache_file(&path, &db_key, hash.as_bytes())).await
    };
    let mut reader = match opened {
        Ok(Ok(r)) => r,
        _ => {
            evict(path).await;
            return StatusCode::NOT_FOUND.into_response();
        }
    };

    if query.as_deref() == Some("thumb") && thumbnail::may_thumbnail(&ext) {
        let (back, rendered) = match render_thumbnail(reader).await {
            Some(r) => r,
            None => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        match rendered {
            Ok(Some((bytes, content_type))) => {
                return media_response(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, bytes.len().to_string())
                        .header(header::CONTENT_TYPE, content_type),
                    Body::from(bytes),
                );
            }
            Ok(None) => reader = back,
            Err(_) => {
                evict(path).await;
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    }

    let content_type = r2cmd::content_type_for_ext(&ext);
    let total_len = reader.len();

    let range = match requested_range(&headers, total_len) {
        Ok(r) => r,
        Err(unsatisfiable) => return *unsatisfiable,
    };
    let (start, end) = range.unwrap_or((0, total_len.saturating_sub(1)));
    let Some(body) = stream_chunks(reader, path, start, end, total_len).await else {
        return media_response(Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR), Body::empty());
    };
    ranged_response(range, total_len, content_type, body)
}

/// The single range a request asks for, `None` for the whole file, or the 416 to answer with.
/// Single range only; players never request multi-range.
fn requested_range(headers: &HeaderMap, total_len: u64) -> Result<Option<(u64, u64)>, Box<Response>> {
    let Some(range) = headers.get(header::RANGE).and_then(|h| h.to_str().ok()) else {
        return Ok(None);
    };
    parse_single_range(range, total_len).map_err(|()| {
        Box::new(media_response(
            Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total_len}")),
            Body::empty(),
        ))
    })
}

/// A 206 for `range`, or a 200 for the whole file.
fn ranged_response(
    range: Option<(u64, u64)>,
    total_len: u64,
    content_type: &str,
    body: Body,
) -> Response {
    let builder = match range {
        Some((start, end)) => Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total_len}"))
            .header(header::CONTENT_LENGTH, (end - start + 1).to_string()),
        None => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, total_len.to_string()),
    };
    media_response(
        builder
            .header(header::CONTENT_TYPE, content_type)
            .header(header::ACCEPT_RANGES, "bytes"),
        body,
    )
}

/// How much of a previewed file is in memory at a time.
const FILE_PREVIEW_CHUNK: u64 = 256 * 1024;

/// `GET /file/<token>/<id>`: a file the user attached, streamed from where it is on disk so the
/// webview can decode a poster frame without holding the file. Only ids opened with
/// `open_file_preview` exist; the URL never carries a path.
async fn serve_file_preview(
    State(state): State<Arc<AppState>>,
    Path((token, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !token_ok(&state, &token).await {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(path) = crate::commands::staging::preview_path(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(mut file) = tokio::fs::File::open(&path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total_len = match file.metadata().await {
        Ok(m) if m.is_file() => m.len(),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let range = match requested_range(&headers, total_len) {
        Ok(r) => r,
        Err(unsatisfiable) => return *unsatisfiable,
    };
    let (start, len) = range.map_or((0, total_len), |(start, end)| (start, end - start + 1));
    if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let stream = futures_util::stream::try_unfold((file, len), |(mut file, left)| async move {
        if left == 0 {
            return Ok::<_, std::io::Error>(None);
        }
        let mut buf = vec![0u8; left.min(FILE_PREVIEW_CHUNK) as usize];
        // A file truncated under us ends the body early, as an error.
        file.read_exact(&mut buf).await?;
        let left = left - buf.len() as u64;
        Ok(Some((Bytes::from(buf), (file, left))))
    });
    let content_type = r2cmd::content_type_for_name(&path.to_string_lossy());
    ranged_response(range, total_len, content_type, Body::from_stream(stream))
}

type Thumbnail = crate::error::Result<Option<(Vec<u8>, &'static str)>>;

/// Thumbnails rendered at once: each holds one full-size decode, tens of MB for a photo.
static THUMBNAILS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// The thumbnail of the image behind `reader`, which is handed back for serving the original.
/// `Err` when a chunk failed its check; the outer `None` when the render itself died.
async fn render_thumbnail(
    mut reader: r2cmd::CacheReader<std::fs::File>,
) -> Option<(r2cmd::CacheReader<std::fs::File>, Thumbnail)> {
    let _permit = THUMBNAILS.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let plain = match reader.read_all() {
            Ok(bytes) => zeroize::Zeroizing::new(bytes),
            Err(e) => return (reader, Err(e)),
        };
        let rendered = thumbnail::render(&plain);
        (reader, Ok(rendered))
    })
    .await
    .ok()
}

/// Remove a cache file that failed to open or to check; the next view fetches it again.
async fn evict(path: std::path::PathBuf) {
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(path)).await;
}

/// The bytes `start..=end` of the file behind `reader`, as a body that yields each chunk once
/// its tag has been checked. `None` when the first chunk fails (the file is evicted); a later
/// failure ends the stream with an error instead of the chunk.
async fn stream_chunks(
    mut reader: r2cmd::CacheReader<std::fs::File>,
    path: std::path::PathBuf,
    start: u64,
    end: u64,
    total_len: u64,
) -> Option<Body> {
    type Chunk = r2cmd::CacheReader<std::fs::File>;
    // Two chunks in flight: the reader stays at most one ahead of the socket.
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(2);
    let (first_tx, first_rx) = tokio::sync::oneshot::channel::<bool>();
    let first = Chunk::chunk_of(start);
    // An empty file has one empty chunk; reading it still checks the header.
    let last = if total_len == 0 { 0 } else { Chunk::chunk_of(end) };
    tokio::task::spawn_blocking(move || {
        let mut first_tx = Some(first_tx);
        for i in first..=last {
            let mut buf = Vec::new();
            let ok = reader.read_chunk(i, &mut buf).is_ok();
            // Evicted before anyone hears of the failure, so the next view fetches it again.
            if !ok {
                let _ = std::fs::remove_file(&path);
            }
            if let Some(tx) = first_tx.take() {
                let _ = tx.send(ok);
            } else if !ok {
                let _ = tx.blocking_send(Err(std::io::Error::other("media cache chunk failed its check")));
            }
            if !ok {
                return;
            }
            let base = Chunk::chunk_start(i);
            let lo = start.saturating_sub(base).min(buf.len() as u64) as usize;
            let hi = (end + 1).saturating_sub(base).min(buf.len() as u64) as usize;
            let piece = Bytes::from(buf).slice(lo..hi.max(lo));
            // The client went away: stop reading.
            if tx.blocking_send(Ok(piece)).is_err() {
                return;
            }
        }
    });
    if !first_rx.await.unwrap_or(false) {
        return None;
    }
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });
    Some(Body::from_stream(stream))
}

/// Finish a response from `serve_media` — the single place a body of decrypted
/// media bytes becomes a `Response`.
fn media_response(builder: axum::http::response::Builder, body: Body) -> Response {
    let mut resp = builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    add_no_store_headers(resp.headers_mut());
    add_cors_headers(resp.headers_mut());
    resp
}

/// Keep decrypted bytes out of the webview's own on-disk HTTP cache.
///
/// A 200 without cache directives is storable (RFC 9111 §3), and webview engines did cache decrypted media to disk.
///
/// `no-store` must be on the 206 range path too: video seeking is served from it.
///
/// `Pragma: no-cache` for HTTP/1.0-era caches, in case one is in the path.
fn add_no_store_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=0"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}

fn add_cors_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Content-Range, Content-Length, Accept-Ranges"),
    );
}

/// Parse `bytes=START-END` / `bytes=START-` / `bytes=-SUFFIX`.
///
/// `Ok(Some((start, end)))` — a satisfiable range, end inclusive.
/// `Ok(None)` — header was malformed in a way that should fall through
///   to a full 200 (per RFC 9110 §14.1.1).
/// `Err(())` — range is syntactically valid but unsatisfiable → 416.
fn parse_single_range(range_str: &str, total: u64) -> Result<Option<(u64, u64)>, ()> {
    let rest = match range_str.strip_prefix("bytes=") {
        Some(r) => r,
        None => return Ok(None),
    };
    if rest.contains(',') {
        return Ok(None);
    }
    let (start_s, end_s) = match rest.split_once('-') {
        Some(p) => p,
        None => return Ok(None),
    };
    if total == 0 {
        return Err(());
    }
    let last = total - 1;

    if start_s.is_empty() {
        let n: u64 = match end_s.parse() {
            Ok(n) => n,
            Err(_) => return Ok(None),
        };
        if n == 0 {
            return Err(());
        }
        let start = total.saturating_sub(n);
        return Ok(Some((start, last)));
    }

    let start: u64 = match start_s.parse() {
        Ok(s) => s,
        Err(_) => return Ok(None),
    };
    let end: u64 = if end_s.is_empty() {
        last
    } else {
        match end_s.parse() {
            Ok(e) => e,
            Err(_) => return Ok(None),
        }
    };
    if start > end || start > last {
        return Err(());
    }
    let end = end.min(last);
    Ok(Some((start, end)))
}

/// `GET /ws/screenshare/<token>`: WebSocket of decoded I420 frames for the WebGL renderer (#305).
///
/// One stream serves every track; the renderer dispatches by `track_key`.
async fn ws_screenshare(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    if !token_ok(&state, &token).await {
        return StatusCode::FORBIDDEN.into_response();
    }

    let fanout = Arc::clone(&state.screenshare_frame_tx);
    ws.on_upgrade(move |socket| pump_frames(socket, fanout))
}

/// Latest-frame-wins fan-out of packed video frames to the frame sockets.
///
/// One slot per track per subscriber: a producer replaces its track's slot and wakes the
/// subscriber, which sends whatever is in the slots and only then takes the next. So a
/// renderer that falls behind sees each track's newest frame, never a queue of stale ones,
/// and at most one frame per track is ever waiting on a socket. (The semantics of a
/// `tokio::sync::watch` per track, in a form a dynamic set of tracks can be awaited as one.)
pub struct FrameFanout {
    subscribers: Mutex<Vec<Arc<FrameSubscriber>>>,
}

struct FrameSubscriber {
    slots: Mutex<HashMap<String, Arc<Vec<u8>>>>,
    notify: tokio::sync::Notify,
}

impl Default for FrameFanout {
    fn default() -> Self {
        Self::new()
    }
}

/// The track key a packed frame carries in its header (`[u32 LE len][UTF-8 key]…`, see
/// `screenshare::codec::pack_frame_bytes`). Lives here, not in the `media`-gated codec, because
/// the fanout is compiled into every client (the TUI builds pollis-core without `media`).
pub(crate) fn frame_track_key(frame: &[u8]) -> Option<&str> {
    let len = u32::from_le_bytes(frame.get(0..4)?.try_into().ok()?) as usize;
    std::str::from_utf8(frame.get(4..4 + len)?).ok()
}

impl FrameFanout {
    pub fn new() -> Self {
        Self {
            subscribers: Mutex::new(Vec::new()),
        }
    }

    /// Offer a packed frame (the track key is its header) to every subscriber; a frame
    /// still waiting for the same track is replaced.
    pub fn send(&self, frame: Arc<Vec<u8>>) {
        let Some(track_key) = frame_track_key(&frame) else {
            return;
        };
        let subscribers = self.subscribers.lock().unwrap().clone();
        for sub in subscribers {
            let replaced = sub
                .slots
                .lock()
                .unwrap()
                .insert(track_key.to_string(), Arc::clone(&frame))
                .is_some();
            if replaced {
                FRAMES_DROPPED.fetch_add(1, Ordering::Relaxed);
            }
            sub.notify.notify_one();
        }
    }

    pub fn receiver_count(&self) -> usize {
        self.subscribers.lock().unwrap().len()
    }

    fn subscribe(&self) -> Arc<FrameSubscriber> {
        let sub = Arc::new(FrameSubscriber {
            slots: Mutex::new(HashMap::new()),
            notify: tokio::sync::Notify::new(),
        });
        self.subscribers.lock().unwrap().push(Arc::clone(&sub));
        sub
    }

    fn unsubscribe(&self, sub: &Arc<FrameSubscriber>) {
        self.subscribers
            .lock()
            .unwrap()
            .retain(|s| !Arc::ptr_eq(s, sub));
    }
}

impl FrameSubscriber {
    /// Wait for at least one frame, then take every track's newest.
    async fn recv(&self) -> Vec<Arc<Vec<u8>>> {
        loop {
            let taken: Vec<_> = self.slots.lock().unwrap().drain().map(|(_, f)| f).collect();
            if !taken.is_empty() {
                return taken;
            }
            self.notify.notified().await;
        }
    }
}

/// Newtype so `Bytes::from_owner` can borrow an `Arc<Vec<u8>>` without copying.
struct SharedFrame(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedFrame {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Forward frames to one WebSocket client: the newest per track, one send at a time, so a
/// slow renderer is never behind a queue (a frame it cannot take yet is replaced, not kept).
///
/// Zero-copy: every subscriber borrows the one `Arc` frame (#480).
async fn pump_frames(mut socket: WebSocket, fanout: Arc<FrameFanout>) {
    let sub = fanout.subscribe();
    'pump: loop {
        for frame in sub.recv().await {
            let payload = Bytes::from_owner(SharedFrame(frame));
            if socket.send(Message::Binary(payload)).await.is_err() {
                break 'pump;
            }
            FRAMES_SENT.fetch_add(1, Ordering::Relaxed);
        }
    }
    fanout.unsubscribe(&sub);
}

/// Fresh 32-byte hex token, rotated on unlock.
pub fn fresh_token() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_full_open_ended() {
        assert_eq!(parse_single_range("bytes=0-", 100), Ok(Some((0, 99))));
    }

    #[test]
    fn range_suffix() {
        assert_eq!(parse_single_range("bytes=-10", 100), Ok(Some((90, 99))));
        assert_eq!(parse_single_range("bytes=-200", 100), Ok(Some((0, 99))));
    }

    #[test]
    fn range_explicit() {
        assert_eq!(parse_single_range("bytes=10-19", 100), Ok(Some((10, 19))));
        assert_eq!(parse_single_range("bytes=10-200", 100), Ok(Some((10, 99))));
    }

    #[test]
    fn range_unsatisfiable() {
        assert_eq!(parse_single_range("bytes=200-300", 100), Err(()));
        assert_eq!(parse_single_range("bytes=50-10", 100), Err(()));
    }

    #[test]
    fn range_multi_falls_through() {
        assert_eq!(parse_single_range("bytes=0-10,20-30", 100), Ok(None));
    }

    #[test]
    fn token_constant_time() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    // #480: the payload must borrow the Arc's buffer in place (same address).
    #[test]
    fn shared_frame_send_is_zero_copy() {
        let frame = Arc::new(vec![1u8, 2, 3, 4, 5]);
        let src_ptr = frame.as_ptr();

        let payload = Bytes::from_owner(SharedFrame(Arc::clone(&frame)));

        assert_eq!(payload.as_ref(), &[1, 2, 3, 4, 5]);
        assert_eq!(payload.as_ptr(), src_ptr);
    }

    // The Arc lives exactly as long as some subscriber's `Bytes`.
    #[test]
    fn shared_frame_holds_and_releases_the_arc() {
        let frame = Arc::new(vec![9u8; 32]);
        assert_eq!(Arc::strong_count(&frame), 1);

        let payload = Bytes::from_owner(SharedFrame(Arc::clone(&frame)));
        assert_eq!(Arc::strong_count(&frame), 2);

        let payload2 = payload.clone();
        assert_eq!(payload2.as_ptr(), payload.as_ptr());

        drop(payload);
        drop(payload2);
        assert_eq!(Arc::strong_count(&frame), 1);
    }

    #[test]
    fn fanout_counters_are_readable() {
        // Just prove the accessor wires to the two atomics.
        let (sent, dropped) = frame_fanout_counters();
        let _ = (sent, dropped);
    }

    fn packed(track_key: &str, tag: u8) -> Arc<Vec<u8>> {
        let mut v = Vec::new();
        v.extend_from_slice(&(track_key.len() as u32).to_le_bytes());
        v.extend_from_slice(track_key.as_bytes());
        v.extend_from_slice(&[tag; 28]);
        Arc::new(v)
    }

    // Two frames for one track before the subscriber wakes: only the newer is delivered.
    #[tokio::test]
    async fn a_subscriber_that_falls_behind_gets_each_tracks_newest_frame_only() {
        let fanout = FrameFanout::new();
        let sub = fanout.subscribe();
        fanout.send(packed("a", 1));
        fanout.send(packed("a", 2));
        fanout.send(packed("b", 9));
        let mut got = sub.recv().await;
        got.sort_by(|x, y| x.as_slice().cmp(y.as_slice()));
        assert_eq!(got.len(), 2, "one slot per track");
        assert!(got
            .iter()
            .any(|f| f.as_slice() == packed("a", 2).as_slice()));
        assert!(got
            .iter()
            .any(|f| f.as_slice() == packed("b", 9).as_slice()));
        assert!(!got
            .iter()
            .any(|f| f.as_slice() == packed("a", 1).as_slice()));
        // Nothing left: the next recv parks until a new frame arrives.
        let parked = tokio::time::timeout(std::time::Duration::from_millis(50), sub.recv()).await;
        assert!(parked.is_err());
        fanout.send(packed("a", 3));
        assert_eq!(sub.recv().await.len(), 1);
    }

    #[tokio::test]
    async fn unsubscribed_sockets_stop_counting_as_receivers() {
        let fanout = FrameFanout::new();
        assert_eq!(fanout.receiver_count(), 0);
        let sub = fanout.subscribe();
        assert_eq!(fanout.receiver_count(), 1);
        fanout.unsubscribe(&sub);
        assert_eq!(fanout.receiver_count(), 0);
        // A frame with no subscriber is simply dropped on the floor.
        fanout.send(packed("a", 1));
    }

    /// Bring up the real server over a real cached file and return
    /// `(base_url, content_hash)`.
    async fn serving_one_cached_file() -> (String, String) {
        use crate::commands::pin::UnlockState;

        const USER: &str = "media-server-headers";
        let db_key = vec![7u8; 32];
        // 64 hex chars, or `serve_media` rejects it.
        let content_hash = "b".repeat(64);

        let state = Arc::new(AppState::new_with_parts(
            crate::config::Config::for_test().expect("test config"),
            Arc::new(crate::keystore::InMemoryKeystore::new()),
        ));
        *state.unlock.lock().await = Some(UnlockState {
            user_id: USER.to_string(),
            db_key: zeroize::Zeroizing::new(db_key.clone()),
            account_id_key: zeroize::Zeroizing::new(vec![9u8; 32]),
        });
        let token = fresh_token();
        *state.media_server_token.lock().await = Some(token.clone());

        let dir = r2cmd::test_cache_root().join(USER);
        crate::private_fs::create_dir_all(&dir).expect("cache dir");
        r2cmd::set_cache_user(Some(USER));
        let plaintext = vec![0xABu8; 4096];
        let encrypted = r2cmd::cache_encrypt(&plaintext, &db_key, content_hash.as_bytes())
            .expect("cache encrypt");
        std::fs::write(dir.join(format!("{content_hash}.png.enc")), &encrypted)
            .expect("write cache file");

        let port = spawn(state).await.expect("spawn media server");
        (format!("http://127.0.0.1:{port}/{token}"), content_hash)
    }

    /// The composer's poster grabber streams the user's own file: ranges and the whole body are
    /// right, only an open id under the right token is served, and closing or locking ends it.
    #[tokio::test]
    async fn a_file_preview_streams_until_it_is_closed_or_locked() {
        use crate::commands::staging;

        let state = Arc::new(AppState::new_with_parts(
            crate::config::Config::for_test().expect("test config"),
            Arc::new(crate::keystore::InMemoryKeystore::new()),
        ));
        *state.media_server_token.lock().await = Some(fresh_token());
        let port = spawn(state.clone()).await.expect("spawn media server");
        *state.media_server_port.lock().await = Some(port);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a clip #1 100%.MP4");
        let bytes: Vec<u8> = (0..FILE_PREVIEW_CHUNK * 2 + 77).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let client = reqwest::Client::new();
        let get = |url: String, range: Option<&'static str>| {
            let mut req = client.get(url);
            if let Some(r) = range {
                req = req.header(reqwest::header::RANGE, r);
            }
            async move { req.send().await.expect("request") }
        };

        let open = staging::open_file_preview(&path, &state).await.unwrap();
        assert!(!open.url.contains("clip"), "the URL must not carry the file's name");

        let full = get(open.url.clone(), None).await;
        assert_eq!(full.status().as_u16(), 200);
        assert_no_store("preview 200", full.headers());
        assert_eq!(full.headers()["content-type"], "video/mp4");
        // Without this the poster's canvas is tainted and `toBlob` throws.
        assert_eq!(full.headers()["access-control-allow-origin"], "*");
        assert_eq!(full.bytes().await.unwrap(), bytes);

        // Across a chunk boundary.
        let ranged = get(open.url.clone(), Some("bytes=262100-262200")).await;
        assert_eq!(ranged.status().as_u16(), 206);
        assert_eq!(ranged.bytes().await.unwrap(), bytes[262100..=262200]);
        assert_eq!(get(open.url.clone(), Some("bytes=9999999-")).await.status().as_u16(), 416);

        let wrong_token = format!("http://127.0.0.1:{port}/file/nope/{}", open.id);
        assert_eq!(get(wrong_token, None).await.status().as_u16(), 403);

        assert!(staging::close_file_preview(&open.id));
        assert_eq!(get(open.url, None).await.status().as_u16(), 404);

        let again = staging::open_file_preview(&path, &state).await.unwrap();
        staging::discard_all_staged();
        assert_eq!(get(again.url, None).await.status().as_u16(), 404);
    }

    /// A file no message could carry is refused before anything serves it. Sparse, so 5 GB costs
    /// no disk.
    #[tokio::test]
    async fn a_file_preview_refuses_an_oversized_file_and_a_directory() {
        use crate::commands::staging;

        let state = Arc::new(AppState::new_with_parts(
            crate::config::Config::for_test().expect("test config"),
            Arc::new(crate::keystore::InMemoryKeystore::new()),
        ));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.mp4");
        std::fs::File::create(&path).unwrap().set_len(5 * 1024 * 1024 * 1024).unwrap();

        let err = staging::open_file_preview(&path, &state).await.unwrap_err().to_string();
        assert!(err.contains("over the attachment limit"), "{err}");
        let err = staging::open_file_preview(dir.path(), &state).await.unwrap_err().to_string();
        assert!(err.contains("not a regular file"), "{err}");
    }

    /// The webview must not keep a copy: both the 200 and the 206 (video seek) carry `no-store`.
    // The guard is held across awaits on purpose: it only keeps the cache tests apart, on a
    // current-thread runtime.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn decrypted_bytes_are_never_storable_by_the_webview() {
        let _serial = r2cmd::serialise_cache_tests();
        let (base, hash) = serving_one_cached_file().await;
        let client = reqwest::Client::new();

        let full = client
            .get(format!("{base}/{hash}"))
            .send()
            .await
            .expect("full-body request");
        assert_eq!(full.status().as_u16(), 200);
        assert_no_store("200", full.headers());
        assert_eq!(full.bytes().await.expect("body").len(), 4096);

        let ranged = client
            .get(format!("{base}/{hash}"))
            .header(reqwest::header::RANGE, "bytes=0-127")
            .send()
            .await
            .expect("range request");
        assert_eq!(
            ranged.status().as_u16(),
            206,
            "the fixture must actually exercise the range path"
        );
        assert_no_store("206", ranged.headers());
        assert_eq!(ranged.bytes().await.expect("body").len(), 128);

        // The 416 goes through the same funnel.
        let unsatisfiable = client
            .get(format!("{base}/{hash}"))
            .header(reqwest::header::RANGE, "bytes=99999-")
            .send()
            .await
            .expect("unsatisfiable range request");
        assert_eq!(unsatisfiable.status().as_u16(), 416);
        assert_no_store("416", unsatisfiable.headers());
    }

    /// `?thumb` shrinks a photo, leaves other files alone, and evicts a damaged one.
    // See `decrypted_bytes_are_never_storable_by_the_webview` for the guard.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn a_thumbnail_is_small_unstorable_and_checked() {
        let _serial = r2cmd::serialise_cache_tests();
        let (base, not_an_image) = serving_one_cached_file().await;
        let dir = r2cmd::test_cache_root().join("media-server-headers");
        let mut photo = Vec::new();
        image::RgbImage::from_fn(4000, 3000, |x, y| image::Rgb([x as u8, y as u8, 7]))
            .write_to(&mut std::io::Cursor::new(&mut photo), image::ImageFormat::Jpeg)
            .unwrap();
        let hash = "c".repeat(64);
        let path = dir.join(format!("{hash}.jpg.enc"));
        let mut sealed = r2cmd::cache_encrypt(&photo, &[7u8; 32], hash.as_bytes()).unwrap();
        std::fs::write(&path, &sealed).unwrap();

        let resp = reqwest::get(format!("{base}/{hash}?thumb")).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert_no_store("thumb", resp.headers());
        let img = image::load_from_memory(&resp.bytes().await.unwrap()).unwrap();
        assert_eq!((img.width(), img.height()), (683, 512));

        // The viewer's URL still serves the original, byte for byte.
        let full = reqwest::get(format!("{base}/{hash}")).await.unwrap();
        assert_eq!(full.bytes().await.unwrap(), photo);

        // Nothing to render: the file itself.
        let same = reqwest::get(format!("{base}/{not_an_image}?thumb")).await.unwrap();
        assert_eq!(same.bytes().await.unwrap(), vec![0xABu8; 4096]);

        sealed[crate::commands::r2::CACHE_HEADER_LEN + 1] ^= 1;
        std::fs::write(&path, &sealed).unwrap();
        let bad = reqwest::get(format!("{base}/{hash}?thumb")).await.unwrap();
        assert_eq!(bad.status().as_u16(), 500);
        assert!(!path.exists(), "a damaged file is evicted");
    }

    /// Ranges read only what they cover, and no byte of a chunk that fails its check is ever
    /// sent (#2164). One test, since the cache's ambient user is process-wide.
    // See `decrypted_bytes_are_never_storable_by_the_webview` for the guard.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn ranges_stream_checked_chunks_and_damaged_files_are_evicted() {
        let _serial = r2cmd::serialise_cache_tests();
        const CHUNK: usize = crate::commands::r2::CHUNK_PLAIN;
        let (base, _) = serving_one_cached_file().await;
        let db_key = vec![7u8; 32];
        let dir = r2cmd::test_cache_root().join("media-server-headers");
        let client = reqwest::Client::new();
        let put = |n: char, file: &[u8]| {
            let hash = n.to_string().repeat(64);
            let path = dir.join(format!("{hash}.mp4.enc"));
            crate::private_fs::create_dir_all(&dir).expect("cache dir");
            std::fs::write(&path, file).expect("write cache file");
            (hash, path)
        };
        let get = |hash: &str, range: Option<&str>| {
            let mut req = client.get(format!("{base}/{hash}"));
            if let Some(r) = range {
                req = req.header(reqwest::header::RANGE, r);
            }
            req.send()
        };

        let plaintext: Vec<u8> = (0..(4 * CHUNK + 999)).map(|i| (i % 251) as u8 ^ (i >> 9) as u8).collect();
        let sealed = |hash: &str| r2cmd::cache_encrypt(&plaintext, &db_key, hash.as_bytes()).unwrap();
        let total = plaintext.len();

        // Whole body, a range across a chunk boundary, the last byte, a suffix.
        let (good, _) = put('c', &sealed(&"c".repeat(64)));
        let full = get(&good, None).await.unwrap();
        assert_eq!(full.status().as_u16(), 200);
        assert_eq!(full.bytes().await.unwrap(), plaintext);
        let cases = [
            (format!("bytes={}-{}", CHUNK - 10, CHUNK + 10), CHUNK - 10, CHUNK + 10),
            (format!("bytes={}-{}", total - 1, total - 1), total - 1, total - 1),
            (format!("bytes={}-", 4 * CHUNK), 4 * CHUNK, total - 1),
            ("bytes=-5000".to_string(), total - 5000, total - 1),
            (format!("bytes=0-{}", CHUNK - 1), 0, CHUNK - 1),
        ];
        for (range, s, e) in cases {
            let resp = get(&good, Some(&range)).await.unwrap();
            assert_eq!(resp.status().as_u16(), 206, "{range}");
            assert_eq!(
                resp.headers().get(reqwest::header::CONTENT_RANGE).unwrap().to_str().unwrap(),
                format!("bytes {s}-{e}/{total}")
            );
            assert_eq!(resp.bytes().await.unwrap(), &plaintext[s..=e], "{range}");
        }

        // A damaged chunk past the range: the range still serves.
        let hash_d = "d".repeat(64);
        let mut damaged = sealed(&hash_d);
        let chunk3 = crate::commands::r2::CACHE_HEADER_LEN + 3 * (CHUNK + 16) + 7;
        damaged[chunk3] ^= 1;
        let (hash_d, path_d) = put('d', &damaged);
        let resp = get(&hash_d, Some("bytes=0-99")).await.unwrap();
        assert_eq!(resp.bytes().await.unwrap(), &plaintext[..100]);

        // A range that reaches it: the chunks before it may arrive, the damaged one never does,
        // the response ends in an error, and the file is evicted. The server resets the
        // connection, so the error can surface before the headers are read, or in the body.
        let mut got = Vec::new();
        let mut failed = false;
        match get(&hash_d, Some(&format!("bytes={}-", 2 * CHUNK))).await {
            Err(_) => failed = true,
            Ok(mut body) => {
                assert_eq!(body.status().as_u16(), 206);
                loop {
                    match body.chunk().await {
                        Ok(Some(c)) => got.extend_from_slice(&c),
                        Ok(None) => break,
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
            }
        }
        assert!(failed, "the body must end in an error, not complete");
        assert!(got.len() <= CHUNK, "nothing past the last good chunk: got {} bytes", got.len());
        assert_eq!(&got[..], &plaintext[2 * CHUNK..2 * CHUNK + got.len()]);
        assert!(!path_d.exists(), "a file that failed its check is evicted");

        // Damage in the first chunk served: a clean 500, nothing sent, evicted.
        let mut first = sealed(&"e".repeat(64));
        first[crate::commands::r2::CACHE_HEADER_LEN + 1] ^= 1;
        let (hash_e, path_e) = put('e', &first);
        let resp = get(&hash_e, None).await.unwrap();
        assert_eq!(resp.status().as_u16(), 500);
        assert!(resp.bytes().await.unwrap().is_empty());
        assert!(!path_e.exists());

        // A v1 file, the wrong key's file, and a truncated one are misses, evicted.
        let mut v1 = vec![0x11u8; 12];
        v1.extend_from_slice(&[0x22u8; 4096 + 16]);
        let (hash_f, path_f) = put('f', &v1);
        assert_eq!(get(&hash_f, None).await.unwrap().status().as_u16(), 404);
        assert!(!path_f.exists(), "a v1 file is evicted");
        let other = r2cmd::cache_encrypt(&plaintext, &[1u8; 32], "a".repeat(64).as_bytes()).unwrap();
        let (hash_a, _) = put('a', &other);
        assert_eq!(get(&hash_a, None).await.unwrap().status().as_u16(), 500, "another key");
        let full_file = sealed(&"9".repeat(64));
        let (hash_9, path_9) = put('9', &full_file[..full_file.len() - 16]);
        assert_eq!(get(&hash_9, None).await.unwrap().status().as_u16(), 404, "truncated");
        assert!(!path_9.exists());

        // An empty file: a 200 with no body, and a range on it is unsatisfiable.
        let empty = r2cmd::cache_encrypt(&[], &db_key, "8".repeat(64).as_bytes()).unwrap();
        let (hash_8, _) = put('8', &empty);
        let resp = get(&hash_8, None).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert!(resp.bytes().await.unwrap().is_empty());
        assert_eq!(get(&hash_8, Some("bytes=0-")).await.unwrap().status().as_u16(), 416);
    }

    fn assert_no_store(which: &str, headers: &reqwest::header::HeaderMap) {
        let cache_control = headers
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(
            cache_control.contains("no-store"),
            "the {which} response is storable: Cache-Control was {cache_control:?}"
        );
        assert_eq!(
            headers
                .get(reqwest::header::PRAGMA)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache"),
            "the {which} response lost its Pragma fallback"
        );
    }

    /// What one request costs the handler, by file size and range (#2164). Ad hoc, release only:
    /// `cargo test --release -p pollis-core --lib -- --ignored bench_serve_media --nocapture`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn bench_serve_media() {
        use crate::commands::pin::UnlockState;
        const USER: &str = "media-server-bench";
        const MIB: u64 = 1024 * 1024;
        let db_key = vec![7u8; 32];
        let state = Arc::new(AppState::new_with_parts(
            crate::config::Config::for_test().expect("test config"),
            Arc::new(crate::keystore::InMemoryKeystore::new()),
        ));
        *state.unlock.lock().await = Some(UnlockState {
            user_id: USER.to_string(),
            db_key: zeroize::Zeroizing::new(db_key.clone()),
            account_id_key: zeroize::Zeroizing::new(vec![9u8; 32]),
        });
        let token = fresh_token();
        *state.media_server_token.lock().await = Some(token.clone());
        let dir = r2cmd::test_cache_root().join(USER);
        crate::private_fs::create_dir_all(&dir).expect("cache dir");
        r2cmd::set_cache_user(Some(USER));
        let port = spawn(state).await.expect("spawn media server");
        let client = reqwest::Client::new();
        for (n, size) in [(1u8, MIB), (2, 20 * MIB), (3, 100 * MIB)] {
            let hash = format!("{n}").repeat(64);
            let plaintext: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let encrypted = r2cmd::cache_encrypt(&plaintext, &db_key, hash.as_bytes()).expect("encrypt");
            std::fs::write(dir.join(format!("{hash}.mp4.enc")), &encrypted).expect("write");
            let url = format!("http://127.0.0.1:{port}/{token}/{hash}");
            let mid = size / 2;
            let cases = [
                ("first byte (Range 0-0)", Some("bytes=0-0".to_string()), 1),
                ("1 MiB Range in the middle", Some(format!("bytes={mid}-{}", (mid + MIB - 1).min(size - 1))), MIB.min(size - mid)),
                ("last 64 KiB", Some(format!("bytes=-{}", 64 * 1024)), 64 * 1024),
                ("full body", None, size),
            ];
            for (name, range, want) in cases {
                let mut times = Vec::new();
                for _ in 0..9 {
                    let mut req = client.get(&url);
                    if let Some(r) = &range {
                        req = req.header(reqwest::header::RANGE, r.as_str());
                    }
                    let t = std::time::Instant::now();
                    let body = req.send().await.expect("send").bytes().await.expect("body");
                    times.push(t.elapsed());
                    assert_eq!(body.len() as u64, want);
                }
                times.sort();
                println!("BENCH serve {:>3} MiB | {name}: {:.2} ms", size / MIB, times[4].as_secs_f64() * 1e3);
            }
        }
    }

    /// Structural half: every body `serve_media` returns comes from `media_response`.
    #[test]
    fn serve_media_never_builds_a_response_body_itself() {
        let source = include_str!("media_server.rs");
        let start = source
            .find("async fn serve_media(")
            .expect("serve_media must exist");
        let end = source[start..]
            .find("\n/// Finish a response from `serve_media`")
            .expect("media_response must follow serve_media");
        let body = &source[start..start + end];
        assert!(
            !body.contains(".body("),
            "`serve_media` builds a response body directly. Every response it returns carries \
             (or describes) decrypted media bytes, and `media_response` is what attaches \
             `Cache-Control: no-store` to them — a body built anywhere else is a path the \
             webview may cache to disk."
        );
    }
}
