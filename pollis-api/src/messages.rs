//! Message envelopes, edits/deletes, reactions, watermarks, envelope GC and
//! attachment reference rows.
//!
//! Wire types only; see `pollis-delivery` for handling.

use serde::{Deserialize, Serialize};

/// What `message_envelope.sender_id` holds for every stored envelope, of every
/// kind (#331, #607, #2478): a non-identifying sentinel. The author is the MLS
/// credential inside the ciphertext, and recipients attribute by that alone.
/// The DS writes nothing else, and migration 000065 rewrites anything else.
pub const SEALED_SENDER_SENTINEL: &str = "sealed";

#[derive(Serialize, Deserialize)]
pub struct SendMessageBody {
    pub id: String,
    pub conversation_id: String,
    /// Sealed (issue #331): [`SEALED_SENDER_SENTINEL`], naming nobody.
    /// Unsealed (no current client): the acting user, held to the signer.
    /// Never stored either way: the envelope row always holds the sentinel
    /// (#2478, see `insert_envelope` in pollis-delivery).
    #[serde(default)]
    pub sender_id: Option<String>,
    /// The `"mls:<hex>"` ciphertext string the client persists — plain text, not
    /// binary, so no base64.
    pub ciphertext: String,
    #[serde(default)]
    pub reply_to_id: Option<String>,
    /// The delivery-cursor stamp; admitted only as canonical UTC RFC 3339 within the signature window (a future value blacks out the conversation).
    pub sent_at: String,
    /// Sealed sender flag (issue #331, `docs/metadata-minimization-design.md`
    /// §2). `1` → `sender_id` is a blinded sentinel; the true sender lives in the
    /// MLS credential. Absent (old clients / unsealed sends) → `0`.
    #[serde(default)]
    pub sealed: i64,
    /// Who to WAKE with a content-free push (#987, #843).
    ///
    /// * `None` → do not push at all (a suppressed send).
    /// * `Some([])` → every member. The DM and `@all` behaviour.
    /// * `Some([ids])` → only those, INTERSECTED with real membership
    ///   server-side, so this can only ever narrow the audience — never widen it
    ///   past the conversation.
    ///
    /// Since #1431 clients send `Some([])` for every group-channel message; muted recipients are dropped unless mentioned.
    #[serde(default)]
    pub push_to: Option<Vec<String>>,
    /// Members named by `@username` (#1431), pushed even if they muted the channel; absent → the non-empty `push_to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_mentions: Option<Vec<String>>,
    /// The MLS lineage the ciphertext was sealed at (#1041); with `epoch`, the DS refuses a non-head position. Absent → ungated.
    #[serde(default)]
    pub generation: Option<i64>,
    /// The MLS epoch the ciphertext was sealed at. See `generation`.
    #[serde(default)]
    pub epoch: Option<i64>,
    /// `SHA-256(delete_token)`, base64 — the per-envelope **deletion capability** (#1086); absent → membership-only deletes.
    #[serde(default)]
    pub delete_token_hash: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct EditMessageBody {
    pub envelope_id: String,
    pub conversation_id: String,
    pub target_message_id: String,
    /// The acting user: held to the signer, or the no-auth fallback. Never
    /// stored: the edit envelope's row holds [`SEALED_SENDER_SENTINEL`]
    /// (#2478); recipients authorize the edit by its MLS credential.
    #[serde(default)]
    pub sender_id: Option<String>,
    pub ciphertext: String,
    /// See [`SendMessageBody::sent_at`] — bounded exactly like a send's.
    pub sent_at: String,
    /// See [`SendMessageBody::generation`] — an edit is sealed exactly like a
    /// message and is gated exactly like one.
    #[serde(default)]
    pub generation: Option<i64>,
    /// See [`SendMessageBody::epoch`].
    #[serde(default)]
    pub epoch: Option<i64>,
    /// The TARGET message's deletion capability, base64 (#1086): an edit replaces a pending edit, which is a delete.
    #[serde(default)]
    pub delete_token: Option<String>,
}

/// The `409 Conflict` body for an envelope not at the log head (#1041); catch up, re-seal and post again.
#[derive(Debug, Serialize, Deserialize)]
pub struct EpochBehind {
    pub error: String,
    pub head_generation: i64,
    pub head_epoch: i64,
}

impl EpochBehind {
    pub const ERROR: &'static str = "epoch_behind";
}

#[derive(Serialize, Deserialize)]
pub struct DeleteMessageBody {
    pub message_id: String,
    pub conversation_id: String,
    /// The original author the client resolved (#607); trusted only for branching, never for a permission grant.
    #[serde(default)]
    pub msg_sender_id: Option<String>,
    /// No-auth fallback for the acting user.
    #[serde(default)]
    pub actor_id: Option<String>,
    /// The deletion-capability preimage (#1086), required by the self-delete branch when the row has a hash.
    #[serde(default)]
    pub delete_token: Option<String>,
}

/// Longest emoji sequence a reaction notification shows (#2531), in bytes. The longest RGI
/// sequences (family ZWJ with skin tones, subdivision flags) are about 35.
pub const NOTIFIABLE_EMOJI_MAX_BYTES: usize = 64;

/// What a reaction notification may show for a reaction's `emoji` (#2531): the emoji itself when
/// it is ONE emoji (a single pictograph, a ZWJ sequence, a flag, a keycap, with its modifiers),
/// `:name:` for a custom emoji token (`<:name:<64 hex>>`), or `None`: then the reaction is kept
/// but nobody is notified, so free text cannot reach a lock screen or an OS banner.
pub fn reaction_emoji_display(emoji: &str) -> Option<String> {
    if let Some(name) = custom_emoji_name(emoji) {
        return Some(format!(":{name}:"));
    }
    is_single_emoji(emoji).then(|| emoji.to_string())
}

/// `<:name:hash>` → `name` (name `[a-z0-9_]{2,32}`, hash 64 lowercase hex), the renderers' token.
fn custom_emoji_name(s: &str) -> Option<&str> {
    let inner = s.strip_prefix("<:")?.strip_suffix('>')?;
    let (name, hash) = inner.split_once(':')?;
    let name_ok = (2..=32).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    let hash_ok = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (name_ok && hash_ok).then_some(name)
}

/// A pictograph an emoji element can start with (Extended_Pictographic by its blocks). The
/// Enclosed Alphanumeric Supplement (U+1F100..=1F1FF) is text-like (boxed and circled letters
/// spell words), so only its emoji are in: 🅰 🅱 🅾 🅿 🆎 and 🆑..🆚; the regional indicators
/// there count only in pairs, as a flag.
fn is_pictograph(c: u32) -> bool {
    matches!(c,
        0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x2199 | 0x21A9..=0x21AA
        | 0x231A..=0x231B | 0x2328 | 0x23CF | 0x23E9..=0x23F3 | 0x23F8..=0x23FA | 0x24C2
        | 0x25AA..=0x25AB | 0x25B6 | 0x25C0 | 0x25FB..=0x25FE | 0x2600..=0x27BF
        | 0x2934..=0x2935 | 0x2B05..=0x2B07 | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55 | 0x3030 | 0x303D
        | 0x3297 | 0x3299 | 0x1F000..=0x1F0FF
        | 0x1F170..=0x1F171 | 0x1F17E..=0x1F17F | 0x1F18E | 0x1F191..=0x1F19A
        | 0x1F200..=0x1F3FA | 0x1F400..=0x1FAFF)
}

/// Code points that may follow a ZWJ: every one that does in an RGI ZWJ sequence
/// (scripts/emoji-test.txt, Emoji 16.0; a test re-derives it from the file). A ZWJ joining
/// anything else (👍‍👍, boxed letters) is not an emoji.
fn is_zwj_tail(c: u32) -> bool {
    matches!(c,
        0x2194..=0x2195 | 0x2620 | 0x2640 | 0x2642 | 0x2695..=0x2696 | 0x26A7 | 0x2708 | 0x2744
        | 0x2764 | 0x27A1 | 0x2B1B | 0x1F308 | 0x1F32B | 0x1F33E | 0x1F373 | 0x1F37C | 0x1F384
        | 0x1F393 | 0x1F3A4 | 0x1F3A8 | 0x1F3EB | 0x1F3ED | 0x1F466..=0x1F469 | 0x1F48B
        | 0x1F4A5 | 0x1F4A8 | 0x1F4AB | 0x1F4BB..=0x1F4BC | 0x1F525 | 0x1F527 | 0x1F52C
        | 0x1F5E8 | 0x1F680 | 0x1F692 | 0x1F7E9 | 0x1F7EB | 0x1F91D | 0x1F9AF..=0x1F9B3
        | 0x1F9BA | 0x1F9BC..=0x1F9BD | 0x1F9D1..=0x1F9D2 | 0x1FA79 | 0x1FAF2)
}

/// Emoji modifier bases: the code points an RGI emoji puts a skin tone on (scripts/emoji-test.txt;
/// a test re-derives it from the file).
fn is_modifier_base(c: u32) -> bool {
    matches!(c,
        0x261D | 0x26F9 | 0x270A..=0x270D | 0x1F385 | 0x1F3C2..=0x1F3C4 | 0x1F3C7
        | 0x1F3CA..=0x1F3CC | 0x1F442..=0x1F443 | 0x1F446..=0x1F450 | 0x1F466..=0x1F469
        | 0x1F46B..=0x1F46E | 0x1F470..=0x1F478 | 0x1F47C | 0x1F481..=0x1F483
        | 0x1F485..=0x1F487 | 0x1F48F | 0x1F491 | 0x1F4AA | 0x1F574..=0x1F575 | 0x1F57A
        | 0x1F590 | 0x1F595..=0x1F596 | 0x1F645..=0x1F647 | 0x1F64B..=0x1F64F | 0x1F6A3
        | 0x1F6B4..=0x1F6B6 | 0x1F6C0 | 0x1F6CC | 0x1F90C | 0x1F90F | 0x1F918..=0x1F91F
        | 0x1F926 | 0x1F930..=0x1F939 | 0x1F93D..=0x1F93E | 0x1F977 | 0x1F9B5..=0x1F9B6
        | 0x1F9B8..=0x1F9B9 | 0x1F9BB | 0x1F9CD..=0x1F9CF | 0x1F9D1..=0x1F9DD
        | 0x1FAC3..=0x1FAC5 | 0x1FAF0..=0x1FAF8)
}

const VS16: u32 = 0xFE0F;
const ZWJ: u32 = 0x200D;
const KEYCAP: u32 = 0x20E3;
const BLACK_FLAG: u32 = 0x1F3F4;
const TAG_END: u32 = 0xE007F;

fn is_skin_tone(c: u32) -> bool {
    (0x1F3FB..=0x1F3FF).contains(&c)
}

fn is_regional_indicator(c: u32) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&c)
}

/// One emoji, by the grammar of RGI sequences:
///
/// * a flag: two regional indicators;
/// * a keycap: `0-9`, `#` or `*`, an optional VS16, U+20E3;
/// * a subdivision flag: 🏴, tag characters, U+E007F;
/// * else ZWJ-joined elements, each a pictograph with at most ONE modifier: a VS16, or a skin
///   tone right after a modifier base. Every element after a ZWJ must be one RGI sequences join.
///
/// So boxed letters, chains of thumbs, tags after anything but 🏴 and stacked modifiers cannot
/// spell text in a notification.
fn is_single_emoji(s: &str) -> bool {
    if s.is_empty() || s.len() > NOTIFIABLE_EMOJI_MAX_BYTES {
        return false;
    }
    let cps: Vec<u32> = s.chars().map(|c| c as u32).collect();
    // A flag.
    if cps.len() == 2 && cps.iter().all(|c| is_regional_indicator(*c)) {
        return true;
    }
    // A keycap.
    if let Some(&first) = cps.first() {
        if first < 0x80 && (char::from_u32(first).is_some_and(|c| c.is_ascii_digit()) || first == u32::from(b'#') || first == u32::from(b'*')) {
            return cps[1..] == [KEYCAP] || cps[1..] == [VS16, KEYCAP];
        }
    }
    // A subdivision flag.
    if cps.first() == Some(&BLACK_FLAG) && cps.len() > 2 && cps.last() == Some(&TAG_END) {
        return cps[1..cps.len() - 1].iter().all(|c| (0xE0020..=0xE007E).contains(c));
    }
    // ZWJ-joined elements.
    for (i, element) in cps.split(|c| *c == ZWJ).enumerate() {
        let Some((&base, modifiers)) = element.split_first() else {
            // An empty element: a leading, trailing or doubled ZWJ.
            return false;
        };
        if !is_pictograph(base) || (i > 0 && !is_zwj_tail(base)) {
            return false;
        }
        match modifiers {
            [] => {}
            [VS16] => {}
            [tone] if is_skin_tone(*tone) && is_modifier_base(base) => {}
            _ => return false,
        }
    }
    true
}

#[derive(Serialize, Deserialize)]
pub struct ReactionBody {
    pub message_id: String,
    pub emoji: String,
    /// No-auth fallback for the reacting user.
    #[serde(default)]
    pub user_id: Option<String>,
    /// The conversation the reacted-to message belongs to, for the membership check (#1161); required once the envelope is GC'd.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// #2531: the reacted message's author, whom an ADD may notify. Sealed sender (000065) means
    /// the DS cannot know who wrote a message; the reactor's core does, from its decrypted copy.
    /// The DS notifies only a member of the conversation who is not the reactor, has no block
    /// with them either way, and allows it in `reaction_notifications`; it is never stored
    /// beyond the push handle. Absent (an older client, your own message) = nobody is notified.
    /// Ignored on remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct WatermarkBody {
    /// The actor must be a current member of this conversation (→ 403).
    pub conversation_id: String,
    /// No-auth fallback; when signed it must equal the authenticated user.
    #[serde(default)]
    pub user_id: Option<String>,
    /// When signed it must equal the SIGNING device (→ 403); the row is keyed
    /// on the verified device, never on this field alone.
    pub device_id: String,
    /// The DS-assigned position handled up to (#1087); the next fetch uses `seq > last_seq`, and it never rewinds.
    #[serde(default)]
    pub last_seq: Option<i64>,
    /// **Legacy** (#1087): the highest envelope `sent_at` handled, admitted only via `check_cursor_stamp`.
    pub last_fetched_at: String,
}

#[derive(Serialize, Deserialize)]
pub struct EnvelopeGcBody {
    pub conversation_id: String,
    /// `true` → DM cleanup query; `false` → group-channel cleanup query.
    pub is_dm: bool,
    /// No-auth fallback for the acting user.
    #[serde(default)]
    pub actor_id: Option<String>,
}

/// `POST /v1/attachments/register` — two variants, so the send path cannot omit the message id (#925). Untagged: wire form unchanged.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum AttachmentRegisterBody {
    /// Send path: register the object AND a reference (#690); declared FIRST because `untagged` tries variants in order.
    ForMessage {
        content_hash: String,
        r2_key: String,
        message_id: String,
        /// The message's deletion capability (#1086), proving authorship under sealed sender.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delete_token: Option<String>,
    },
    /// Upload-time dedup registration: the object exists, no message carries it
    /// yet, so there is no reference to count. Also what a pre-#690 client
    /// sends.
    ObjectOnly { content_hash: String, r2_key: String },
}

impl AttachmentRegisterBody {
    /// The object hash, whichever operation this is.
    pub fn content_hash(&self) -> &str {
        match self {
            Self::ForMessage { content_hash, .. } | Self::ObjectOnly { content_hash, .. } => {
                content_hash
            }
        }
    }

    /// The R2 key, whichever operation this is.
    pub fn r2_key(&self) -> &str {
        match self {
            Self::ForMessage { r2_key, .. } | Self::ObjectOnly { r2_key, .. } => r2_key,
        }
    }

    /// The message this registration references, if it is the send path.
    pub fn message_id(&self) -> Option<&str> {
        match self {
            Self::ForMessage { message_id, .. } => Some(message_id),
            Self::ObjectOnly { .. } => None,
        }
    }

    /// The deletion capability presented for the referenced message, if any.
    pub fn delete_token(&self) -> Option<&str> {
        match self {
            Self::ForMessage { delete_token, .. } => delete_token.as_deref(),
            Self::ObjectOnly { .. } => None,
        }
    }
}

/// `POST /v1/attachments/release` — the author of `message_id` stops
/// referencing `content_hash` without deleting the message: an edit replaced
/// its link-preview thumbnail (#1987), or removed one of its files (#2462).
///
/// Proof is the message's deletion capability, matched against the hash copied
/// onto the reference when it was registered, so it works after envelope GC
/// and releases nothing for anyone without it.
#[derive(Serialize, Deserialize)]
pub struct AttachmentReleaseBody {
    pub content_hash: String,
    pub message_id: String,
    pub delete_token: String,
}

/// The id prefix of a shared attachment object (#2109): one stored object per
/// distinct file, across every account. A v1 object's id is 64 bare hex
/// characters (a random file id, #1382), so the two can never collide.
pub const SHARED_OBJECT_PREFIX: &str = "v2-";

/// The SHA-256 a shared object id names, or `None` when `id` is not one.
///
/// A shared object's id is `v2-` + the lowercase hex SHA-256 of its stored
/// bytes (the ciphertext), so the store can refuse bytes that do not match
/// their name. It is not the plaintext digest and it is not key material.
pub fn shared_object_digest(id: &str) -> Option<[u8; 32]> {
    let hex = id.strip_prefix(SHARED_OBJECT_PREFIX)?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in hex.as_bytes().chunks(2).enumerate() {
        let nibble = |b: u8| if b.is_ascii_digit() { b - b'0' } else { b - b'a' + 10 };
        out[i] = (nibble(pair[0]) << 4) | nibble(pair[1]);
    }
    Some(out)
}

/// True when `id` names a shared attachment object.
pub fn is_shared_object_id(id: &str) -> bool {
    shared_object_digest(id).is_some()
}

/// True when `id` is an attachment object id of either kind: 64 hex
/// characters (v1, #1382) or a shared object id (#2109). Safe as one path
/// component either way.
pub fn is_attachment_id(id: &str) -> bool {
    (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())) || is_shared_object_id(id)
}

/// The one R2 key a shared object may live at.
pub fn shared_object_key(id: &str) -> String {
    format!("media/{id}.enc")
}

/// The headers a PUT of shared object `id` must carry, which the DS signs into
/// the presigned URL (#2109): the SHA-256 the id names, which R2 checks the
/// body against, and `If-None-Match: *`, which makes the write create-only.
/// Empty for any other id. The DS and the client both call this, so the
/// signed values and the sent ones cannot differ.
pub fn shared_object_put_headers(id: &str) -> Vec<(&'static str, String)> {
    use base64::Engine as _;
    match shared_object_digest(id) {
        Some(digest) => vec![
            ("if-none-match", "*".to_string()),
            (
                "x-amz-checksum-sha256",
                base64::engine::general_purpose::STANDARD.encode(digest),
            ),
        ],
        None => Vec::new(),
    }
}

/// `POST /v1/attachments/claim` — "I am about to send shared object
/// `content_hash`" (#2109). Holds the object for the caller until their
/// reference lands (a lease), and says whether its bytes still need uploading.
#[derive(Serialize, Deserialize)]
pub struct AttachmentClaimBody {
    pub content_hash: String,
}

/// `POST /v1/attachments/format` — "how do I upload a new attachment?" (#2109).
/// Asked before each upload, so the DS's switch takes effect without a client
/// release: v2 uploads stay off until every build in the stores opens them.
#[derive(Serialize, Deserialize)]
pub struct AttachmentFormatBody {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentFormatResponse {
    /// `true`: upload a shared object (claim, then PUT if asked). `false`: v1.
    pub shared: bool,
}

/// What a claim found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentClaimStatus {
    /// The object is stored: register a reference, upload nothing.
    Stored,
    /// Nothing is stored under this id: upload it, then register it.
    Upload,
    /// The DS is deleting this object right now: ask again shortly.
    Busy,
    /// The operator removed this file; it cannot be stored or sent again.
    Removed,
}

/// The error code a DS answer carries for a file the operator removed: the
/// download presign answers `410` with it, so clients show "File removed"
/// instead of retrying.
pub const ATTACHMENT_REMOVED: &str = "attachment_removed";



#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentClaimResponse {
    pub status: AttachmentClaimStatus,
}

#[derive(Serialize, Deserialize)]
pub struct AttachmentDeleteBody {
    pub content_hash: String,
    /// The message being deleted (#690): release its reference first; absent → release nothing.
    #[serde(default)]
    pub message_id: Option<String>,
}

/// `POST /v1/reactions/add` — add the authenticated user's reaction.
///
/// A transparent newtype over [`ReactionBody`], so each endpoint has its own path type.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct AddReaction(pub ReactionBody);

/// `POST /v1/reactions/remove` — remove the authenticated user's reaction. See
/// [`AddReaction`] for why this is a newtype.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct RemoveReaction(pub ReactionBody);

#[cfg(test)]
mod reaction_emoji_tests {
    use super::*;

    /// The vectors both validators read (the frontend's `reactionEmojiDisplay` tests too).
    fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!("reaction_emoji_vectors.json")).unwrap()
    }

    #[test]
    fn the_shared_vectors_hold() {
        let v = vectors();
        for ok in v["accepted"].as_array().unwrap() {
            let ok = ok.as_str().unwrap();
            assert_eq!(reaction_emoji_display(ok).as_deref(), Some(ok), "{ok:?} {:x?}", ok.chars().map(|c| c as u32).collect::<Vec<_>>());
        }
        for bad in v["rejected"].as_array().unwrap() {
            let bad = bad.as_str().unwrap();
            assert_eq!(reaction_emoji_display(bad), None, "{bad:?} {:x?}", bad.chars().map(|c| c as u32).collect::<Vec<_>>());
        }
    }

    /// Every RGI emoji (all qualification levels) is one emoji, and the ZWJ-tail and
    /// modifier-base tables are exactly what the file uses.
    #[test]
    fn every_rgi_emoji_is_accepted_and_the_tables_match_the_file() {
        let file = include_str!("../../scripts/emoji-test.txt");
        let mut tails = std::collections::BTreeSet::new();
        let mut bases = std::collections::BTreeSet::new();
        let mut checked = 0;
        for line in file.lines() {
            let Some((cps, rest)) = line.split_once(';') else { continue };
            if line.starts_with('#') || rest.trim_start().starts_with("component") {
                continue;
            }
            let cps: Vec<u32> = cps.split_whitespace().map(|h| u32::from_str_radix(h, 16).unwrap()).collect();
            for (i, c) in cps.iter().enumerate() {
                if *c == ZWJ {
                    tails.insert(cps[i + 1]);
                }
                if is_skin_tone(*c) && i > 0 {
                    bases.insert(cps[i - 1]);
                }
            }
            let s: String = cps.iter().map(|c| char::from_u32(*c).unwrap()).collect();
            assert!(reaction_emoji_display(&s).is_some(), "RGI {s:?} {cps:x?} refused");
            checked += 1;
        }
        assert!(checked > 4000, "read only {checked} lines");
        for c in 0x20..=0x1FFFF_u32 {
            assert_eq!(is_zwj_tail(c), tails.contains(&c), "ZWJ tail table differs at {c:x}");
            assert_eq!(is_modifier_base(c), bases.contains(&c), "modifier base table differs at {c:x}");
        }
    }

    #[test]
    fn a_custom_emoji_token_shows_as_its_shortcode() {
        let hash = "a".repeat(64);
        assert_eq!(reaction_emoji_display(&format!("<:party_parrot:{hash}>")).as_deref(), Some(":party_parrot:"));
        assert_eq!(reaction_emoji_display(&format!("<:Bad Name:{hash}>")), None);
        assert_eq!(reaction_emoji_display("<:party:short>"), None);
        assert_eq!(reaction_emoji_display(&format!("<:x:{hash}>")), None);
    }
}
