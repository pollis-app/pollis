# Loopback Media Server

A small axum HTTP server bound to `127.0.0.1:<os-assigned-port>`
(`pollis-core/src/media_server.rs`), spawned at startup and shut down via
`AppState::shutdown()`'s graceful-drain signal. It is how large/decoded media
bytes reach the WebView **without** riding Tauri's IPC `Channel` — per-frame JS
dispatch stalls on V8 GC, so bulk media is served over loopback instead. Three
token-gated routes (same secret, 403 on anything else):

- **`GET /{token}/{hash}`** (`serve_media`) — the decrypted bytes of a cached
  media file (`{hash}` is the attachment's object id — `v2-` + the ciphertext's SHA-256 since #2109, a random file id for older files; for public
  objects and emoji it is still a content digest), honouring single-range `Range` requests.
  Since #2164 it reads only the chunks a response covers (cache format v2, below), off the
  async workers, and streams them; no byte of a chunk is sent before its tag checks. The
  first chunk is checked before the status line, so a damaged file is a 500; a later bad chunk
  ends the body early. Either way the file is evicted, and a file that is not valid v2 (a v1
  file, say) is a 404 and evicted, so the next `get_media_url` fetches and checks it again.
  `?thumb` returns a small still instead (`commands/thumbnail.rs`: shorter side 512 px, EXIF
  orientation applied, RGB colour profile kept, at most two rendered at once, nothing written
  to disk). Chat and gallery tiles ask for it through `frontend/src/utils/thumbnailUrl.ts`,
  because a webview keeps every drawn image decoded at the file's own size: a 4000x3000 photo
  in a 96px tile holds 47 MB. GIFs, animated or small images, and anything Rust cannot decode
  are served as they are. The viewer always loads the original.
- **`GET /file/{token}/{id}`** (`serve_file_preview`) — a file the user has just attached,
  streamed from where it is on disk (Range supported, 256 KiB in memory at a time), so the
  composer can decode a video's poster without holding the video. `{id}` comes from
  `open_file_preview`; the URL never carries a path, and the id dies on close or lock.
- **`GET /ws/screenshare/{token}`** (`ws_screenshare`) — a WebSocket that streams
  **decoded video frames** — remote screen shares and cameras, and the sharer's
  own previews — as binary messages (packed I420, the `pack_frame_bytes` wire
  format). The renderer uploads the Y/U/V planes into a WebGL
  YUV→RGB shader — the transport the `rustwebrtc` PoC proved sustains 1080p60+
  where per-frame Tauri IPC `Channel` dispatch stalled on V8 GC (#305 Phase 1).
  One frame stream serves every track; the renderer dispatches by the `track_key`
  in each frame header. (The per-frame IPC `Channel` it replaced,
  `subscribe_screen_share_frames`, is gone.)

All three routes gate on the one `token_ok` helper — a constant-time compare against
the secret minted at unlock, where a missing token counts the same as a wrong one
— so a route added later cannot pick up a subtly different rule.

Three subsystems write into the one content-addressed cache and are served by
the same `GET /{token}/{hash}` route without it knowing which: message
attachments (`commands::r2::get_media_url`), custom emoji
(`commands::emoji::get_emoji_url`), and — since #874 — public profile objects,
i.e. avatars and group icons (`commands::r2::get_public_file_url`). The first two
build their URL with `media_server::loopback_url`, which errors when the port or
token is missing. `get_public_file_url` keeps its own copy on purpose: it returns
an EMPTY string in that case, because the frontend treats empty as "fall back to
the byte path" and an error as a failure. Do not fold it in. The route
resolves a hash by scanning for `<hash>.<ext>.enc`, so a new producer needs no
server change at all; what it needs is a content-addressed name, which is why
avatars had to stop living at a mutable `avatars/{user_id}` key first.

Mobile has no loopback server: `commands::avatar::get_avatar_path` writes small
square renditions of the hash-checked avatar to the app's cache directory
instead (see `commands.md` → "Profile pictures"). Like custom emoji there, they
are public objects and stay cached across launches; `endSession()` wipes them.
Desktop's copy stays encrypted at rest; mobile's relies on the OS sandbox and
file protection, the same as its emoji cache.

## Saving an attachment out of the app

The loopback route is for RENDERING. "Save attachment as…" does not use it:
`commands::r2::save_media_to_path` downloads, decrypts, verifies the plaintext
SHA-256 carried in the attachment reference (`sha256`), and writes the file itself, so the bytes never round-trip through the
webview.

That is not only a bandwidth point. An attachment is a file a stranger sent, and
when the renderer fetched the loopback URL and wrote it with the fs plugin, the
file landed on disk with **no provenance marker** — no `com.apple.quarantine` on
macOS, no `Zone.Identifier` stream on Windows. Gatekeeper, SmartScreen, Office's
Protected View and the script-host warnings all key on exactly that marker, so
every one of them stood down for anything saved out of Pollis. `pollis-core/src/downloads.rs`
writes the bytes and applies the marker in **one** function
(`write_downloaded_file`) precisely so a future save path cannot do the first
without the second, and the export paths (`commands::export`,
`commands::export_fetch`) use it for the attachments they write out. There is
deliberately **no** `LSFileQuarantineEnabled` backstop in `src-tauri/Info.plist`:
that key stamps every file the process writes, including the bundle the in-app
updater installs, and a bundle stamped by Pollis itself is translocated on its
next Finder launch and can never update again. Releases that shipped the key
left such bundles behind; `commands::install_kind` removes Pollis's own stamp
(never a browser's) from the standard install locations at startup and before an
update, and reports `translocated_healed` so the update screen asks for a
relaunch rather than the Finder move. Linux has no enforced equivalent and the
function says so (`Marking::Unsupported`) rather than reporting a success it did
not achieve.

The command's target path goes through the same `PathScope` gate as every other
path-taking command (see `.codesight/wiki/commands.md`).

This fits the "media is Rust-first" architecture (see [overview.md](./overview.md)):
the renderer's WebRTC is intentionally unused; IPC carries UI events only, never
media bytes.

## Images a webview can't decode

iPhones store photos as HEIC, which WebKitGTK (Linux) and WebView2 (Windows) cannot draw. Two halves:

- **Sender:** every mobile photo-library pick passes `COMPATIBLE_PICK` (`mobile/lib/pickerOptions.ts`), so iOS hands over JPEG (and H.264 for HEVC video) instead of copying the original. `mobile/tests/picker-compatible.test.ts` fails on a picker without it.
- **Receiver:** when an image whose type only some webviews decode (`MAY_NOT_DECODE` in `AttachmentDisplay`: HEIC/HEIF, TIFF, AVIF) fails to render after its one retry, it shows as the ordinary file card, with name, size and Download, never an `err` tile, so photos already sent as HEIC can still be saved and opened in the OS viewer. macOS decodes HEIC, so it still shows inline there. Other types keep the blurhash / `err` path, since their failure means missing bytes, not an unsupported format. `e2e/undecodable-image.spec.ts`.

## Video posters (#1837)

Every video tile shows a still frame before it is played, on every client, without downloading the video where avoidable. Before this, mobile drew an empty tile and desktop captured a frame on the receiver from the decrypted video, which on macOS left blank, borderless space.

**The sender makes the poster; it travels in the encrypted envelope.** The sending client decodes one frame (about 0.5 s in, or a tenth of a shorter clip) with its platform decoder and hands it to the core as base64 (`OutgoingAttachment.poster`, or the `poster` argument of `upload_media` / `upload_media_staged` for the Vault). `pollis-core/src/commands/poster.rs` decodes it, takes the 4x3 blurhash and the frame's size (the video's displayed aspect), and re-encodes a JPEG of at most 320 px a side that must fit `POSTER_MAX_JPEG_BYTES` (12 KiB): lower quality first, then a smaller edge, else no poster and only the blurhash. `PosterJpeg` has no other constructor, so an over-cap poster is unrepresentable. One message carries at most `POSTER_ENVELOPE_BUDGET` (96 KiB) of poster text across its attachments, keeping the envelope well inside the 256 KiB a pin, Vault blob, history-transfer row or pending edit allows. The outbox stores the poster with the bytes (`outbox_attachment.poster`), so the waiting row already draws it, and writes it as `pv` beside `bh`, `w` and `h`. Like everything in the envelope it is MLS-encrypted; the DS never sees it. A frame that will not decode never fails a send.

Why platform decoders and not Rust: a Rust frame grab needs an H.264 *and* HEVC decoder (iPhones record HEVC), meaning ffmpeg/libav or similar on five targets, with its licensing and cross-compile cost. Every client already ships a decoder: desktop's webview (`captureVideoPoster`), and on mobile AVAssetImageGenerator / MediaMetadataRetriever through the app's own `PollisVideoFrame` native module (`modules/pollis-native/ios/PollisVideoFrame.mm`, `…/android/…/PollisVideoFrameModule.kt`, JS `mobile/lib/media/videoFrame.ts`), which returns the JPEG in memory and writes no file. The bounding, blurhash and wire format are Rust, one path for all of them.

**Wire compatibility.** `pv` is one more optional key in the `_att` entry. Every parser picks the keys it knows (desktop `parseContent`, mobile `parseContent`, the core's search text, export and attachment refs), so builds from before #1837 ignore it; `pollis-core/src/commands/messages/outbox.rs` tests `pv_is_invisible_to_clients_that_predate_it`. Receivers accept `pv` only as plain base64 up to 64 KiB (`posterOf`), and draw it as a `data:image/jpeg` URI (allowed by the desktop CSP's `img-src data:`; mobile draws it with `cachePolicy="memory"`). A Vault text edit carries `pv` over like `bh`.

**Receivers, in order** (desktop `AttachmentDisplay`, mobile `lib/media/videoPoster.ts` + `AttachmentTile`): the sender's `pv`; a pending send's own frame; for a message from an older sender, a frame decoded here from the file, which is fetched for that only when it is at most `LEGACY_POSTER_MAX_BYTES` (25 MiB) or already on disk; the blurhash; else a filled placeholder (`bg-surface-high` on desktop, `semantic.raised` on mobile) with the play glyph. Never blank space. Desktop's chat thumb is 96 px tall at the video's aspect (64–172 px wide); the grid stays square. Tiles expose what they drew (desktop `data-poster`, mobile a `video-poster-<pv|local|blurhash|placeholder>` probe).

**A local decode is made once (#1894).** The frame decoded for a video with no `pv` goes through the same `poster::from_frame_b64` (`save_local_video_poster(content_hash, frame)`), and the bounded JPEG, blurhash and size are saved in the local encrypted DB's `video_poster_cache` table, keyed by the attachment's content hash. Every later render reads it first (`get_local_video_poster(content_hash)`) and fetches and decodes nothing on a hit, even for a file over the 25 MiB cap that was once on disk. The rules are one pure function on each client (`frontend/src/utils/localVideoPoster.ts`, a copy in `mobile/lib/media/localVideoPoster.ts`, held equal by a mobile test): a video that has `pv` never reads or writes the table; a failed save still draws the decoded frame. A tile drawn from the saved row reports `saved` (desktop `data-poster="saved"`, mobile `video-poster-saved`) instead of `local`, which is how `e2e/video-posters.spec.ts` and `mobile/.maestro/two-client/video-posters/2-posters.yaml` prove a reopened chat decodes nothing. The rows are device-local, never sent anywhere, and go with the database on a wipe, a logout that deletes data, account deletion or an identity reset (a fresh DB key). The table's CHECKs refuse a JPEG over `POSTER_MAX_JPEG_BYTES` and an empty size.

**Why desktop's capture failed on macOS** (reproduced in a bare WKWebView with H.264 and HEVC clips): two separate WebKit traps. (1) From the loopback media server, the `<video>` had no `crossOrigin`, so drawing it tainted the canvas and `toBlob` threw a `SecurityError`, swallowed until the 5 s timeout; the server already sends `Access-Control-Allow-Origin: *`, so `crossOrigin = "anonymous"` fixes it. (2) From a `blob:` URL (the sender's composer), `seeked` fires before the frame can be painted, so the canvas came out fully transparent: a black JPEG and a black blurhash, which read as an empty dark tile. The capture now waits for `requestVideoFrameCallback` after the seek (with a 1.5 s fallback for a webview without it) and refuses an all-transparent draw. On top of that the receiver only ever captured after the user had opened the video, and the tile had a transparent background.

Tests: `pollis-core` `poster` and `outbox` unit tests (bounds, budget, round trip, old format, the saved poster and its wipe), `db::local` upgrade test, `e2e/video-posters.spec.ts`, `frontend/tests/local-video-poster.test.ts`, `mobile/tests/video-posters.test.ts`, and the two-client device run `mobile/scripts/maestro-video-posters.sh` (dev-DS peer `pollis-tui/examples/video_poster_peer.rs`: a video with a poster, one without, then checks the phone's own `pv`).

## Every media response is `no-store` (#1000)

The plaintext this server hands out must not end up in the WebView's own
on-disk HTTP cache — a cache the app does not own, does not know the location
of, and never clears (the media-cache wipe on logout reaches
`media-cache/<user>/`, not WebKitGTK's or WebView2's store).

A 200 carrying `Content-Type` and `Content-Length` and **no** cache directives
is storable by default (RFC 9111 §3), which is exactly what `serve_media` used
to return, so every image, audio clip and video the user opened was eligible to
be written to disk in the clear by the engine. Every response now carries
`Cache-Control: no-store, no-cache, must-revalidate, max-age=0` plus
`Pragma: no-cache`.

Structurally, not by discipline: `serve_media` builds no response bodies
itself. All three exits (200, 206, 416) hand a half-built `Builder` to
`media_response`, which is the single place the cache directives and the CORS
headers are attached. The **206 matters as much as the 200** — video seeking is
served entirely from the range path, so directives attached only to the full
body would leave every scrubbed video in the engine's cache.
`decrypted_bytes_are_never_storable_by_the_webview` asserts the headers on real
HTTP responses from a real spawned server, and
`serve_media_never_builds_a_response_body_itself` keeps the funnel from growing
a second exit.

## Cache file format v2 (#2164)

`commands/r2/media_cache.rs`. A 28-byte header, `"PMC2" ‖ nonce (12) ‖ chunk size (u32 LE,
256 KiB) ‖ plaintext length (u64 LE)`, then each 256 KiB chunk as `ciphertext ‖ tag`
(AES-256-GCM on ring). Chunk `i`'s nonce is the header nonce with `i` XORed into its first four
bytes, and the whole header is every chunk's associated data, so a truncated, extended,
reordered or spliced file, or an edited header, fails. An empty file has one empty chunk, so
its header is authenticated too. Key: HKDF-SHA256(salt `pollis-media-cache-v2`, DB key,
info = content hash). The readers also require the file's size to match the header.

v1 (one AEAD message per file, `[nonce][ciphertext][tag]`) has no reader any more. Every
unlock empties the cache, so v1 files do not outlive an upgrade; any left over are misses:
`get_media_url` / `get_public_file_url` / `get_emoji_url` check a hit's shape
(`r2::cached_and_valid`) and evict and refetch one that is not v2, and `serve_media` does the
same. Every writer goes through `r2::write_cache_file`: sealed a chunk at a time into
`<file>.tmp` in the blocking pool, then renamed.

The first view opens the downloaded object in the buffer it arrived in
(`r2::decrypt_chunked_in_place`; `r2_get_url` reserves the clamped `Content-Length`), so it
holds one full-size buffer, not two, and does all its crypto in the blocking pool; the name,
every chunk tag and the plaintext digest are checked before anything is returned or cached.

## The per-user cache directory is a validated id, never a path

Layout: `<app_data_dir>/media-cache/<user_id>/<hash>.<ext>.enc`, with `_anon/`
for the pre-sign-in window. The `<user_id>` segment is the id the Delivery
Service returned from `verify-otp` — a server-chosen string on the **untrusted**
side of the security model — and `set_pin`, `unlock`, `logout` and
`delete_account` hand it to
`commands::r2::clear_media_cache(CacheScope::User(id))`, which empties that
directory with `remove_dir_all` per entry. `Path::join` with an absolute
component *replaces* the base and `..` walks out of it, so a DS answering
`{"user_id": "/home/alice"}` used to have the mandatory set-PIN step empty the
home directory.

Two layers stop it, and they are the same check so they cannot drift:

- **Chokepoint.** `commands::auth::accept_server_user_id` validates the id the
  moment it is decoded — `util::is_safe_id`: `[A-Za-z0-9_-]{1,64}`, one plain
  path component, so no separator, no `.`/`..`, no empty string. A malformed id
  ends the sign-in before anything is written to `accounts.json` or the
  keystore. It is a shape check rather than a strict ULID parse so accounts
  whose id predates the ULID scheme keep working.
- **At the join.** `r2::user_cache_dir(root, user)` is the only way an id
  becomes a cache path (`media_cache_dir`, `clear_media_cache`,
  `find_cached_file_for_user` all go through it) and returns `None` for
  anything `is_safe_id` rejects — "no such directory", which every caller
  already treats as "nothing there". `remove_dir_contents` and
  `enforce_cache_cap_to` additionally canonicalize their target and refuse to
  delete anywhere that is not the cache root (wipe-everything) or strictly
  inside it (per-user wipe, eviction), so a future caller building its own path
  cannot re-open the hole. `db::local::user_db_path` applies the same check to
  `pollis_<user_id>.db`.

`commands::r2::tests` drives `clear_media_cache` with `"/tmp/…"`, `"../…"`,
`""`, `".."` against a real root and checks a sibling directory outside it
survives; `commands::auth::server_user_id_is_not_a_path` runs `verify_otp`
against an in-process hostile DS and checks the sign-in ends with nothing
persisted (plus a positive control that a plain id gets past the check).

## The cache cap is enforced on writes, never on window focus (#930)

The cache is capped at 500 MB and evicted oldest-mtime-first
(`commands::r2::enforce_cache_cap`). **Every path that adds bytes calls it
immediately after its write** — attachments, emoji and public profile objects
alike — and that is the only thing that drives it.

It used to run on `WindowEvent::Focused(true)` as well, to catch files copied
into the directory from outside. That cost a full walk of the cache directory on
every alt-tab: work proportional to months of accumulated media rather than to
anything the user just did, and once #874 had removed the seven focus-time IPC
calls it was the only thing left happening on focus. A cache nobody is writing
to cannot grow past its cap, so the external-tamper case is still caught — at
the next write, which is the first moment it can matter.

There is deliberately **no public `enforce_cache_cap_now()`**; it existed only
as the focus hook's entry point. Two guards in `commands::r2`'s test module keep
it that way, and `cache_dir_walks()` (test builds only) counts directory walks
so "this path does not stat the whole cache" is assertable as a number rather
than a stopwatch. Note that CLAUDE.md's no-periodic-polling rule rules out the
obvious alternative: a timer is not the answer, cache mutation is.

## A DS-chosen download URL is origin-checked and size-capped

Every R2 access is a URL the **DS** picks (`POST /v1/r2/presign`) which the client
then fetches unauthenticated. Two things about that were taken on trust:

- **Where it points.** The presigned URL was used verbatim, so a compromised or
  impersonated DS could aim a `get` at attacker-controlled bytes or a `put` at
  an exfiltration endpoint. `commands::r2::PresignedUrl` is now the only thing
  the request builders accept, and its only constructor checks the URL's origin
  (`scheme://host[:port]`, userinfo discarded) against `config.r2_endpoint` and
  `config.r2_public_url`. An unconfigured build allows nothing.
- **How much it sends.** The body was read with `resp.bytes()` — fully resident —
  and only then measured against the caller's ceiling, so a URL that streams
  forever is an OOM kill that no downstream check ever reaches. `r2_get_url` now
  takes the cap as an argument, streams with `chunk()`, and returns `Ok(None)`
  the moment the cap would be exceeded, dropping the response mid-body. Caps:
  `MEDIA_CACHE_MAX_FILE_BYTES` for public objects and `download_file`,
  `EMOJI_MAX_BYTES` for emoji, `R2_MAX_DOWNLOAD_BYTES` (512 MiB) for attachment
  ciphertext, which is buffered whole to be decrypted and re-hashed.

The shared reqwest builder (`pollis_relay::http::http_client_builder`, which
`pollis-core` re-exports) also carries a 10s `connect_timeout` and a 30s
`read_timeout`. `reqwest`'s default is no timeout at all, so a peer that finished
the handshake and then went silent held the caller — and a pooled connection —
indefinitely. The read deadline is per-read inactivity rather than a whole-request
one on purpose: the same client fetches 100 MiB attachments, and a total deadline
generous enough for those over a slow link would not be a deadline.

Tests: `commands::r2::tests` (origin refusals including userinfo/suffix/scheme
tricks; a local stub that streams 64 MiB is abandoned at a 32 KiB cap, and a body
under its cap still arrives whole) and `pollis_relay::http::deadline_tests` (a
black-hole peer ends as a timeout instead of hanging).

## Latest-frame-wins, zero-copy frame fan-out (#480)

Decoded video frames reach every connected frame socket through
`media_server::FrameFanout`: **one slot per track per subscriber**. A producer
(the remote drain task, or a local pump's self-preview) replaces its track's slot
and wakes the subscriber; the subscriber's `pump_frames` loop takes every track's
newest frame, sends them one at a time, and only then takes the next batch. So a
renderer that falls behind sees each track's newest frame, never a queue of stale
ones, and at most one frame per track is ever waiting on a socket — the
semantics of a `tokio::sync::watch` per track, in a form a dynamic set of tracks
can be awaited as one. (A `broadcast::channel(8)` used to sit here: at 1080p30 its
eight slots plus the loopback socket buffers were a 250–500 ms reservoir
whenever the WebKit main thread was busy.) Every accepted socket also gets a
small `SO_SNDBUF` (`FrameListener`), so a stalled reader backpressures the pump
within a frame or two rather than 4 MB later.

Each send is **zero-copy**: the decoded I420 frame lives once behind the
`Arc<Vec<u8>>` shared across all subscribers, and
`Bytes::from_owner(SharedFrame(arc))` (axum 0.8) hands axum a `Bytes` that
*borrows* that shared buffer rather than memcpy-ing a full-resolution frame per
subscriber per frame. The `Arc` refcount — not a copy — is what fans the frame
out; the frame's memory frees exactly when the last subscriber's `Bytes` drops.

`SharedFrame` is a thin newtype wrapping the `Arc<Vec<u8>>` only because
`Bytes::from_owner` requires `AsRef<[u8]>`, which `Arc<Vec<u8>>` does not impl
directly (`AsRef<Vec<u8>>` yes, `AsRef<[u8]>` no).

Two process-wide relaxed atomic counters make the behaviour measurable:
`FRAMES_SENT` (frames handed to a socket, one per client per frame) and
`FRAMES_DROPPED` (frames replaced in a slot before a socket took them), read via
`frame_fanout_counters()`.

What arrives on the socket is also bounded at the source: a tile reports the
size it draws at and whether it is visible (`set_video_wants`, see
[commands.md](./commands.md)); a remote track nobody shows is paused at the SFU
and nothing is packed for it, and a track drawn small is packed small. On the
renderer side `screenShareSession` notifies the stats hook at most twice a
second and only when fps or dimensions changed, and `RemoteVideoTile` keeps one
WebGL context per canvas (freed, with `WEBGL_lose_context`, on unmount), a
backing store no larger than 2× its CSS box, and repacks padded strides.

## Mobile: no loopback server

A sandboxed React Native app cannot serve or fetch `http://127.0.0.1`
(App Transport Security, Android cleartext rules), so mobile takes the
file-path route instead: the uniffi bridge's `get_media_path(r2Key, contentHash, sha256, keyScope, contentType, destDir)`
decrypts the R2 object to `<cacheDirectory>/pollis-media/<content_hash>` (the file
id) and returns a
`file://` path. Since #2166 it goes through `r2::media_to_file`, which keeps the
same encrypted cache desktop does (format v2 above, per user, under the PIN-sealed
DB key, in `<data dir>/media-cache/`, set at `init_pollis`, 500 MB cap): a view of
a cached file decrypts it chunk by chunk into the sandbox file with no request, a
copy that does not open is evicted and refetched, and the same unlock, `set_pin`,
logout and account-deletion wipes empty it; `mobile/lib/media/cache.ts` ref-counts it (`useMediaUri`).
The last release does not unlink at once: the file joins the
`MEDIA_RETAIN_MAX` (32) most recently released, so a tile that remounts — a
Vault Chat ↔ Media switch, a message row scrolled back into view — reads its
path synchronously (`peekMediaUri`) and `MediaImage` draws it on the first
frame with no blurhash and no fade. Before this every remount decrypted again
and played the placeholder (the hook started at `uri: null`, the file was
already unlinked, and `cachePolicy="none"` kept no decoded copy). The
bookkeeping is pure (`mobile/lib/media/store.ts`, `tests/media-store.test.ts`):
the oldest kept file beyond the bound is unlinked, a file in use never is, a
consumer that leaves mid-decrypt leaves the file kept rather than leaked, and
`trimMediaCache()` unlinks every kept file on lock and whenever the app goes to
the background (`startMediaRetention`, root layout). `MediaImage` uses
expo-image's **memory** cache only (never its disk cache); trims and sign-out
clear it with `Image.clearMemoryCache()`. Sign-out (`clearMediaCache`) still
wipes the directory and forgets everything.

The full-screen media viewer (`mobile/app/media.tsx`, #1248) adds a second,
NAMED copy of those same decrypted bytes under `pollis-media/named/<hash>/`
(`resolveNamedMediaUri` / `useNamedMediaUri`): the sender's filename plus an
extension, because AVPlayer (expo-video, expo-audio), the iOS photo library
and the share sheet all type a file by its extension and the hash file has
none. It is a local `copyAsync`, never a fetch, ref-counted and unlinked the
same way; Save to photos (expo-media-library, add-only) and Share
(expo-sharing) read from it.

The viewer's pager is virtualised for rolls of hundreds (#1492): only the page
on screen and one each side are mounted. An image page holds a `useMediaUri`
reference while mounted, so neighbours decrypt ahead of a swipe and a page that
scrolls further away drops its reference (the file is then kept, bounded, as
above); a video page takes its named copy only while on screen. The Vault's grid
is a virtualised list too, so a large vault never decrypts every tile at once,
and its cells are the chat's own `AttachmentTile` at a fixed square `box`, so a
picture has the same corners, frame, blurhash and sensitive cover in both views.

Desktop has the same rule: `getMediaUrl` already de-duplicated per object, and
`peekMediaUrl` (`frontend/src/services/r2-upload.ts`) answers an already
resolved URL synchronously, so `AttachmentDisplay` and the Vault's
`MediaGalleryView` tile start from it and a remount draws the image on its first
render. The gallery tile has the chat card's shape (0.5rem, no frame, blurhash
placeholder) in both skins; Playwright `e2e/vault-media-tiles.spec.ts`.

## A failed tile is never sticky (#1826)

A fetch that failed (network drop, a DS or R2 hiccup) used to leave its tile on
"Image unavailable" (mobile) or "failed to load" (desktop row and spotlight)
until it remounted, even after the same file loaded elsewhere. Recovery is
event-driven, never a timer or a poll:

- **The cache announces every success per content hash.** Mobile's store
  (`mobile/lib/media/store.ts`) calls `subscribe(hash)` listeners after each
  successful decrypt; desktop's `createMediaUrlCache`
  (`frontend/src/services/mediaUrlCache.ts`, behind `getMediaUrl` /
  `peekMediaUrl` / `subscribeMediaResolved` in `r2-upload.ts`) does the same
  after each `get_media_url`, and `announceMediaLoaded` adds an `<img>` /
  `<video>` that actually drew (the spotlight, a row), which also covers a URL
  that was already resolved.
- **Only a failed consumer listens, and only while failed.** Mobile's
  `startMediaTile` (`mobile/lib/media/tile.ts`, run by `useMediaUri` and
  `useNamedMediaUri`) subscribes on failure; the first announce releases the
  failed attempt's reference and re-acquires, which the cache answers at once
  from the file the other consumer holds. Every attempt is one acquire and one
  release with the generation it started in, so a sign-out clear still makes a
  stale release a no-op. Desktop's `AttachmentDisplay` and `MediaSpotlight`
  subscribe in an effect keyed on their `error` / `failed` state and take the
  announced URL. Unmount (and recovery) unsubscribes.
- **A remount asks again.** A failed fetch is dropped from the in-flight map on
  both platforms, so the next mount peeks (instant if the file is held or kept)
  and otherwise fetches afresh; nothing remembers the failure.

Tests: `mobile/tests/media-recovery.test.ts`, `frontend/tests/media-recovery.test.ts`
(a failed resolve, then a resolve elsewhere, leaves the tile rendered; a remount
re-asks). Device tier: Playwright `e2e/media-recovery.spec.ts` (the IPC mock's
`failMediaKeys` / `__tauriFailMedia` fail `get_media_url` for one key) and Maestro
`flows/media-recovery.yaml` (Android airplane mode; iOS has no network switch in
Maestro, so it covers the online render only).

---
_Back to [index.md](./index.md)_
