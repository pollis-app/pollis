use serde::{Deserialize, Serialize};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use crate::error::{Error, Result};
use crate::state::AppState;

mod media_cache;
pub(crate) mod media_crypto;
mod stream;
pub use media_cache::{
    cache_decrypt, cache_encrypt, cache_file_len, cache_seal, open_cache_file, CacheReader,
};
pub(crate) use media_cache::{looks_valid as cache_file_looks_valid, store_cache_file};
pub use media_cache::{CHUNK as CHUNK_PLAIN, HEADER_LEN as CACHE_HEADER_LEN};
pub(crate) use stream::{Sealing, StreamUpload};

// Media cache: encrypted at rest (HKDF of `db_key`), decrypted by `media_server` on demand.

/// Hard cap on total cache size before LRU eviction kicks in.
const MEDIA_CACHE_MAX_BYTES: u64 = 500 * 1024 * 1024;

/// Per-file cap; larger files skip the cache and use the byte path. Every attachment an upload
/// may make fits (#2166): at 100 MiB against a 104 MiB upload cap, a file in between was fetched
/// and checked, dropped, then fetched again over the byte path.
pub const MEDIA_CACHE_MAX_FILE_BYTES: u64 = pollis_api::broker::R2_MEDIA_MAX_BYTES;
const _: () = assert!(MEDIA_CACHE_MAX_FILE_BYTES >= pollis_api::broker::R2_MEDIA_MAX_BYTES);

/// Hard ceiling on how many bytes any single R2 download may buffer, enforced
/// mid-transfer by [`r2_get_url`].
/// A memory-safety bound: a hostile DS-chosen URL could otherwise stream forever.
pub const R2_MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Set once at app startup from the Tauri shim (`app_data_dir()`).
static MEDIA_CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Private tempdir parent of the test cache root, so a broken guard escapes only into it.
#[cfg(test)]
static TEST_CACHE_TEMP: OnceLock<PathBuf> = OnceLock::new();

#[cfg(test)]
pub(crate) fn test_cache_temp() -> &'static Path {
    TEST_CACHE_TEMP.get_or_init(|| crate::util::process_temp_dir("pollis-media-cache"))
}

/// The one cache root every test shares; tests scope by user directory.
#[cfg(test)]
pub(crate) fn test_cache_root() -> &'static Path {
    let root = MEDIA_CACHE_DIR.get_or_init(|| test_cache_temp().join("media-cache"));
    let _ = crate::private_fs::create_dir_all(root);
    root
}

/// `CACHE_DIR_WALKS`, the ambient cache user and the shared test root are process-global: every
/// test that sweeps the cache or serves from it holds this.
#[cfg(test)]
pub(crate) fn serialise_cache_tests() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: StdMutex<()> = StdMutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Per-user cache scope (each user has its own `db_key`); `_anon` before sign-in.
static CURRENT_CACHE_USER: StdMutex<Option<String>> = StdMutex::new(None);

pub fn set_cache_user(user_id: Option<&str>) {
    if let Ok(mut guard) = CURRENT_CACHE_USER.lock() {
        *guard = user_id.map(|s| s.to_string());
    }
}

/// Per-hash locks so concurrent callers share one download.
static IN_FLIGHT: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();

fn in_flight() -> &'static StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    IN_FLIGHT.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Initialise the on-disk media cache directory once; later calls are ignored.
pub fn set_media_cache_dir(path: PathBuf) {
    let _ = MEDIA_CACHE_DIR.set(path);
}

fn media_cache_dir() -> Result<PathBuf> {
    let root = MEDIA_CACHE_DIR
        .get()
        .ok_or_else(|| Error::Other(anyhow::anyhow!("media cache dir not initialised")))?;
    let user = CURRENT_CACHE_USER
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(|| "_anon".to_string());
    let path = user_cache_dir(root, &user).ok_or_else(|| {
        Error::Other(anyhow::anyhow!("media cache user is not a valid id; refusing to scope the cache"))
    })?;
    let _ = crate::private_fs::create_dir_all(&path);
    Ok(path)
}

/// `<root>/<user>` — the ONLY way a user id becomes a cache directory.
/// Rejects any id that is not one plain path component, so nothing escapes the root.
fn user_cache_dir(root: &Path, user: &str) -> Option<PathBuf> {
    if !crate::util::is_safe_id(user) {
        return None;
    }
    let path = root.join(user);
    if path.parent() != Some(root) {
        return None;
    }
    Some(path)
}

/// Where `dir` sits relative to the cache root, after canonicalizing both.
#[derive(Debug, PartialEq, Eq)]
enum CacheRootRelation {
    /// `dir` IS the root.
    Root,
    /// `dir` is a strict descendant of the root.
    Inside,
    /// Anything else, including "cannot tell".
    Outside,
}

fn relation_to_cache_root(root: &Path, dir: &Path) -> CacheRootRelation {
    let (Ok(root), Ok(dir)) = (root.canonicalize(), dir.canonicalize()) else {
        return CacheRootRelation::Outside;
    };
    if dir == root {
        CacheRootRelation::Root
    } else if dir.starts_with(&root) {
        CacheRootRelation::Inside
    } else {
        CacheRootRelation::Outside
    }
}

/// Map a MIME type to a file extension. Falls back to `bin`.
pub(crate) fn ext_for_content_type(ct: &str) -> &'static str {
    CACHE_TYPES
        .iter()
        .find(|(types, _)| types.contains(&ct))
        .map_or(FALLBACK_EXT, |(_, ext)| ext)
}

/// The content types the cache names, by the extension it gives them. One table for the writer
/// ([`ext_for_content_type`]) and the lookup ([`CACHE_EXTS`]), so a file one names the other
/// finds (#2166).
const CACHE_TYPES: [(&[&str], &str); 15] = [
    (&["image/png"], "png"),
    (&["image/jpeg"], "jpg"),
    (&["image/gif"], "gif"),
    (&["image/webp"], "webp"),
    (&["image/avif"], "avif"),
    (&["image/svg+xml"], "svg"),
    (&["video/mp4"], "mp4"),
    (&["video/webm"], "webm"),
    (&["video/quicktime"], "mov"),
    (&["audio/mpeg"], "mp3"),
    (&["audio/mp4", "audio/x-m4a", "audio/m4a"], "m4a"),
    (&["audio/webm"], "weba"),
    (&["audio/ogg"], "ogg"),
    (&["audio/wav", "audio/x-wav"], "wav"),
    (&["audio/flac"], "flac"),
];

/// The extension of any other content type.
const FALLBACK_EXT: &str = "bin";

/// Every extension a cache file can have: [`CACHE_TYPES`]' and the fallback.
const CACHE_EXTS: [&str; 16] = {
    let mut exts = [FALLBACK_EXT; 16];
    let mut i = 0;
    while i < CACHE_TYPES.len() {
        exts[i] = CACHE_TYPES[i].1;
        i += 1;
    }
    exts
};

/// Whether a file of `len` bytes is cached; a larger one takes the byte path.
fn fits_media_cache(len: u64) -> bool {
    len <= MEDIA_CACHE_MAX_FILE_BYTES
}

/// Whether `target` is a usable cache file. One that is not (a v1 file from before #2164, or a
/// damaged one) is removed, so the caller fetches the object again; the cache is disposable.
pub(crate) async fn cached_and_valid(target: &Path) -> bool {
    let path = target.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if !path.exists() {
            return false;
        }
        if cache_file_looks_valid(&path) {
            return true;
        }
        let _ = std::fs::remove_file(&path);
        false
    })
    .await
    .unwrap_or(false)
}

/// Whether `content_hash` has a usable cache file; see [`cached_and_valid`].
pub(crate) async fn is_cached(content_hash: &str) -> bool {
    match find_cached_file(content_hash) {
        Some((path, _)) => cached_and_valid(&path).await,
        None => false,
    }
}

/// Write `plaintext` to the cache file `target`, off the async workers (#2164). Every cache
/// writer goes through here.
pub(crate) async fn write_cache_file(target: &Path, plaintext: Vec<u8>, db_key: Vec<u8>, content_hash: &str) -> Result<u64> {
    let path = target.to_path_buf();
    let info = content_hash.to_string();
    tokio::task::spawn_blocking(move || store_cache_file(&path, &plaintext, &db_key, info.as_bytes()))
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("cache write task: {e}")))?
}

/// `pub(crate)` so `commands::emoji` shares the cache and its naming scheme.
pub(crate) fn cache_file_path(content_hash: &str, content_type: &str) -> Result<PathBuf> {
    let dir = media_cache_dir()?;
    let ext = ext_for_content_type(content_type);
    Ok(dir.join(format!("{content_hash}.{ext}.enc")))
}

/// Map a file extension back to a Content-Type; inverse of `ext_for_content_type`.
pub fn content_type_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "weba" => "audio/webm",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

/// Locate the encrypted cache file for a hash, with its inner extension.
pub fn find_cached_file(content_hash: &str) -> Option<(PathBuf, String)> {
    let dir = media_cache_dir().ok()?;
    find_cached_file_in(&dir, content_hash)
}

/// [`find_cached_file`] for a NAMED user, never the ambient one or `_anon` (#1000).
pub(crate) fn find_cached_file_for_user(user_id: &str, content_hash: &str) -> Option<(PathBuf, String)> {
    let root = MEDIA_CACHE_DIR.get()?;
    find_cached_file_in(&user_cache_dir(root, user_id)?, content_hash)
}

/// The cache file for `content_hash` in `dir`, by stat of the few names a writer can give it
/// ([`CACHE_EXTS`]), not a scan of the directory (#2166). Only an attachment id or content
/// digest is ever joined into a path.
fn find_cached_file_in(dir: &Path, content_hash: &str) -> Option<(PathBuf, String)> {
    if !pollis_api::messages::is_attachment_id(content_hash) {
        return None;
    }
    CACHE_EXTS.iter().find_map(|ext| {
        let path = dir.join(format!("{content_hash}.{ext}.enc"));
        path.is_file().then(|| (path, (*ext).to_string()))
    })
}

/// Remove `user_id`'s cached copy of `content_hash` once its last reference is deleted (#1491).
pub(crate) fn evict_cached_file_for_user(user_id: &str, content_hash: &str) {
    if !pollis_api::messages::is_attachment_id(content_hash) {
        return;
    }
    let Some(root) = MEDIA_CACHE_DIR.get() else {
        return;
    };
    let Some(dir) = user_cache_dir(root, user_id) else {
        return;
    };
    while let Some((path, _)) = find_cached_file_in(&dir, content_hash) {
        if std::fs::remove_file(&path).is_err() {
            return;
        }
    }
}

/// Counts full walks of the media-cache directory, so #930 is assertable (test-only).
#[cfg(any(test, feature = "test-harness"))]
static CACHE_DIR_WALKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times the media-cache directory has been walked in this process.
#[cfg(any(test, feature = "test-harness"))]
pub fn cache_dir_walks() -> u64 {
    CACHE_DIR_WALKS.load(std::sync::atomic::Ordering::Relaxed)
}

#[inline]
fn note_cache_dir_walk() {
    #[cfg(any(test, feature = "test-harness"))]
    CACHE_DIR_WALKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Evict oldest-mtime first until under the cap. Called on cache writes, never on focus (#930).
fn enforce_cache_cap(dir: &Path) {
    enforce_cache_cap_to(dir, MEDIA_CACHE_MAX_BYTES);
}

/// Shrink the cache to at most `target_bytes`, oldest first.
fn enforce_cache_cap_to(dir: &Path, target_bytes: u64) {
    note_cache_dir_walk();
    // Only a per-user directory under the root is a legitimate target.
    let Some(root) = MEDIA_CACHE_DIR.get() else {
        return;
    };
    if relation_to_cache_root(root, dir) != CacheRootRelation::Inside {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };

    let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        // Ignore in-progress writes.
        if path.extension().is_some_and(|e| e == "tmp") {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let size = meta.len();
        total += size;
        files.push((path, size, mtime));
    }

    if total <= target_bytes {
        return;
    }

    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, size, _) in files {
        if total <= target_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

// No `enforce_cache_cap_now()`: the cap belongs to the write path (#930).

/// Sum of cached file sizes, to gate downloads before writing.
pub fn cache_total_bytes() -> u64 {
    note_cache_dir_walk();
    let dir = match media_cache_dir() {
        Ok(d) => d,
        Err(_) => return 0,
    };
    let entries = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(_) => return 0,
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

/// Which slice of the media cache a wipe covers; named by the caller so ordering cannot matter.
#[derive(Clone, Copy, Debug)]
pub enum CacheScope<'a> {
    /// One user's cache directory (logout, both unlock paths).
    User(&'a str),
    /// The whole cache root, including `_anon`.
    Everything,
}

/// Wipe the media cache, keeping the root. Never resolves through the ambient user.
pub fn clear_media_cache(scope: CacheScope<'_>) {
    note_cache_dir_walk();
    let root = match MEDIA_CACHE_DIR.get() {
        Some(r) => r,
        // No cache root installed (tui, headless, tests).
        None => return,
    };
    match scope {
        CacheScope::User(user_id) => {
            // `join` with an absolute component would REPLACE the root.
            if let Some(dir) = user_cache_dir(root, user_id) {
                remove_dir_contents(root, &dir);
            }
        }
        CacheScope::Everything => remove_dir_contents(root, root),
    }
}

/// Empty `dir`, refusing anything not at or under the cache root.
fn remove_dir_contents(root: &Path, dir: &Path) {
    if relation_to_cache_root(root, dir) == CacheRootRelation::Outside {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // Under `CacheScope::Everything` the entries are the per-user
        // directories, so a plain `remove_file` there would delete nothing.
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UploadResult {
    pub key: String,
    pub url: String,
}

pub async fn download_file(
    key: String,
    state: &Arc<AppState>,
) -> Result<Vec<u8>> {
    let get_url = presign_r2(state, "get", &key).await?;
    let overlay = state.overlay_handle();
    // The owned `Vec` conversion happens here, not in `r2_get_url` (#915).
    match r2_get_url(overlay.as_deref(), &get_url, MEDIA_CACHE_MAX_FILE_BYTES).await? {
        Some(bytes) => Ok(bytes.to_vec()),
        None => Err(Error::Other(anyhow::anyhow!(
            "object {key} is over the {MEDIA_CACHE_MAX_FILE_BYTES}-byte download cap"
        ))),
    }
}

// Public objects: cleartext, content-addressed keys (immutable and self-verifying).

/// Upload a public object under a content-addressed key `{prefix}/{sha256}.{ext}`.
pub async fn upload_public_file(
    prefix: String,
    data: Vec<u8>,
    content_type: String,
    state: &Arc<AppState>,
) -> Result<UploadResult> {
    if data.len() as u64 > pollis_api::broker::R2_PUBLIC_IMAGE_MAX_BYTES {
        return Err(Error::Other(anyhow::anyhow!(
            "image is {} bytes; the limit is {} bytes",
            data.len(),
            pollis_api::broker::R2_PUBLIC_IMAGE_MAX_BYTES
        )));
    }
    let hash = hex::encode(sha256_bytes(&data));
    let ext = ext_for_content_type(&content_type);
    let key = format!("{}/{hash}.{ext}", prefix.trim_matches('/'));

    let put_url =
        presign_r2_with_length(state, "put", &key, Some(data.len() as u64)).await?;
    let overlay = state.overlay_handle();
    r2_put_url(overlay.as_deref(), &put_url, data, &content_type).await?;
    let url = format!("{}/{}", state.config.r2_endpoint.trim_end_matches('/'), key);
    Ok(UploadResult { key, url })
}

/// The sha256 a content-addressed public key commits to, plus its extension.
/// `None` for a legacy mutable key, which cannot be cached.
fn public_key_digest(key: &str) -> Option<(String, String)> {
    let name = key.rsplit('/').next()?;
    let (hash, ext) = name.rsplit_once('.')?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return None;
    }
    Some((hash.to_string(), ext.to_string()))
}

/// Resolve a public object to a loopback HTTP URL the webview can use directly
/// as `<img src>`, caching the bytes on disk encrypted at rest.
/// Returns `""` when it cannot be served that way; the frontend uses the byte path.
pub async fn get_public_file_url(key: String, state: &Arc<AppState>) -> Result<String> {
    let Some((content_hash, ext)) = public_key_digest(&key) else {
        return Ok(String::new());
    };

    let port = *state.media_server_port.lock().await;
    let token = state.media_server_token.lock().await.clone();
    let (Some(port), Some(token)) = (port, token) else {
        return Ok(String::new());
    };
    let url = format!("http://127.0.0.1:{port}/{token}/{content_hash}");

    if is_cached(&content_hash).await {
        return Ok(url);
    }

    let content_type = content_type_for_ext(&ext);
    let target = cache_file_path(&content_hash, content_type)?;

    let get_url = presign_r2(state, "get", &key).await?;
    let overlay = state.overlay_handle();
    // Over the per-file cap: empty sentinel, transfer aborted at the cap.
    let Some(bytes) = r2_get_url(overlay.as_deref(), &get_url, MEDIA_CACHE_MAX_FILE_BYTES).await?
    else {
        return Ok(String::new());
    };

    // Public objects are unencrypted, so verify the bytes match their address.
    let actual = hex::encode(sha256_bytes(&bytes));
    if actual != content_hash {
        return Err(Error::Other(anyhow::anyhow!(
            "public object {key} failed its content-hash check (got {actual}); \
             refusing to render substituted bytes"
        )));
    }

    let db_key = {
        let guard = state.unlock.lock().await;
        match guard.as_ref() {
            Some(u) => u.db_key.to_vec(),
            None => {
                return Err(Error::Other(anyhow::anyhow!(
                    "cannot cache a public object without an active unlock"
                )))
            }
        }
    };
    let dir = media_cache_dir()?;
    crate::private_fs::create_dir_all(&dir)
        .map_err(|e| Error::Other(anyhow::anyhow!("create cache dir: {e}")))?;
    write_cache_file(&target, bytes, db_key, &content_hash).await?;

    enforce_cache_cap(&dir);
    Ok(url)
}

// Media upload: one shared object per distinct file, sealed under a key only
// the plaintext yields (#2109, `shared_files`), once the DS turns it on; until
// then v1 under the conversation's ring (#1382). The DS holds no key material.

/// The `_att` reference version of a shared object (#2109): `v: 2`, no `kv`.
pub const SHARED_ATTACHMENT_VERSION: u8 = 2;

#[derive(Debug, Serialize, Deserialize)]
pub struct MediaUploadResult {
    pub key: String,
    pub url: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: usize,
    /// The object id, named for the `_att` `hash` wire field: `v2-` + the
    /// SHA-256 of the stored ciphertext for a shared object (#2109), a random
    /// file id for v1 (#1382).
    pub content_hash: String,
    /// The `_att` reference version: [`SHARED_ATTACHMENT_VERSION`] (written as
    /// `v`, no `kv`) while the DS's shared-upload switch is on, else `1` (`kv`).
    pub version: u8,
    /// v1: which ring key sealed it (`0` for a Vault file). `0` and unused for
    /// a shared object.
    pub key_version: i64,
    /// SHA-256 of the plaintext, hex; never sent to the DS. For a v2 object
    /// it is also what the file key is derived from, so it travels only inside
    /// the end-to-end encrypted reference.
    pub sha256: String,
    pub blurhash: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// A video's poster JPEG, base64 (#1837): the `_att` `pv` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
}

/// Which key an existing attachment is sealed under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttachmentKeyScope {
    /// A channel or DM attachment: ring key `key_version` of its conversation.
    Conversation {
        conversation_id: String,
        key_version: i64,
    },
    /// A Vault attachment, under the account's Vault file root.
    Vault,
    /// A shared object (#2109, `_att` `v: 2`): the key comes from the
    /// plaintext digest the reference carries, in a channel, a DM or the Vault.
    Content,
}

/// Where a NEW upload is going, which decides the key a v1 upload is sealed
/// under. A shared object (#2109) needs neither.
pub(crate) enum UploadScope {
    /// A channel or DM: the newest key of its MLS conversation's ring.
    Conversation(String),
    /// The user's own Vault.
    Vault,
}

/// The ring key (and its version) a new v1 upload to `scope` must use.
/// The MLS group behind `conversation_id`, and whether it came from the process's channel
/// cache (#2166). Ingest fills that cache for every channel it opens, so a v1 attachment in an
/// opened conversation needs no DS round trip to find its key ring; a miss asks the DS once and
/// is remembered. A wrong group can only yield a key that does not open the file, so a caller
/// that fails with a cached group forgets it and asks again ([`fresh_conversation_group`]).
async fn conversation_group(state: &Arc<AppState>, conversation_id: &str) -> Result<(String, bool)> {
    if let Some(group) = crate::commands::messages::cached_channel_group(conversation_id) {
        return Ok((group, true));
    }
    Ok((fresh_conversation_group(state, conversation_id).await?, false))
}

/// [`conversation_group`] from the DS, replacing whatever was remembered.
async fn fresh_conversation_group(state: &Arc<AppState>, conversation_id: &str) -> Result<String> {
    crate::commands::messages::forget_channel_group(conversation_id);
    let group = crate::commands::mls::ds_reads::resolve_mls_group(state, conversation_id).await?;
    crate::commands::messages::remember_channel_group(conversation_id, &group);
    Ok(group)
}

async fn upload_ring_key(
    state: &Arc<AppState>,
    scope: &UploadScope,
) -> Result<(i64, zeroize::Zeroizing<[u8; 32]>)> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    match scope {
        UploadScope::Conversation(conversation_id) => {
            let (mls_id, cached) = conversation_group(state, conversation_id).await?;
            match crate::commands::file_keys::upload_key(state, &mls_id, &user_id).await {
                Err(_) if cached => {
                    let mls_id = fresh_conversation_group(state, conversation_id).await?;
                    crate::commands::file_keys::upload_key(state, &mls_id, &user_id).await
                }
                other => other,
            }
        }
        UploadScope::Vault => Ok((
            0,
            crate::commands::vault::vault_file_root_key(state, &user_id).await?,
        )),
    }
}

/// The ring key a v1 attachment was sealed under (#1382).
/// The ring key a v1 attachment in `scope` was sealed under, and whether a cached group found it
/// (so a file that then fails to open is retried with the group asked afresh).
async fn download_ring_key(
    state: &Arc<AppState>,
    scope: &AttachmentKeyScope,
    fresh: bool,
) -> Result<(zeroize::Zeroizing<[u8; 32]>, bool)> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    match scope {
        AttachmentKeyScope::Content => Err(Error::Other(anyhow::anyhow!(
            "a shared object has no ring key"
        ))),
        AttachmentKeyScope::Conversation {
            conversation_id,
            key_version,
        } => {
            let (mls_id, cached) = if fresh {
                (fresh_conversation_group(state, conversation_id).await?, false)
            } else {
                conversation_group(state, conversation_id).await?
            };
            match crate::commands::file_keys::key_at_version(state, &mls_id, &user_id, *key_version).await {
                Ok(key) => Ok((key, cached)),
                Err(_) if cached => {
                    let mls_id = fresh_conversation_group(state, conversation_id).await?;
                    let key =
                        crate::commands::file_keys::key_at_version(state, &mls_id, &user_id, *key_version).await?;
                    Ok((key, false))
                }
                Err(e) => Err(e),
            }
        }
        AttachmentKeyScope::Vault => {
            Ok((crate::commands::vault::vault_file_root_key(state, &user_id).await?, false))
        }
    }
}

fn parse_hex32(what: &str, value: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(value)
        .map_err(|e| Error::Other(anyhow::anyhow!("invalid {what}: {e}")))?;
    bytes
        .try_into()
        .map_err(|_| Error::Other(anyhow::anyhow!("{what} must be 32 hex bytes")))
}

/// Plaintext an in-memory upload seals (a link preview's thumbnail).
enum Plaintext {
    Owned(Vec<u8>),
}

impl Plaintext {
    fn as_slice(&self) -> &[u8] {
        match self {
            Plaintext::Owned(v) => v,
        }
    }

    /// Release this call's hold so the PUT does not run with both buffers resident.
    fn release(self) {
        drop(self);
    }
}

/// Max uploads holding their bytes at once (#1497); each is memory-heavy.
const MAX_CONCURRENT_UPLOADS: usize = 3;

static UPLOAD_SLOTS: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(MAX_CONCURRENT_UPLOADS);

/// Wait for an upload slot; taken only by public entry points, so never twice.
async fn upload_slot() -> tokio::sync::SemaphorePermit<'static> {
    UPLOAD_SLOTS
        .acquire()
        .await
        .expect("the upload semaphore is never closed")
}

/// A video's poster from the client's frame (#1837), off the async runtime.
/// `None` when there is no frame or it does not decode: a send never fails on its poster.
pub(crate) async fn video_poster(
    content_type: &str,
    frame: Option<String>,
) -> Option<crate::commands::poster::VideoPoster> {
    if !content_type.starts_with("video/") {
        return None;
    }
    let frame = frame?;
    match tokio::task::spawn_blocking(move || crate::commands::poster::from_frame_b64(&frame)).await {
        Ok(Ok(poster)) => Some(poster),
        Ok(Err(e)) => {
            crate::diag!("[video_poster] no poster ({content_type}): {e}");
            None
        }
        Err(e) => {
            crate::diag!("[video_poster] poster task failed: {e}");
            None
        }
    }
}

/// Fail with the file-key wait before an outbox upload reads any bytes (#1636).
/// Only a v1 upload needs the conversation's file key: with shared uploads on
/// (#2109) there is nothing to wait for.
pub(crate) async fn check_outbox_upload_key(
    conversation_id: &str,
    state: &Arc<AppState>,
) -> Result<()> {
    if shared_uploads_enabled(state).await? {
        return Ok(());
    }
    upload_ring_key(state, &UploadScope::Conversation(conversation_id.to_string()))
        .await
        .map(|_| ())
}

/// Upload bytes the durable outbox kept for an unsent message (#1335).
pub(crate) async fn upload_outbox_bytes(
    data: Vec<u8>,
    filename: String,
    content_type: String,
    conversation_id: &str,
    state: &Arc<AppState>,
) -> Result<MediaUploadResult> {
    let _slot = upload_slot().await;
    upload_plaintext(
        Plaintext::Owned(data),
        filename,
        content_type,
        UploadScope::Conversation(conversation_id.to_string()),
        state,
    )
    .await
}

/// Whether new uploads are shared objects (#2109), as the DS says now.
///
/// A switch on the DS, off by default (`POLLIS_DS_SHARED_ATTACHMENTS`), so new
/// builds keep uploading v1 until every build in the stores can open a v2
/// reference. Asked per upload (no cache, no timer). A DS that predates the
/// switch answers 404: v1.
pub async fn shared_uploads_enabled(state: &Arc<AppState>) -> Result<bool> {
    let body = pollis_api::messages::AttachmentFormatBody {};
    match crate::commands::mls::ds_post_json(state, &body).await {
        Ok(answer) => Ok(answer.shared),
        Err(e) if is_ds_status(&e, 404) => Ok(false),
        Err(e) => Err(e),
    }
}

/// What [`seal_off_runtime`] derives from an upload's plaintext.
struct Sealed {
    /// Plaintext SHA-256, hex (#879); a shared object's key source (#2109).
    sha256: String,
    /// `(blurhash, width, height)` for an image; `None` for anything else.
    image_meta: Option<anyhow::Result<(String, u32, u32)>>,
    /// The object id `seal` named the ciphertext with.
    object_id: String,
    ciphertext: Vec<u8>,
}

/// Hash, measure and encrypt an upload's plaintext with `seal` (given the
/// plaintext and its SHA-256, it returns the object id and ciphertext), then
/// release it — on the blocking pool, never on an async worker (#1497).
async fn seal_off_runtime<F>(data: Plaintext, is_image: bool, seal: F) -> Result<Sealed>
where
    F: FnOnce(&[u8], &[u8; 32]) -> (String, Vec<u8>) + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        // The digest rides inside the encrypted reference (#879).
        let h = crate::commands::shared_files::sha256(data.as_slice());
        let image_meta = if is_image {
            Some(compute_image_meta(data.as_slice()))
        } else {
            None
        };
        // Chunked AES-256-GCM.
        let (object_id, ciphertext) = seal(data.as_slice(), &h);
        // Release the plaintext before presign and upload (#915).
        data.release();
        Sealed {
            sha256: hex::encode(h),
            image_meta,
            object_id,
            ciphertext,
        }
    })
    .await
    .map_err(|e| Error::Other(anyhow::anyhow!("upload preparation failed: {e}")))
}

/// A new upload's object: a random file id that names it and salts its key (it is not key
/// material), its R2 key and URL, and its file key from `ring_key`, which is consumed.
pub(crate) struct NewObject {
    pub content_hash: String,
    pub r2_key: String,
    pub r2_url: String,
    pub enc_key: zeroize::Zeroizing<[u8; 32]>,
    pub enc_nonce: [u8; 12],
}

pub(crate) fn new_object(state: &Arc<AppState>, ring_key: zeroize::Zeroizing<[u8; 32]>) -> NewObject {
    let mut file_id = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut file_id);
    let content_hash = hex::encode(file_id);
    let r2_key = format!("media/{content_hash}.enc");
    let r2_url = format!("{}/{}", state.config.r2_endpoint.trim_end_matches('/'), r2_key);
    let (enc_key, enc_nonce) = crate::commands::file_keys::derive_file_key(&ring_key, &file_id);
    drop(ring_key);
    NewObject { content_hash, r2_key, r2_url, enc_key, enc_nonce }
}


/// How many times an upload asks again while the DS finishes deleting an
/// object it is about to store again (#2109).
const CLAIM_ATTEMPTS: u32 = 6;

/// Store shared object `id` unless it already is (#2109): claim it (which
/// holds it until this sender's reference lands), and PUT and register the
/// bytes only when the DS has none. A racing uploader's PUT wins the create-only
/// write; this one's `412` then means the bytes are there.
async fn store_shared_object(state: &Arc<AppState>, id: &str, ciphertext: Vec<u8>) -> Result<()> {
    store_shared_object_from(state, id, &PutSource::Memory(bytes::Bytes::from(ciphertext))).await
}

/// Where a shared object's ciphertext is PUT from.
pub(crate) enum PutSource {
    Memory(bytes::Bytes),
    /// A sealed file on disk and its length ([`StreamUpload`], #2100), read afresh per attempt.
    File(std::path::PathBuf, u64),
}

impl PutSource {
    fn len(&self) -> u64 {
        match self {
            PutSource::Memory(b) => b.len() as u64,
            PutSource::File(_, len) => *len,
        }
    }

    async fn body(&self) -> Result<reqwest::Body> {
        match self {
            PutSource::Memory(b) => Ok(reqwest::Body::from(b.clone())),
            PutSource::File(path, _) => {
                let file = tokio::fs::File::open(path)
                    .await
                    .map_err(|e| Error::Other(anyhow::anyhow!("open upload file: {e}")))?;
                Ok(stream::file_body(file))
            }
        }
    }
}

/// [`store_shared_object`] from any [`PutSource`].
pub(crate) async fn store_shared_object_from(state: &Arc<AppState>, id: &str, source: &PutSource) -> Result<()> {
    use pollis_api::messages::{AttachmentClaimBody, AttachmentClaimStatus};
    let key = pollis_api::messages::shared_object_key(id);
    for attempt in 0..CLAIM_ATTEMPTS {
        let claim = AttachmentClaimBody { content_hash: id.to_string() };
        let status = crate::commands::mls::ds_post_json(state, &claim).await?.status;
        match status {
            AttachmentClaimStatus::Stored => return Ok(()),
            AttachmentClaimStatus::Removed => return Err(Error::AttachmentRemoved),
            AttachmentClaimStatus::Busy => {}
            AttachmentClaimStatus::Upload => {
                match presign_r2_with_length(state, "put", &key, Some(source.len())).await {
                    Ok(put_url) => {
                        let overlay = state.overlay_handle();
                        let headers = pollis_api::messages::shared_object_put_headers(id);
                        r2_put_body(
                            overlay.as_deref(),
                            &put_url,
                            source.body().await?,
                            source.len(),
                            "application/octet-stream",
                            &headers,
                        )
                        .await?;
                    }
                    // A racer registered it between the claim and the presign.
                    Err(e) if is_ds_status(&e, 403) => {}
                    Err(e) => return Err(e),
                }
                let register = pollis_api::messages::AttachmentRegisterBody::ObjectOnly {
                    content_hash: id.to_string(),
                    r2_key: key.clone(),
                };
                match crate::commands::mls::ds_post_ok(state, &register).await {
                    Ok(()) => return Ok(()),
                    // Being deleted, or not there after all: ask again.
                    Err(e) if is_ds_status(&e, 400) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(500 * u64::from(attempt + 1))).await;
    }
    Err(Error::Other(anyhow::anyhow!(
        "attachment {id}: the server is still finishing an earlier delete of this file; try again"
    )))
}

/// Register an uploaded v1 object so the DS can reference-count and collect it.
pub(crate) async fn register_object(state: &Arc<AppState>, content_hash: &str, r2_key: &str) -> Result<()> {
    let body = pollis_api::messages::AttachmentRegisterBody::ObjectOnly {
        content_hash: content_hash.to_string(),
        r2_key: r2_key.to_string(),
    };
    crate::commands::mls::ds_post_ok(state, &body).await
}

/// True when `e` is a DS answer with HTTP status `code`.
fn is_ds_status(e: &Error, code: u16) -> bool {
    match e {
        Error::Other(inner) => inner
            .downcast_ref::<crate::commands::mls::ds_client::DsRefused>()
            .is_some_and(|r| r.status.as_u16() == code),
        _ => false,
    }
}

/// The upload core. A shared object (#2109) when the DS's switch is on:
/// stored once across every account, keyed by its own digest. Otherwise v1
/// (#1382): a random file id under `scope`'s ring key (or the Vault root),
/// which every build in the stores can open.
async fn upload_plaintext(
    data: Plaintext,
    filename: String,
    content_type: String,
    scope: UploadScope,
    state: &Arc<AppState>,
) -> Result<MediaUploadResult> {
    let size_bytes = data.as_slice().len();

    // Refuse over-cap here, before encrypting; the DS enforces the same bound.
    if size_bytes as u64 > pollis_api::broker::R2_MEDIA_MAX_BYTES {
        return Err(Error::Other(anyhow::anyhow!(
            "attachment is {size_bytes} bytes; the limit is {} bytes",
            pollis_api::broker::R2_MEDIA_MAX_BYTES
        )));
    }

    let is_image = content_type.starts_with("image/");
    let shared = shared_uploads_enabled(state).await?;
    let (version, key_version, sealed) = if shared {
        let sealed = seal_off_runtime(data, is_image, crate::commands::shared_files::seal).await?;
        (SHARED_ATTACHMENT_VERSION, 0, sealed)
    } else {
        // Key first: an unreachable ring must fail before any bytes are encrypted.
        let (key_version, ring_key) = upload_ring_key(state, &scope).await?;
        // A random file id names the object and salts the key; it is not key material.
        let mut file_id = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut file_id);
        let (enc_key, enc_nonce) = crate::commands::file_keys::derive_file_key(&ring_key, &file_id);
        drop(ring_key);
        let sealed = seal_off_runtime(data, is_image, move |plaintext, _h| {
            (hex::encode(file_id), encrypt_chunked(plaintext, &enc_key, &enc_nonce))
        })
        .await?;
        (1, key_version, sealed)
    };
    let Sealed { sha256, image_meta, object_id: content_hash, ciphertext } = sealed;
    let r2_key = format!("media/{content_hash}.enc");
    let r2_url = format!("{}/{}", state.config.r2_endpoint.trim_end_matches('/'), r2_key);

    let (blurhash, width, height) = match image_meta {
        Some(Ok((bh, w, h))) => (Some(bh), Some(w), Some(h)),
        Some(Err(e)) => {
            crate::diag!("[upload] image meta failed ({content_type}): {e}");
            (None, None, None)
        }
        None => (None, None, None),
    };

    if shared {
        // Stored once across every account: upload only if nobody has yet.
        store_shared_object(state, &content_hash, ciphertext).await?;
    } else {
        let put_url =
            presign_r2_with_length(state, "put", &r2_key, Some(ciphertext.len() as u64)).await?;
        let overlay = state.overlay_handle();
        r2_put_url(overlay.as_deref(), &put_url, ciphertext, "application/octet-stream").await?;
        register_object(state, &content_hash, &r2_key).await?;
    }

    Ok(MediaUploadResult {
        key: r2_key,
        url: r2_url,
        filename,
        content_type,
        size_bytes,
        content_hash,
        version,
        key_version,
        sha256,
        blurhash,
        width,
        height,
        poster: None,
    })
}

/// Download and decrypt a media attachment.
/// All three arguments come from the MLS-encrypted attachment reference.
pub async fn download_media(
    r2_key: String,
    content_hash: String,
    sha256: String,
    scope: AttachmentKeyScope,
    state: &Arc<AppState>,
) -> Result<Vec<u8>> {
    let expected_sha = parse_hex32("attachment sha256", &sha256)?;

    // A shared object (#2109): its own canonical key, opened under the key the
    // reference's plaintext digest yields.
    if scope == AttachmentKeyScope::Content {
        if !pollis_api::messages::is_shared_object_id(&content_hash) {
            return Err(Error::Other(anyhow::anyhow!("not a shared attachment id: {content_hash}")));
        }
        let key = pollis_api::messages::shared_object_key(&content_hash);
        let get_url = presign_r2(state, "get", &key).await?;
        let overlay = state.overlay_handle();
        let Some(ciphertext) = r2_get_url(overlay.as_deref(), &get_url, R2_MAX_DOWNLOAD_BYTES).await? else {
            return Err(Error::Other(anyhow::anyhow!(
                "attachment {key} is over the download cap; refusing to buffer it"
            )));
        };
        let h = expected_sha;
        let id = content_hash.clone();
        return tokio::task::spawn_blocking(move || {
            crate::commands::shared_files::open(&id, ciphertext, &h)
        })
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("attachment open failed: {e}")))?;
    }

    let file_id = parse_hex32("file id", &content_hash)?;
    let (ring_key, cached) = download_ring_key(state, &scope, false).await?;
    match open_v1(state, &r2_key, &file_id, expected_sha, ring_key).await {
        // A remembered group gave a key that does not open the file (#2166): ask the DS, once.
        Err(V1Failure::Open(_)) if cached => {
            let (ring_key, _) = download_ring_key(state, &scope, true).await?;
            open_v1(state, &r2_key, &file_id, expected_sha, ring_key).await.map_err(V1Failure::into_error)
        }
        other => other.map_err(V1Failure::into_error),
    }
}

/// Why a v1 download failed: fetching it, or opening what was fetched.
enum V1Failure {
    Fetch(Error),
    Open(Error),
}

impl V1Failure {
    fn into_error(self) -> Error {
        match self {
            V1Failure::Fetch(e) | V1Failure::Open(e) => e,
        }
    }
}

/// Fetch v1 object `r2_key` and open it under `ring_key`: AEAD, then the reference's digest.
async fn open_v1(
    state: &Arc<AppState>,
    r2_key: &str,
    file_id: &[u8; 32],
    expected_sha: [u8; 32],
    ring_key: zeroize::Zeroizing<[u8; 32]>,
) -> std::result::Result<Vec<u8>, V1Failure> {
    let (enc_key, enc_nonce) = crate::commands::file_keys::derive_file_key(&ring_key, file_id);
    drop(ring_key);

    // DS-minted presigned GET of ciphertext.
    let get_url = presign_r2(state, "get", r2_key).await.map_err(V1Failure::Fetch)?;
    let overlay = state.overlay_handle();
    // Buffered whole, so the cap bounds a hostile URL.
    let ciphertext = match r2_get_url(overlay.as_deref(), &get_url, R2_MAX_DOWNLOAD_BYTES).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return Err(V1Failure::Fetch(Error::Other(anyhow::anyhow!(
                "attachment {r2_key} is over the download cap; refusing to buffer it"
            ))))
        }
        Err(e) => return Err(V1Failure::Fetch(e)),
    };
    // Off the async workers, in the buffer the body arrived in (#2164).
    let r2_key_owned = r2_key.to_string();
    tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        let plaintext = decrypt_chunked_in_place(ciphertext, &enc_key, &enc_nonce)?;
        // AEAD proves a member sealed it; the sender's digest proves it is what they meant (#879).
        if sha256_bytes(&plaintext) != expected_sha {
            return Err(Error::Other(anyhow::anyhow!(
                "attachment {r2_key_owned} does not match the digest in its reference; \
                 refusing to return substituted or corrupted bytes"
            )));
        }
        Ok(plaintext)
    })
    .await
    .map_err(|e| V1Failure::Fetch(Error::Other(anyhow::anyhow!("attachment open failed: {e}"))))?
    .map_err(V1Failure::Open)
}

/// Save an attachment to a location the user picked, marked as a download.
/// Marked as a download in one call (`crate::downloads`); a failed marker does not fail the save.
pub async fn save_media_to_path(
    r2_key: String,
    content_hash: String,
    sha256: String,
    scope: AttachmentKeyScope,
    target_path: String,
    state: &Arc<AppState>,
) -> Result<String> {
    let bytes = download_media(r2_key, content_hash, sha256, scope, state).await?;
    let path = std::path::PathBuf::from(&target_path);
    let marking = tokio::task::spawn_blocking(move || {
        crate::downloads::write_downloaded_file(&path, &bytes)
    })
    .await
    .map_err(|e| Error::Other(anyhow::anyhow!("save attachment: {e}")))?
    .map_err(|e| Error::Other(anyhow::anyhow!("write {target_path}: {e}")))?;

    Ok(match marking {
        crate::downloads::Marking::Marked => "marked".to_string(),
        crate::downloads::Marking::Unsupported => "unsupported".to_string(),
        crate::downloads::Marking::Failed(reason) => format!("failed: {reason}"),
    })
}

/// Resolve a media attachment to a loopback HTTP URL the webview can use
/// directly as `<img src>` / `<audio src>` / `<video src>`.
/// Returns `""` above `MEDIA_CACHE_MAX_FILE_BYTES`; the frontend uses the byte path.
pub async fn get_media_url(
    r2_key: String,
    content_hash: String,
    content_type: String,
    sha256: String,
    scope: AttachmentKeyScope,
    state: &Arc<AppState>,
) -> Result<String> {
    let url = crate::media_server::loopback_url(state, &content_hash).await?;

    let target = cache_file_path(&content_hash, &content_type)?;

    // Fast path: already cached. Touch mtime so the LRU sees it as fresh.
    if cached_and_valid(&target).await {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&target) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        return Ok(url);
    }

    // Per-hash lock so a second waiter finds the file on disk.
    let lock = {
        let mut map = in_flight().lock().expect("in-flight map poisoned");
        map.entry(content_hash.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().await;

    if cached_and_valid(&target).await {
        in_flight().lock().expect("in-flight map poisoned").remove(&content_hash);
        return Ok(url);
    }

    let bytes = download_media(r2_key, content_hash.clone(), sha256, scope, state).await?;

    // Over the per-file cap: empty sentinel, byte-path fallback.
    if !fits_media_cache(bytes.len() as u64) {
        in_flight().lock().expect("in-flight map poisoned").remove(&content_hash);
        return Ok(String::new());
    }

    let stored = cache_put(state, &target, &content_hash, bytes).await;
    in_flight().lock().expect("in-flight map poisoned").remove(&content_hash);
    stored.map(|_| url)
}

/// The db key of the unlocked user, which every cache file is sealed under.
async fn cache_db_key(state: &Arc<AppState>) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    match state.unlock.lock().await.as_ref() {
        Some(u) => Ok(zeroize::Zeroizing::new(u.db_key.to_vec())),
        None => Err(Error::Other(anyhow::anyhow!("cannot use the media cache without an active unlock"))),
    }
}

/// Store checked plaintext `bytes` of `content_hash` as the cache file `target`: room made
/// first so the cache never peaks above its cap, then sealed a chunk at a time (#2164).
async fn cache_put(state: &Arc<AppState>, target: &Path, content_hash: &str, bytes: Vec<u8>) -> Result<()> {
    let dir = media_cache_dir()?;
    crate::private_fs::create_dir_all(&dir).map_err(|e| Error::Other(anyhow::anyhow!("create cache dir: {e}")))?;
    let db_key = cache_db_key(state).await?;
    let new_size = cache_file_len(bytes.len() as u64);
    if cache_total_bytes().saturating_add(new_size) > MEDIA_CACHE_MAX_BYTES {
        enforce_cache_cap_to(&dir, MEDIA_CACHE_MAX_BYTES.saturating_sub(new_size));
    }
    write_cache_file(target, bytes, db_key.to_vec(), content_hash).await?;
    enforce_cache_cap(&dir);
    Ok(())
}

/// Write an attachment's plaintext to `dest`, for mobile's `get_media_path` (#2166), which
/// has no loopback server. From the encrypted cache when it holds the file: each chunk's tag is
/// checked as it is written, and no request is made. Otherwise downloaded (name, every tag and
/// the plaintext digest checked, as always), written, and cached for the next view. A cache file
/// that does not open is evicted and the object fetched again. Returns whether the cache served it.
pub async fn media_to_file(
    r2_key: String,
    content_hash: String,
    content_type: &str,
    sha256: String,
    scope: AttachmentKeyScope,
    dest: &Path,
    state: &Arc<AppState>,
) -> Result<bool> {
    let target = cache_file_path(&content_hash, content_type).ok();
    if let Some(target) = target.as_ref() {
        if cached_and_valid(target).await {
            if let Ok(db_key) = cache_db_key(state).await {
                let (src, out, info) = (target.clone(), dest.to_path_buf(), content_hash.clone());
                let copied = tokio::task::spawn_blocking(move || cache_file_to(&src, &out, &db_key, info.as_bytes()))
                    .await
                    .map_err(|e| Error::Other(anyhow::anyhow!("cache read task: {e}")))
                    .and_then(|r| r);
                match copied {
                    Ok(()) => {
                        // Fresh for the LRU.
                        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(target) {
                            let _ = f.set_modified(std::time::SystemTime::now());
                        }
                        return Ok(true);
                    }
                    Err(e) => {
                        crate::diag!("[media] cache entry for {content_hash} did not open, fetching again: {e}");
                        let _ = std::fs::remove_file(target);
                    }
                }
            }
        }
    }

    let bytes = download_media(r2_key, content_hash.clone(), sha256, scope, state).await?;
    let out = dest.to_path_buf();
    let bytes = tokio::task::spawn_blocking(move || crate::private_fs::write(&out, &bytes).map(|()| bytes))
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("media write task: {e}")))?
        .map_err(|e| Error::Other(anyhow::anyhow!("write media file: {e}")))?;
    if let Some(target) = target.filter(|_| fits_media_cache(bytes.len() as u64)) {
        // The file is already the caller's; a cache that cannot be written only costs a refetch.
        if let Err(e) = cache_put(state, &target, &content_hash, bytes).await {
            crate::diag!("[media] could not cache {content_hash}: {e}");
        }
    }
    Ok(false)
}

/// Decrypt cache file `src` into a new file `dest`, a chunk at a time, every tag checked before
/// its bytes are written. On failure `dest` is removed. Blocking.
fn cache_file_to(src: &Path, dest: &Path, db_key: &[u8], info: &[u8]) -> Result<()> {
    use std::io::Write;
    let result = (|| -> Result<()> {
        let mut reader = open_cache_file(src, db_key, info)?;
        let file = crate::private_fs::create_file(dest).map_err(|e| Error::Other(anyhow::anyhow!("create media file: {e}")))?;
        let mut out = std::io::BufWriter::with_capacity(1024 * 1024, file);
        let mut chunk = zeroize::Zeroizing::new(Vec::new());
        for i in 0..reader.chunks() {
            reader.read_chunk(i, &mut chunk)?;
            out.write_all(&chunk).map_err(|e| Error::Other(anyhow::anyhow!("write media file: {e}")))?;
        }
        out.flush().map_err(|e| Error::Other(anyhow::anyhow!("write media file: {e}")))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// Delete an R2 object via a DS-minted presigned DELETE. A 404 counts as success.
///
/// Custom emoji only: the DS refuses it for an attachment, which only the DS deletes (#1881).
pub(crate) async fn delete_r2_object(
    state: &Arc<AppState>,
    r2_key: &str,
) -> Result<()> {
    let delete_url = presign_r2(state, "delete", r2_key).await?;
    let overlay = state.overlay_handle();
    r2_delete_url(overlay.as_deref(), &delete_url).await
}

/// Chunk size for AES-256-GCM encryption. Each chunk is encrypted independently
/// so arbitrarily large files can be processed without buffering everything.
const CHUNK_SIZE: usize = 4 * 1024 * 1024; // 4 MiB

/// The plaintext chunk [`StreamUpload::push`] takes: one encryption chunk.
pub(crate) const UPLOAD_CHUNK: usize = CHUNK_SIZE;

/// AES-256-GCM ciphertext overhead per chunk (authentication tag).
const TAG_SIZE: usize = media_crypto::TAG_LEN;

/// Encrypt plaintext with chunked AES-256-GCM.
/// Per-chunk nonce = base_nonce XOR little-endian chunk index (first 4 bytes).
/// Output: flat concatenation of encrypted chunks (each = plaintext_chunk + 16-byte tag).
pub(crate) fn encrypt_chunked(data: &[u8], key: &[u8; 32], base_nonce: &[u8; 12]) -> Vec<u8> {
    let cipher = media_crypto::Aes256Gcm::new(key);
    let n_chunks = data.len().div_ceil(CHUNK_SIZE);
    let mut out = Vec::with_capacity(data.len() + n_chunks * TAG_SIZE);

    for (i, chunk) in data.chunks(CHUNK_SIZE).enumerate() {
        let start = out.len();
        out.extend_from_slice(chunk);
        cipher
            .seal_tail(stream::chunk_nonce(base_nonce, i as u32), &mut out, start)
            .expect("AES-GCM encrypt should not fail");
    }

    out
}

/// Decrypt ciphertext produced by `encrypt_chunked`, into a new buffer (tests).
#[cfg(test)]
pub(crate) fn decrypt_chunked(ciphertext: &[u8], key: &[u8; 32], base_nonce: &[u8; 12]) -> Result<Vec<u8>> {
    decrypt_chunked_in_place(ciphertext.to_vec(), key, base_nonce)
}

/// [`decrypt_chunked`] in the buffer that holds the ciphertext (#2164): each chunk opens where
/// it lies and moves down over the tags before it, so the plaintext needs no second full-size
/// buffer. On failure the buffer is wiped before it is dropped.
pub(crate) fn decrypt_chunked_in_place(mut buf: Vec<u8>, key: &[u8; 32], base_nonce: &[u8; 12]) -> Result<Vec<u8>> {
    let cipher = media_crypto::Aes256Gcm::new(key);
    let stride = CHUNK_SIZE + TAG_SIZE;
    let total = buf.len();
    let mut read = 0;
    let mut write = 0;
    let mut i: u32 = 0;
    while read < total {
        let end = (read + stride).min(total);
        let opened = cipher.open_in_place(stream::chunk_nonce(base_nonce, i), &mut buf[read..end]);
        let Ok(n) = opened else {
            zeroize::Zeroize::zeroize(&mut buf);
            return Err(Error::Other(anyhow::anyhow!("attachment decryption failed (chunk {i})")));
        };
        buf.copy_within(read..read + n, write);
        write += n;
        read = end;
        i += 1;
    }
    buf.truncate(write);
    Ok(buf)
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    media_crypto::sha256(data)
}

/// Longest edge of the image a blurhash is computed from.
const BLURHASH_SOURCE_MAX: u32 = 64;

/// Most a decode for an image's blurhash and size may allocate (#2100): a 24 MP photo fits; a
/// larger one goes without, rather than taking a share extension past its memory limit.
const IMAGE_DECODE_MAX_ALLOC: u64 = 128 * 1024 * 1024;

fn compute_image_meta(data: &[u8]) -> anyhow::Result<(String, u32, u32)> {
    use image::GenericImageView;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| anyhow::anyhow!("image format: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(IMAGE_DECODE_MAX_ALLOC);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| anyhow::anyhow!("image decode: {e}"))?;
    let (width, height) = img.dimensions();
    Ok((blurhash_of(&img)?, width, height))
}

/// The 4x3 blurhash of an image, an upload's or a video poster's (#1837).
pub(crate) fn blurhash_of(img: &image::DynamicImage) -> anyhow::Result<String> {
    // A thumbnail yields the same blurhash at a fraction of the cost (#1497).
    let small = img.thumbnail(BLURHASH_SOURCE_MAX, BLURHASH_SOURCE_MAX).to_rgba8();
    blurhash::encode(4, 3, small.width(), small.height(), small.as_raw())
        .map_err(|e| anyhow::anyhow!("blurhash: {e:?}"))
}

// R2 via the DS secrets broker: the client holds NO R2 credentials, only presigned URLs.

/// A presigned URL that has been checked to point at first-party R2.
/// The only constructor checks the origin, so a hostile DS cannot aim requests elsewhere.
pub(crate) struct PresignedUrl(String);

impl PresignedUrl {
    /// Accept `url` only if its origin (`scheme://host[:port]`) is one of the
    /// configured R2 origins — `r2_endpoint` (what `/v1/r2/presign` signs
    /// against) or `r2_public_url` (the public bucket domain).
    /// Whole-origin match, so `http://` cannot pass for `https://`; empty allows nothing.
    fn parse(url: String, config: &crate::config::Config) -> Result<Self> {
        let origin = origin_of(&url);
        let allowed = [
            origin_of(&config.r2_endpoint),
            origin_of(&config.r2_public_url),
        ];
        match origin {
            Some(o) if allowed.iter().flatten().any(|a| *a == o) => Ok(Self(url)),
            _ => Err(Error::Other(anyhow::anyhow!(
                "refusing a presigned URL that is not on the configured R2 origin"
            ))),
        }
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// `scheme://host[:port]`, lowercased. `None` when either half is missing —
/// which includes a bare path, so a relative URL can never match an origin.
fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // The host follows the last `@`, as a URL parser resolves userinfo.
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    ))
}

/// Why an R2 configuration handed in by a host can never move a byte of media,
/// or `None` when both values name an origin.
/// Called at `init_pollis` so a build missing R2 values fails at launch.
pub(crate) fn r2_config_problem(r2_endpoint: &str, r2_public_url: &str) -> Option<String> {
    let missing: Vec<&str> = [
        ("r2_endpoint (EXPO_PUBLIC_R2_ENDPOINT)", r2_endpoint),
        ("r2_public_url (EXPO_PUBLIC_R2_PUBLIC_URL)", r2_public_url),
    ]
    .into_iter()
    .filter(|(_, value)| origin_of(value.trim()).is_none())
    .map(|(name, _)| name)
    .collect();
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "{} not set to an R2 URL; every attachment upload and download would be refused. \
         Build with the R2 values for the Delivery Service this build talks to.",
        missing.join(" and ")
    ))
}

/// Test harness only: a presigned GET for `key`, minted as a download would (#1491).
#[cfg(feature = "test-harness")]
pub async fn test_presign_get(state: &Arc<AppState>, key: &str) -> Result<String> {
    Ok(presign_r2(state, "get", key).await?.as_str().to_string())
}

/// Ask the DS to presign an R2 `operation` (`"get"` / `"put"` / `"delete"`) on
/// `key` and return the ready-to-use URL. Device-signed via [`ds_post`].
async fn presign_r2(
    state: &Arc<AppState>,
    operation: &str,
    key: &str,
) -> Result<PresignedUrl> {
    presign_r2_with_length(state, operation, key, None).await
}

/// [`presign_r2`], declaring the EXACT byte count a `put` will carry. The DS
/// signs `content-length` into the URL, so R2 itself refuses a body of any other
/// size.
/// Required on every `put`; `None` for `get` and `delete`.
pub(crate) async fn presign_r2_with_length(
    state: &Arc<AppState>,
    operation: &str,
    key: &str,
    content_length: Option<u64>,
) -> Result<PresignedUrl> {
    let body = pollis_api::broker::R2PresignBody {
        operation: operation.to_string(),
        key: key.to_string(),
        // The DS signs only `host`; the client sets Content-Type at upload time.
        content_type: None,
        content_length,
        // No-auth fallback for the acting user (`broker::resolve_user`); not authz.
        user_id: Some(crate::commands::mls::current_user_id(state).await?),
    };
    let parsed = match crate::commands::mls::ds_post_json(state, &body).await {
        Ok(parsed) => parsed,
        // The operator removed this file (#2109): say so, not "failed".
        Err(e) if is_ds_status(&e, 410) => return Err(Error::AttachmentRemoved),
        Err(e) => return Err(e),
    };
    PresignedUrl::parse(parsed.url, &state.config)
}

/// As much of a failed response's body as is worth putting in an error message.
/// Bounded: an error body can stream forever too.
async fn error_snippet(mut resp: reqwest::Response) -> String {
    const SNIPPET_MAX: usize = 1024;
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let room = SNIPPET_MAX - buf.len();
        buf.extend_from_slice(&chunk[..room.min(chunk.len())]);
        if buf.len() >= SNIPPET_MAX {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// PUT `data` to a presigned URL (Content-Type unsigned); overlay-routed when on.
pub(crate) async fn r2_put_url(
    overlay: Option<&pollis_relay::OverlayHandle>,
    url: &PresignedUrl,
    data: Vec<u8>,
    content_type: &str,
) -> Result<()> {
    let len = data.len() as u64;
    r2_put_body(overlay, url, reqwest::Body::from(data), len, content_type, &[]).await
}

/// [`r2_put_url`] with any body of `len` bytes, e.g. a file streamed from disk (#2100), and the
/// extra headers the URL signs (#2109). The length is sent as Content-Length, never chunked: R2
/// refuses a chunked PUT. A shared object's create-only PUT answering `412` means the bytes are
/// already stored (identical, as the signed checksum guarantees): success.
pub(crate) async fn r2_put_body(
    overlay: Option<&pollis_relay::OverlayHandle>,
    url: &PresignedUrl,
    body: reqwest::Body,
    len: u64,
    content_type: &str,
    signed_headers: &[(&str, String)],
) -> Result<()> {
    let mut req = crate::net::overlay::http_client(overlay)
        .put(url.as_str())
        .header("Content-Type", content_type)
        .header(reqwest::header::CONTENT_LENGTH, len);
    for (name, value) in signed_headers {
        req = req.header(*name, value);
    }
    let resp = req
        .body(body)
        .send()
        .await
        // `without_url`: the presigned URL is a write credential; keep it out of logs.
        .map_err(|e| e.without_url())
        .inspect_err(|e| {
            crate::diag!(
                "[r2] PUT transport error: {}",
                crate::commands::mls::ds_client::error_chain(e)
            );
        })?;
    if !signed_headers.is_empty() && resp.status().as_u16() == 412 {
        return Ok(());
    }
    if !resp.status().is_success() {
        let status = resp.status();
        crate::diag!("[r2] PUT → {status}");
        let body = error_snippet(resp).await;
        return Err(Error::Other(anyhow::anyhow!("R2 upload failed: {} — {}", status, body)));
    }
    Ok(())
}

/// GET the bytes at a presigned URL, refusing to buffer more than `max_bytes`.
/// Routes through the overlay when on.
/// `Ok(None)`: over the cap, transfer ABORTED mid-body (a post-read check is too late).
pub(crate) async fn r2_get_url(
    overlay: Option<&pollis_relay::OverlayHandle>,
    url: &PresignedUrl,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>> {
    // HTTP/3 when the media host advertises it (#2357); a GET is a read, so it may ride 0-RTT.
    let client = crate::net::overlay::http_client(overlay);
    let request = client.get(url.as_str()).build()?;
    let route = crate::net::quic::Route { label: "r2 GET", via_overlay: overlay.is_some(), prior_knowledge: false };
    let mut resp = crate::net::quic::Transport::global()
        .execute(&client, request, crate::net::quic::Class::Read, route)
        .await
        // `without_url`: the presigned URL is a read credential; keep it out of logs.
        .map_err(crate::net::quic::SendError::without_url)?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = error_snippet(resp).await;
        return Err(Error::Other(anyhow::anyhow!("R2 download failed: {} — {}", status, body)));
    }
    // Advisory early refusal; the streaming checks below are what hold.
    if resp.content_length().is_some_and(|n| n > max_bytes) {
        return Ok(None);
    }
    // Sized once from the stated length (#2164), so the body is not copied as it grows. The
    // length comes through a presigned URL, so it is clamped to the cap, never trusted past it.
    let reserve = resp.content_length().unwrap_or(0).min(max_bytes) as usize;
    let mut buf = Vec::with_capacity(reserve);
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() as u64 + chunk.len() as u64 > max_bytes {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Some(buf))
}

/// DELETE the object at a presigned URL. A 404 counts as success (already gone).
/// Routes through the overlay when on.
async fn r2_delete_url(
    overlay: Option<&pollis_relay::OverlayHandle>,
    url: &PresignedUrl,
) -> Result<()> {
    let resp = crate::net::overlay::http_client(overlay)
        .delete(url.as_str())
        .send()
        .await?;
    let status = resp.status();
    if status.is_success() || status.as_u16() == 404 {
        return Ok(());
    }
    let body = error_snippet(resp).await;
    Err(Error::Other(anyhow::anyhow!("R2 delete failed: {} — {}", status, body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every attachment an upload may make is cached, so none is fetched twice (#2166).
    #[test]
    fn every_attachment_an_upload_may_make_fits_the_cache() {
        assert!(fits_media_cache(pollis_api::broker::R2_MEDIA_MAX_BYTES));
        assert!(fits_media_cache(100 * 1024 * 1024 + 1));
        assert!(!fits_media_cache(pollis_api::broker::R2_MEDIA_MAX_BYTES + 1));
    }

    /// Whatever name a writer gives a cache file, the lookup finds it (#2166).
    #[test]
    fn every_name_a_writer_gives_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut types: Vec<&str> = CACHE_TYPES.iter().flat_map(|(t, _)| t.iter().copied()).collect();
        types.extend(["application/pdf", "text/plain", ""]);
        for (i, ct) in types.iter().enumerate() {
            let hash = format!("{i:064x}");
            let ext = ext_for_content_type(ct);
            assert!(CACHE_EXTS.contains(&ext), "{ct} names a file the lookup cannot find");
            std::fs::write(dir.path().join(format!("{hash}.{ext}.enc")), b"x").unwrap();
            let (path, found) = find_cached_file_in(dir.path(), &hash).expect(ct);
            assert_eq!(found, ext);
            assert!(path.ends_with(format!("{hash}.{ext}.enc")));
        }
        // Nothing but an attachment id or digest is joined into a path.
        assert!(find_cached_file_in(dir.path(), "../etc").is_none());
        assert!(find_cached_file_in(dir.path(), &"0".repeat(63)).is_none());
        assert_eq!(CACHE_EXTS.iter().collect::<std::collections::HashSet<_>>().len(), CACHE_EXTS.len());
    }

    /// One cache lookup by directory size (#2166). Ad hoc, release only:
    /// `cargo test --release -p pollis-core --lib -- --ignored bench_find_cached_file --nocapture`.
    #[test]
    #[ignore]
    fn bench_find_cached_file() {
        let exts = ["png", "jpg", "gif", "webp", "mp4", "mov"];
        for n in [100usize, 1000, 5000] {
            let dir = tempfile::tempdir().unwrap();
            let mut hashes = Vec::new();
            for i in 0..n {
                let h = hex::encode(sha256_bytes(&(i as u64).to_le_bytes()));
                std::fs::write(dir.path().join(format!("{h}.{}.enc", exts[i % exts.len()])), b"x").unwrap();
                hashes.push(h);
            }
            let probe: Vec<&String> = hashes.iter().step_by((n / 50).max(1)).collect();
            let mut times = Vec::new();
            for _ in 0..15 {
                let t = std::time::Instant::now();
                for h in &probe {
                    assert!(find_cached_file_in(dir.path(), h).is_some());
                }
                times.push(t.elapsed() / probe.len() as u32);
            }
            times.sort();
            println!("BENCH find_cached_file {n:>5} entries: {:.1} us per lookup", times[7].as_secs_f64() * 1e6);
        }
    }

    /// A first view minus the network (#2164): receive the object in 16 KiB frames, open it,
    /// write the cache file. Ad hoc, release only:
    /// `cargo test --release -p pollis-core --lib -- --ignored bench_first_view --nocapture`.
    #[test]
    #[ignore]
    fn bench_first_view() {
        const MIB: usize = 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        for size in [MIB, 20 * MIB, 100 * MIB] {
            let pt: Vec<u8> = (0..size).map(|i| (i % 251) as u8 ^ (i >> 12) as u8).collect();
            let h = crate::commands::shared_files::sha256(&pt);
            let (id, ct) = crate::commands::shared_files::seal(&pt, &h);
            let target = dir.path().join("x.mp4.enc");
            let mut times = Vec::new();
            for _ in 0..7 {
                let t = std::time::Instant::now();
                let received = bench_receive(&ct);
                let plain = bench_open(&id, received, &h);
                bench_write_cache(&target, plain);
                times.push(t.elapsed());
            }
            times.sort();
            println!("BENCH first view {:>3} MiB: {:.2} ms", size / MIB, times[3].as_secs_f64() * 1e3);
        }
    }

    /// `r2_get_url`'s body loop: reserved from the stated length.
    fn bench_receive(src: &[u8]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(src.len());
        for c in src.chunks(16 * 1024) {
            buf.extend_from_slice(c);
        }
        buf
    }

    fn bench_open(id: &str, ct: Vec<u8>, h: &[u8; 32]) -> Vec<u8> {
        crate::commands::shared_files::open(id, ct, h).unwrap()
    }

    fn bench_write_cache(target: &Path, plain: Vec<u8>) {
        store_cache_file(target, &plain, &[3u8; 32], b"hash").unwrap();
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    fn serialise_sweeps() -> std::sync::MutexGuard<'static, ()> {
        serialise_cache_tests()
    }

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    /// A private per-user directory for one test under the shared cache root.
    fn scratch_dir(tag: &str) -> PathBuf {
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = test_cache_root().join(format!("r2-{tag}-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    /// A sibling of the root, inside the private temp dir, that the wipe must not touch.
    fn outside_dir(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = test_cache_temp().join(format!("outside-{tag}-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Documents")).expect("create outside dir");
        let file = dir.join("notes.txt");
        let nested = dir.join("Documents").join("thesis.txt");
        std::fs::write(&file, b"not cache").expect("seed outside file");
        std::fs::write(&nested, b"not cache either").expect("seed outside nested file");
        (dir, file, nested)
    }

    /// Write `bytes` bytes to `<dir>/<name>` with a deterministic mtime.
    fn write_aged(dir: &Path, name: &str, bytes: usize, age_secs: u64) {
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; bytes]).expect("write cache file");
        let when =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 - age_secs);
        let f = std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("reopen for mtime");
        f.set_modified(when).expect("set mtime");
    }

    /// The cap evicts oldest first and keeps the newest entries (#930).
    #[test]
    fn the_cap_evicts_oldest_first_and_stops_at_the_target() {
        let _serial = serialise_sweeps();
        let dir = scratch_dir("evict");
        // 400 bytes total, oldest first: a=100 (oldest), b=100, c=200 (newest).
        write_aged(&dir, "a.png.enc", 100, 300);
        write_aged(&dir, "b.png.enc", 100, 200);
        write_aged(&dir, "c.png.enc", 200, 100);

        enforce_cache_cap_to(&dir, 250);

        assert!(!dir.join("a.png.enc").exists(), "the oldest entry must go first");
        assert!(!dir.join("b.png.enc").exists(), "eviction must continue until under target");
        assert!(
            dir.join("c.png.enc").exists(),
            "eviction must stop as soon as it is under the target, not empty the cache"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// In-progress writes are not cache entries and must survive a sweep.
    #[test]
    fn the_cap_ignores_in_progress_writes() {
        let _serial = serialise_sweeps();
        let dir = scratch_dir("tmp");
        write_aged(&dir, "a.png.enc", 400, 300);
        write_aged(&dir, "b.png.enc.tmp", 400, 400);

        enforce_cache_cap_to(&dir, 100);

        assert!(!dir.join("a.png.enc").exists());
        assert!(
            dir.join("b.png.enc.tmp").exists(),
            "a .tmp is a half-written file someone is still writing, not an eviction candidate"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The walk counter actually counts, so the focus guard's "0 walks" means something.
    #[test]
    fn the_walk_counter_counts_one_walk_per_sweep() {
        let _serial = serialise_sweeps();
        let dir = scratch_dir("counter");
        write_aged(&dir, "a.png.enc", 10, 10);

        let before = cache_dir_walks();
        enforce_cache_cap_to(&dir, u64::MAX);
        enforce_cache_cap_to(&dir, u64::MAX);
        assert_eq!(
            cache_dir_walks() - before,
            2,
            "each sweep must register exactly one directory walk"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GUARD (#930): window focus must not walk the media cache.
    /// A source scan: the Tauri focus closure cannot be dispatched from a test.
    #[test]
    fn guard_window_focus_does_not_sweep_the_media_cache() {
        let shell = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../src-tauri/src/lib.rs"));

        let focus_arm_start = shell
            .find("tauri::WindowEvent::Focused(true)")
            .expect("the shell must still have a window-focus arm for this guard to mean anything");
        // The focus arm runs to the next `WindowEvent` match arm.
        let rest = &shell[focus_arm_start..];
        let focus_arm_end = rest
            .find("tauri::WindowEvent::CloseRequested")
            .unwrap_or(rest.len());
        let focus_arm = &rest[..focus_arm_end];

        assert!(
            !focus_arm.contains("enforce_cache_cap"),
            "the media-cache sweep is back on window focus (#930): it walks the whole \
             cache directory, so it costs more the longer the app has been used and \
             nothing the user did on that alt-tab made the cache bigger. The cap is \
             enforced on cache WRITES in this module instead."
        );
        assert!(
            !focus_arm.contains("cache_total_bytes"),
            "totalling the cache on focus is the same directory walk under another name (#930)"
        );
    }

    /// GUARD (#930): the public focus-time entry point stays deleted.
    #[test]
    fn guard_no_public_entry_point_for_a_focus_time_sweep() {
        // Module only: the assertion message names the symbol.
        let source = include_str!("r2.rs");
        let module = &source[..source.find("mod tests {").unwrap_or(source.len())];
        // Assembled rather than written out, for the same reason.
        let banned = format!("pub fn {}", "enforce_cache_cap_now");
        assert!(
            !module.contains(&banned),
            "`enforce_cache_cap_now` existed only to be called from window focus (#930); \
             re-exporting it re-opens that door — the cap belongs to the write path"
        );
    }

    /// Put one cache file in `<root>/<user>/` and return its path.
    fn seed_cache_entry(user: &str, name: &str) -> PathBuf {
        let dir = test_cache_root().join(user);
        crate::private_fs::create_dir_all(&dir).expect("create user cache dir");
        let path = dir.join(name);
        std::fs::write(&path, b"decrypted-media-bytes").expect("seed cache entry");
        path
    }

    /// A file in the user's cache is gone afterwards, even with the ambient user elsewhere.
    #[test]
    fn wiping_one_user_removes_that_user_s_files() {
        let _serial = serialise_sweeps();
        let entry = seed_cache_entry("wipe-user-a", "aaaa.png.enc");
        assert!(entry.exists());

        // The ambient user is wrong — as it is at every real call site.
        set_cache_user(None);

        clear_media_cache(CacheScope::User("wipe-user-a"));

        assert!(
            !entry.exists(),
            "the wipe left the user's cached media on disk"
        );
    }

    /// It removes only that user's files.
    #[test]
    fn wiping_one_user_leaves_another_user_s_files() {
        let _serial = serialise_sweeps();
        let mine = seed_cache_entry("wipe-user-b", "bbbb.png.enc");
        let theirs = seed_cache_entry("wipe-user-c", "cccc.png.enc");

        clear_media_cache(CacheScope::User("wipe-user-b"));

        assert!(!mine.exists());
        assert!(
            theirs.exists(),
            "wiping one user's cache emptied another user's"
        );
    }

    /// `Everything` reaches into the per-user subdirectories.
    #[test]
    fn wiping_everything_reaches_inside_the_per_user_directories() {
        let _serial = serialise_sweeps();
        let one = seed_cache_entry("wipe-all-d", "dddd.png.enc");
        let two = seed_cache_entry("wipe-all-e", "eeee.png.enc");

        clear_media_cache(CacheScope::Everything);

        assert!(!one.exists(), "a per-user cache file survived a full wipe");
        assert!(!two.exists(), "a per-user cache file survived a full wipe");
        assert!(
            test_cache_root().exists(),
            "the cache root itself must stay so the next sign-in need not recreate it"
        );
    }

    // A DS-chosen user id must never become a path outside the root.

    /// A non-plain id deletes nothing, inside or outside the root.
    #[test]
    fn a_user_id_that_is_not_a_plain_component_wipes_nothing() {
        let _serial = serialise_sweeps();
        let (outside, file, nested) = outside_dir("wipe");
        let other = seed_cache_entry("wipe-user-f", "ffff.png.enc");
        let outside_name = outside.file_name().unwrap().to_str().unwrap().to_string();

        // `root.join(abs)` == `abs`: the finding's `"/home/alice"`.
        clear_media_cache(CacheScope::User(outside.to_str().unwrap()));
        // `root.join("../<sibling>")`: walks out of the root.
        clear_media_cache(CacheScope::User(&format!("../{outside_name}")));
        clear_media_cache(CacheScope::User(&format!("wipe-user-f/../../{outside_name}")));
        // `root.join("")` and `root.join("..")`: the root itself and its parent.
        clear_media_cache(CacheScope::User(""));
        clear_media_cache(CacheScope::User(".."));
        clear_media_cache(CacheScope::User("."));

        assert!(file.exists(), "the wipe deleted a file outside the cache root");
        assert!(nested.exists(), "the wipe recursed into a directory outside the cache root");
        assert!(
            other.exists(),
            "a malformed user id must not fall back to wiping every user's cache"
        );
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// The deletion primitive itself refuses a directory outside the root.
    #[test]
    fn remove_dir_contents_refuses_anything_outside_the_root() {
        let _serial = serialise_sweeps();
        let (outside, file, nested) = outside_dir("primitive");

        remove_dir_contents(test_cache_root(), &outside);
        // The root's own parent (the private temp dir).
        remove_dir_contents(test_cache_root(), test_cache_temp());

        assert!(file.exists());
        assert!(nested.exists());
        assert!(test_cache_root().exists(), "the parent sweep removed the root itself");
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// Eviction outside the root, or at the root itself, evicts nothing.
    #[test]
    fn the_cap_refuses_to_evict_outside_a_per_user_directory() {
        let _serial = serialise_sweeps();
        let (outside, file, nested) = outside_dir("cap");
        write_aged(&outside, "old.png.enc", 400, 300);
        let in_root = test_cache_root().join("loose.png.enc");
        std::fs::write(&in_root, vec![0u8; 400]).expect("seed a file at the root");

        enforce_cache_cap_to(&outside, 0);
        enforce_cache_cap_to(test_cache_root(), 0);

        assert!(file.exists());
        assert!(nested.exists());
        assert!(outside.join("old.png.enc").exists(), "the cap evicted outside the cache root");
        assert!(in_root.exists(), "the cap swept the root itself");
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_file(&in_root);
    }

    /// Only a plain id yields a directory, a direct child of the root.
    #[test]
    fn only_a_plain_id_resolves_to_a_cache_directory() {
        let root = Path::new("/srv/pollis/media-cache");
        assert_eq!(
            user_cache_dir(root, "01JCACHEUSERLIFECYCLE0000"),
            Some(root.join("01JCACHEUSERLIFECYCLE0000"))
        );
        assert_eq!(user_cache_dir(root, "_anon"), Some(root.join("_anon")));
        for bad in ["", "/home/alice", "..", ".", "../x", "a/b", "a\\b", "a.b", "a b"] {
            assert_eq!(user_cache_dir(root, bad), None, "{bad:?} must not resolve");
        }
    }

    // DS-chosen URLs: origin and size are enforced client-side.

    fn test_config(r2_endpoint: &str) -> crate::config::Config {
        let mut config = crate::config::Config::for_test().expect("test config");
        config.r2_endpoint = r2_endpoint.to_string();
        config.r2_public_url = "https://cdn.pollis.test".to_string();
        config
    }

    /// Off-origin URLs are refused, including lookalikes (userinfo, suffix, http, relative).
    #[test]
    fn a_presigned_url_off_the_configured_origin_is_refused() {
        let config = test_config("https://acct.r2.cloudflarestorage.com");
        for bad in [
            "https://evil.test/media/x.enc?sig=1",
            "https://acct.r2.cloudflarestorage.com.evil.test/x",
            "https://evil.test@acct.r2.cloudflarestorage.com.evil.test/x",
            "http://acct.r2.cloudflarestorage.com/x",
            "https://acct.r2.cloudflarestorage.com:8443/x",
            "file:///etc/passwd",
            "/media/x.enc",
            "",
        ] {
            assert!(
                PresignedUrl::parse(bad.to_string(), &config).is_err(),
                "{bad:?} must not be fetchable"
            );
        }
    }

    /// Both configured origins are accepted, query string intact.
    #[test]
    fn a_presigned_url_on_a_configured_origin_is_accepted_verbatim() {
        let config = test_config("https://acct.r2.cloudflarestorage.com");
        for good in [
            "https://acct.r2.cloudflarestorage.com/bucket/media/x.enc?X-Amz-Signature=abc",
            "https://ACCT.r2.CloudflareStorage.com/bucket/x",
            "https://cdn.pollis.test/emoji/x.webp",
        ] {
            let parsed = PresignedUrl::parse(good.to_string(), &config)
                .unwrap_or_else(|_| panic!("{good:?} must be fetchable"));
            assert_eq!(parsed.as_str(), good, "the URL must be passed through byte for byte");
        }
    }

    /// An unconfigured build allows nothing.
    #[test]
    fn an_unconfigured_r2_allows_no_url_at_all() {
        let config = crate::config::Config::for_test().expect("test config");
        assert!(PresignedUrl::parse("https://evil.test/x".into(), &config).is_err());
        assert!(PresignedUrl::parse("".into(), &config).is_err());
    }

    /// Missing R2 values are refused by name at init; a configured pair passes.
    #[test]
    fn an_r2_config_without_origins_is_named_at_init() {
        let both = r2_config_problem("", "").expect("empty config must be refused");
        assert!(both.contains("EXPO_PUBLIC_R2_ENDPOINT"), "{both}");
        assert!(both.contains("EXPO_PUBLIC_R2_PUBLIC_URL"), "{both}");

        let endpoint_only = r2_config_problem("https://acct.r2.cloudflarestorage.com/bucket", " ")
            .expect("a missing public URL must be refused");
        assert!(!endpoint_only.contains("EXPO_PUBLIC_R2_ENDPOINT"), "{endpoint_only}");
        assert!(endpoint_only.contains("EXPO_PUBLIC_R2_PUBLIC_URL"), "{endpoint_only}");

        assert!(r2_config_problem("acct.r2.cloudflarestorage.com", "https://cdn.pollis.test").is_some());
        assert_eq!(
            r2_config_problem("https://acct.r2.cloudflarestorage.com/bucket", "https://cdn.pollis.test"),
            None
        );
    }

    /// HTTP server sending `total` bytes with no `Content-Length`; returns origin and a byte counter.
    async fn streaming_stub(total: usize) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let written = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&written);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let counter = Arc::clone(&counter);
                tokio::spawn(async move {
                    let mut scratch = [0u8; 1024];
                    let _ = sock.read(&mut scratch).await;
                    if sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let block = vec![b'x'; 64 * 1024];
                    let mut sent = 0usize;
                    while sent < total {
                        let n = block.len().min(total - sent);
                        if sock.write_all(&block[..n]).await.is_err() {
                            break;
                        }
                        sent += n;
                        counter.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), written)
    }

    /// A body that streams forever must be abandoned AT the cap.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_body_past_the_cap_is_abandoned_mid_transfer() {
        const TOTAL: usize = 64 * 1024 * 1024;
        const CAP: u64 = 32 * 1024;

        let (origin, written) = streaming_stub(TOTAL).await;
        let config = test_config(&origin);
        let url = PresignedUrl::parse(format!("{origin}/media/huge.enc"), &config)
            .expect("the stub is the configured origin");

        let got = r2_get_url(None, &url, CAP).await.expect("no transport error");
        assert!(got.is_none(), "a body over the cap must not be returned");

        // Socket buffers make exact counts meaningless: assert bounded, not 64 MiB.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let sent = written.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            sent < TOTAL / 4,
            "the download must stop near the cap; the server got to send {sent} of {TOTAL} bytes"
        );
    }

    /// A body under the cap comes back whole.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_body_within_the_cap_is_returned_whole() {
        const TOTAL: usize = 200 * 1024;

        let (origin, _) = streaming_stub(TOTAL).await;
        let config = test_config(&origin);
        let url = PresignedUrl::parse(format!("{origin}/media/ok.enc"), &config).expect("origin");

        let got = r2_get_url(None, &url, 1024 * 1024)
            .await
            .expect("no transport error")
            .expect("under the cap");
        assert_eq!(got.len(), TOTAL);
        assert!(got.iter().all(|b| *b == b'x'), "the bytes must be the ones sent");
    }

    /// #1497: sealing runs off the async runtime, so a ticker keeps ticking.
    #[tokio::test]
    async fn sealing_an_upload_leaves_the_runtime_free() {
        let ticks = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ticker = {
            let (ticks, stop) = (Arc::clone(&ticks), Arc::clone(&stop));
            tokio::spawn(async move {
                while !stop.load(Ordering::Relaxed) {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    ticks.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        // Let the ticker start before the seal begins.
        tokio::task::yield_now().await;

        let data = Plaintext::Owned(vec![7u8; 48 * 1024 * 1024]);
        let started = std::time::Instant::now();
        let sealed = seal_off_runtime(data, false, crate::commands::shared_files::seal)
            .await
            .expect("seal");
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Relaxed);
        ticker.await.unwrap();

        assert!(sealed.image_meta.is_none());
        assert!(sealed.ciphertext.len() > 48 * 1024 * 1024);
        assert!(
            elapsed >= std::time::Duration::from_millis(20),
            "the seal finished in {elapsed:?}: too fast to tell whether it blocked"
        );
        assert!(
            ticks.load(Ordering::Relaxed) >= 3,
            "the runtime was blocked for the whole {elapsed:?} seal"
        );
    }

    /// Blurhash from a thumbnail (#1497), dimensions from the original.
    #[test]
    fn image_meta_reports_the_original_dimensions() {
        let img = image::RgbImage::from_fn(1200, 900, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode");
        let (hash, w, h) = compute_image_meta(&bytes).expect("meta");
        assert_eq!((w, h), (1200, 900));
        // A 4x3-component blurhash: 1 size + 1 max-AC + 4 DC + 2 per AC (11).
        assert_eq!(hash.len(), 1 + 1 + 4 + 2 * 11);
    }
}
