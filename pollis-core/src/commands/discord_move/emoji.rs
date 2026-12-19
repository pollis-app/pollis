//! A moving server's custom emoji become the group's (#1180, `docs/discord-move.md` →
//! "Custom emoji").
//!
//! At configure the admin's device downloads each of the server's emoji from Discord's CDN
//! (public links, no token), re-encodes it exactly as an upload would be
//! ([`crate::commands::emoji::encode_emoji`]: the same bytes, so the same content hash and the
//! one stored object, deduplicated across every group), and registers it to the group under a
//! shortcode from the shared policy (`pollis_import::shortcode`). A picture the group already
//! holds keeps its shortcode and uploads nothing. The relay gets the map, Discord emoji id →
//! `{ shortcode, hash }`, and writes every `<:name:id>` / `<a:name:id>` in the moved text as
//! the group's `<:shortcode:hash>` token, which every app (older ones included) already draws.
//! The relay never sees a picture; group custom emoji are stored unencrypted by design (#848).
//!
//! Best-effort throughout: an emoji that cannot be fetched, read or stored stays out of the
//! map, and the relay writes it as plain `:name:`. The move never fails over an emoji.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::stream::StreamExt as _;
use pollis_import::shortcode::{claim_existing, Allocator, Fitted};

use crate::commands::emoji::{encode_emoji, sha256_hex, store_encoded_emoji, EncodedEmoji};
use crate::state::AppState;

/// Overrides Discord's CDN origin (tests). Paths below it are Discord's (`/emojis/<id>.<ext>`).
pub const CDN_URL_ENV: &str = "POLLIS_DISCORD_CDN_URL";
const CDN: &str = "https://cdn.discordapp.com";

/// Discord allows 250 static and 250 animated emoji a server; a few more for slack.
pub const MAX_EMOJI: usize = 600;
/// Discord's own cap on an emoji file is 256 KiB; anything larger is not one of theirs.
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024;
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// Downloads and re-encodes at once.
const FETCH_CONCURRENCY: usize = 6;
/// Uploads and registrations at once.
const STORE_CONCURRENCY: usize = 8;

/// One server emoji as the move reads it from the guild (`GET /guilds/{id}` → `emojis`).
#[derive(Debug, Clone)]
pub(crate) struct ServerEmoji {
    pub id: String,
    pub name: String,
    pub animated: bool,
}

/// One entry of the map the relay rewrites the text by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub discord_id: String,
    pub shortcode: String,
    pub content_hash: String,
}

impl Mapped {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "id": self.discord_id, "shortcode": self.shortcode, "hash": self.content_hash })
    }
}

/// What one emoji's step decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The group already holds the picture under this shortcode.
    Existing(String),
    /// Upload and register under this shortcode.
    New(String),
    /// The same picture as an earlier emoji of the server: its shortcode, once that is stored.
    SameAs(String),
    /// No valid shortcode, or the picture could not be read.
    Skip,
}

/// The server's emoji, from the export the relay's preview gave, capped at [`MAX_EMOJI`].
pub(crate) fn server_emoji(export: &pollis_import::model::Export) -> Vec<ServerEmoji> {
    export
        .emoji
        .values()
        .filter(|e| !e.id.is_empty() && e.id.len() <= 20 && e.id.bytes().all(|b| b.is_ascii_digit()))
        .take(MAX_EMOJI)
        .map(|e| ServerEmoji { id: e.id.clone(), name: e.name.clone(), animated: e.animated })
        .collect()
}

/// The shortcode policy for a moving server, pure: `hashes` is each emoji's re-encoded content
/// hash (absent: it could not be read), `held` the group's shortcodes by content hash.
///
/// - A picture the group holds keeps its shortcode there (its own name or that name with a
///   suffix first), uploading nothing: so a configure tried again never makes copies.
/// - Otherwise the shared policy: lower-case, other characters to `_`, and a name the group
///   (or an earlier emoji of the server: Discord's `Pepe` and `pepe`) has gets `_2`, `_3`, ….
///   A name that is already a valid shortcode is fitted first, then the oldest emoji, so the
///   same server gets the same names.
/// - Two server emoji with one picture share one shortcode.
pub(crate) fn decide(
    emoji: &[ServerEmoji],
    hashes: &BTreeMap<String, String>,
    held: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, Decision> {
    let taken = held.values().flatten().cloned();
    let mut alloc = Allocator::with_existing(taken);
    let mut order: Vec<&ServerEmoji> = emoji.iter().collect();
    order.sort_by(|a, b| {
        let invalid = |e: &ServerEmoji| pollis_import::shortcode::normalise(&e.name) != e.name;
        invalid(a)
            .cmp(&invalid(b))
            .then_with(|| a.id.len().cmp(&b.id.len()))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut new_by_hash: BTreeMap<String, String> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for e in order {
        let Some(hash) = hashes.get(&e.id) else {
            out.insert(e.id.clone(), Decision::Skip);
            continue;
        };
        if let Some(code) = held.get(hash).and_then(|codes| claim_existing(&e.name, codes, false)) {
            out.insert(e.id.clone(), Decision::Existing(code.clone()));
            continue;
        }
        if let Some(code) = new_by_hash.get(hash) {
            out.insert(e.id.clone(), Decision::SameAs(code.clone()));
            continue;
        }
        let decision = match alloc.fit(&e.name) {
            Fitted::Ok(code) | Fitted::Renamed { shortcode: code, .. } => {
                new_by_hash.insert(hash.clone(), code.clone());
                Decision::New(code)
            }
            Fitted::Skipped { .. } => Decision::Skip,
        };
        out.insert(e.id.clone(), decision);
    }
    out
}

fn cdn_base() -> String {
    std::env::var(CDN_URL_ENV)
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| CDN.to_string())
}

/// Discord's link for one emoji's picture: a GIF for an animated one, else a PNG.
pub(crate) fn emoji_url(base: &str, e: &ServerEmoji) -> String {
    let ext = if e.animated { "gif" } else { "png" };
    format!("{base}/emojis/{}.{ext}", e.id)
}

fn client(https_only: bool) -> Option<reqwest::Client> {
    pollis_relay::tls::ensure_crypto_provider();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(https_only)
        .timeout(FETCH_TIMEOUT)
        .build()
        .ok()
}

/// The picture at `url`, at most [`MAX_DOWNLOAD_BYTES`]; `None` on anything else.
async fn download(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let mut resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() || resp.content_length().is_some_and(|n| n > MAX_DOWNLOAD_BYTES) {
        return None;
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if buf.len() as u64 + chunk.len() as u64 > MAX_DOWNLOAD_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    Some(buf)
}

/// Bring the server's emoji into the group (see the module docs) and answer the relay's map.
/// Never fails: what cannot be brought is left out.
pub(crate) async fn bring(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    emoji: Vec<ServerEmoji>,
) -> Vec<Mapped> {
    if emoji.is_empty() {
        return Vec::new();
    }
    let held_list = match crate::commands::emoji::list_group_emoji(group_id.to_string(), user_id.to_string(), state).await {
        Ok(list) => list,
        Err(e) => {
            crate::diag!("[discord_move] emoji: could not read the group's emoji, bringing none: {e}");
            return Vec::new();
        }
    };
    let mut held: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in held_list {
        held.entry(e.content_hash).or_default().push(e.shortcode);
    }
    let base = cdn_base();
    let Some(client) = client(base.starts_with("https://")) else {
        return Vec::new();
    };

    // Fetch and re-encode, a few at a time; decoding runs off the async threads.
    let fetched: Vec<(String, Option<EncodedEmoji>)> = futures_util::stream::iter(emoji.iter().cloned())
        .map(|e| {
            let client = client.clone();
            let url = emoji_url(&base, &e);
            async move {
                let Some(raw) = download(&client, &url).await else {
                    return (e.id, None);
                };
                let encoded = tokio::task::spawn_blocking(move || encode_emoji(&raw).ok()).await.ok().flatten();
                (e.id, encoded)
            }
        })
        .buffer_unordered(FETCH_CONCURRENCY)
        .collect()
        .await;
    let mut encoded: BTreeMap<String, EncodedEmoji> = BTreeMap::new();
    let mut hashes: BTreeMap<String, String> = BTreeMap::new();
    for (id, e) in fetched {
        if let Some(e) = e {
            hashes.insert(id.clone(), sha256_hex(&e.bytes));
            encoded.insert(id, e);
        }
    }

    let decisions = decide(&emoji, &hashes, &held);
    let mut mapped: Vec<Mapped> = Vec::new();
    let mut to_store: Vec<(String, String)> = Vec::new();
    for (id, d) in &decisions {
        match d {
            Decision::Existing(code) => mapped.push(Mapped {
                discord_id: id.clone(),
                shortcode: code.clone(),
                content_hash: hashes[id].clone(),
            }),
            Decision::New(code) => to_store.push((id.clone(), code.clone())),
            Decision::SameAs(_) | Decision::Skip => {}
        }
    }
    let stored: Vec<Option<Mapped>> = futures_util::stream::iter(to_store)
        .map(|(id, code)| {
            let e = encoded.get(&id);
            async move {
                let e = e?;
                match store_encoded_emoji(group_id.to_string(), code.clone(), e, state).await {
                    Ok(c) => Some(Mapped { discord_id: id, shortcode: c.shortcode, content_hash: c.content_hash }),
                    Err(err) => {
                        crate::diag!("[discord_move] emoji: one could not be stored: {err}");
                        None
                    }
                }
            }
        })
        .buffer_unordered(STORE_CONCURRENCY)
        .collect()
        .await;
    let added = stored.iter().flatten().count();
    let reused = mapped.len();
    mapped.extend(stored.into_iter().flatten());
    // A same-picture duplicate maps to its twin's shortcode only once that is stored.
    let stored_codes: BTreeMap<String, String> = mapped.iter().map(|m| (m.shortcode.clone(), m.content_hash.clone())).collect();
    for (id, d) in &decisions {
        if let Decision::SameAs(code) = d {
            if stored_codes.get(code) == hashes.get(id) {
                mapped.push(Mapped { discord_id: id.clone(), shortcode: code.clone(), content_hash: hashes[id].clone() });
            }
        }
    }
    crate::diag!(
        "[discord_move] emoji: {} of the server's {} brought ({added} added, {reused} already held)",
        mapped.len(),
        emoji.len()
    );
    mapped.sort_by(|a, b| a.discord_id.cmp(&b.discord_id));
    mapped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: &str, name: &str) -> ServerEmoji {
        ServerEmoji { id: id.into(), name: name.into(), animated: false }
    }

    fn h(c: char) -> String {
        c.to_string().repeat(64)
    }

    #[test]
    fn names_follow_the_shared_policy_and_held_pictures_keep_theirs() {
        let emoji = vec![e("10", "Dragon"), e("11", "dragon"), e("12", "blob"), e("13", "x"), e("14", "gone"), e("15", "dragon_copy")];
        let hashes: BTreeMap<String, String> =
            [("10", h('a')), ("11", h('b')), ("12", h('c')), ("13", h('d')), ("15", h('b'))].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        // The group has a different :dragon: and already holds blob's picture as :blobby:.
        let held: BTreeMap<String, Vec<String>> =
            [(h('f'), vec!["dragon".to_string()]), (h('c'), vec!["blobby".to_string()])].into_iter().collect();
        let d = decide(&emoji, &hashes, &held);
        // `dragon` is already valid, so it is fitted before `Dragon`: both clash with the group's.
        assert_eq!(d["11"], Decision::New("dragon_2".into()));
        assert_eq!(d["10"], Decision::New("dragon_3".into()));
        assert_eq!(d["12"], Decision::Existing("blobby".into()));
        assert_eq!(d["13"], Decision::Skip, "one character has no shortcode");
        assert_eq!(d["14"], Decision::Skip, "a picture that could not be read");
        assert_eq!(d["15"], Decision::SameAs("dragon_2".into()), "one picture, one shortcode");
    }

    #[test]
    fn a_configure_tried_again_reuses_every_emoji_it_stored() {
        let emoji = vec![e("10", "Dragon"), e("11", "dragon")];
        let hashes: BTreeMap<String, String> = [("10", h('a')), ("11", h('b'))].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let first = decide(&emoji, &hashes, &BTreeMap::new());
        let mut held: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, d) in &first {
            if let Decision::New(code) = d {
                held.entry(hashes[id].clone()).or_default().push(code.clone());
            }
        }
        let again = decide(&emoji, &hashes, &held);
        for (id, d) in &again {
            let Decision::New(code) = &first[id] else { panic!("{id}") };
            assert_eq!(d, &Decision::Existing(code.clone()));
        }
    }

    #[test]
    fn animated_emoji_are_fetched_as_gifs() {
        assert_eq!(emoji_url(CDN, &e("7", "a")), "https://cdn.discordapp.com/emojis/7.png");
        let animated = ServerEmoji { animated: true, ..e("8", "b") };
        assert_eq!(emoji_url(CDN, &animated), "https://cdn.discordapp.com/emojis/8.gif");
    }
}
