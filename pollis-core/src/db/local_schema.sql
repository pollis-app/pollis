CREATE TABLE IF NOT EXISTS kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS identity_key (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    public_key BLOB NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- NOTE: signed_prekey, one_time_prekey, signal_session, group_sender_key were
-- Signal Protocol tables removed in favour of MLS. They are not created for new
-- local databases. Existing databases may still have these tables but nothing
-- reads from or writes to them.

CREATE TABLE IF NOT EXISTS message (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    content TEXT,
    reply_to_id TEXT,
    sent_at TEXT NOT NULL,
    received_at TEXT NOT NULL DEFAULT (datetime('now')),
    delivered INTEGER NOT NULL DEFAULT 0,
    edited_at TEXT,
    deleted_at TEXT,
    -- ULID of the thread root this message replies into, NULL for an ordinary
    -- channel message (#825). Only ever populated from the decrypted MLS
    -- payload — it is never sent to, or read from, the DS.
    --
    -- This column is ALSO added to pre-existing databases by
    -- `add_missing_columns` in `local.rs`; CREATE TABLE IF NOT EXISTS is a
    -- no-op once the table exists, so this line only serves fresh DBs.
    thread_id TEXT,
    -- Set on a PLACEHOLDER row (#1312): an envelope this device was entitled to
    -- read but never decrypted, written when the ingest cursor moves past it so
    -- the loss shows in the conversation instead of vanishing. The value is the
    -- reason (see `messages::loss::Reason`); a placeholder never holds content.
    -- Also added to existing DBs by `add_missing_columns`.
    undecryptable TEXT CHECK (
        undecryptable IS NULL
        OR (undecryptable IN ('stranded', 'failed', 'lineage') AND content IS NULL)
    ),
    -- The durable outbox (#1335). NULL for every delivered or received row.
    -- 'pending' = this device's own message, stored BEFORE any network work and
    -- not yet confirmed by the DS; 'failed' = its last delivery attempt failed
    -- in a way a later attempt may not; 'rejected' = the DS refused it in a way
    -- no retry fixes (not a member, conversation gone, malformed). The outbox
    -- drain (after unlock, on reconnect, on resume) retries pending and failed,
    -- never rejected; an explicit Retry tries any of them; delivery clears it.
    -- The renderers show failed and rejected alike. An unsent row is
    -- always a real message — never a placeholder. Also added to existing DBs
    -- by `add_missing_columns`.
    send_state TEXT CHECK (
        send_state IS NULL
        OR (send_state IN ('pending', 'failed', 'rejected') AND undecryptable IS NULL AND content IS NOT NULL)
    ),
    -- What the DS stores so only the author can delete the message (#1086): a hash, not the
    -- capability. Written with an outgoing row, while the app is unlocked, so a send that
    -- outlives the app can still carry it (`notify::outbox`). Also added to existing DBs.
    delete_hash TEXT,
    -- 'transfer' on a row copied from another of this account's devices
    -- (#1735), NULL on every row this device received or sent itself. A
    -- notification never previews a transferred row (`notify::fetch`). Also
    -- added to existing DBs by `add_missing_columns`; must stay identical to
    -- its `ADDITIVE_COLUMNS` entry.
    origin TEXT CHECK (origin IS NULL OR origin = 'transfer'),
    -- The sender-built preview of the message's first link (#1987), as
    -- `link_preview::wire::LinkPreview` JSON. Written only after
    -- `wire::decode`/`from_stored` accepted it against this row's text; never
    -- carried by history transfer. Cleared with `content` by the trigger below,
    -- so a deleted message can never keep a preview. Also added to existing
    -- DBs by `add_missing_columns`; must stay identical to its entry there.
    link_preview TEXT,
    -- A forwarded message's origin (#1180): who wrote it outside Pollis, as
    -- `pollis_app_manifest::MessageOrigin` JSON, from the message's `0xFA`
    -- trailer (or, on the sending bot's own row, from its send). Written only
    -- after `MessageOrigin::from_json` accepted it; re-checked on every read.
    -- Kept across edits; cleared with `content` by the trigger below. Not
    -- `origin`, which marks a transferred row. Also in `ADDITIVE_COLUMNS`.
    forward_origin TEXT,
    -- That origin's source message id (a Discord message id), so a forwarded
    -- reply finds the message it answers and the bot finds the message it
    -- forwarded when the source edits or deletes it. Also in `ADDITIVE_COLUMNS`;
    -- indexed by `db::local::MESSAGE_INDEXES`.
    origin_source_id TEXT
);

-- A message without text has no preview (#1987): every path that clears
-- `content` (delete, redaction, retention, transfer merge) clears this too,
-- without each having to remember it.
-- A deleted forwarded message keeps no author name either (#1180).
CREATE TRIGGER IF NOT EXISTS message_forward_origin_follows_content
AFTER UPDATE OF content ON message
WHEN NEW.content IS NULL AND NEW.forward_origin IS NOT NULL
BEGIN
    UPDATE message SET forward_origin = NULL WHERE id = NEW.id;
END;

CREATE TRIGGER IF NOT EXISTS message_link_preview_follows_content
AFTER UPDATE OF content ON message
WHEN NEW.content IS NULL AND NEW.link_preview IS NOT NULL
BEGIN
    UPDATE message SET link_preview = NULL WHERE id = NEW.id;
END;

-- Envelopes this device has already accounted for, that leave no `message`
-- row of their own (#1312): ones it POSTED ('own') — under sealed sender
-- nothing on an envelope says who sent it, and a device cannot decrypt its own
-- MLS messages — and control frames (receipts, deletes, edits) it already
-- OPENED ('opened'), since an MLS message cannot be decrypted twice and an
-- envelope can be fetched again. Without this list each would look like a lost
-- message when it comes back through the fetch. Pruned past the DS's longest
-- envelope retention.
CREATE TABLE IF NOT EXISTS known_envelope (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('own', 'opened')),
    recorded_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- The conversation and thread-summary indexes (#2171, #2172) are NOT here: this
-- batch is replayed by every open, the headless readers' included, and a
-- multi-second index build must never run there. `db::local::MESSAGE_INDEXES`
-- holds them; only the app's own open builds them, under the cross-process state
-- lock. The retired `idx_message_conversation (conversation_id, sent_at)` is
-- dropped there once its replacement exists, and is not recreated here either.

-- Thread lookup: fetching one thread's replies, and counting replies per root.
-- Created on every open like the eviction index above, so existing DBs gain it
-- without a schema-version bump (which would wipe history).
CREATE INDEX IF NOT EXISTS idx_message_thread ON message(thread_id, sent_at);

-- Eviction scan index: lookback/retention sweeps delete by received_at. Run on
-- every open (this schema is re-applied each open) so existing DBs gain it
-- without a schema-version bump (which would wipe history).
CREATE INDEX IF NOT EXISTS idx_message_received_at ON message(received_at);

-- Attachment bytes an unsent message still has to upload (#1335). A send with
-- attachments stores them here BEFORE its `message` row and before any network
-- work — one row per attachment, each in its own short insert so a large
-- message never holds the database lock across all its files — and then writes
-- the message row, which is the commit point. So a process killed mid-upload
-- loses nothing: the outbox drain uploads them, rewrites the row's content to
-- the final `_att` envelope, deletes these rows, and only then posts. Bytes
-- whose message row was never written (killed between the two) are swept when
-- the database opens. No foreign key, for that reason: the bytes exist before
-- the row. The bytes are plaintext only inside this SQLCipher database
-- (encrypted under the session's db_key) — never a file on disk (#1000).
-- Deleted once uploaded and with their message on a discard; kept across a
-- keep-data sign-out like the rest of the outbox.
CREATE TABLE IF NOT EXISTS outbox_attachment (
    message_id   TEXT NOT NULL,
    position     INTEGER NOT NULL CHECK (position >= 0),
    filename     TEXT NOT NULL,
    content_type TEXT NOT NULL,
    data         BLOB NOT NULL,
    -- Renderer-computed metadata (a video's poster blurhash and size); the
    -- upload's own values win when it produces them, as on the renderer path.
    blurhash     TEXT,
    width        INTEGER,
    height       INTEGER,
    -- Marked sensitive in the composer (#1568); written into the envelope as
    -- `sens`. Must stay identical to its `ADDITIVE_COLUMNS` entry in local.rs.
    sensitive    INTEGER NOT NULL DEFAULT 0 CHECK (sensitive IN (0, 1)),
    -- A video's bounded poster JPEG, base64 (#1837); written into the envelope
    -- as `pv`. Must stay identical to its `ADDITIVE_COLUMNS` entry in local.rs.
    poster       TEXT,
    -- 1 for a link-preview thumbnail (#1987) rather than an attachment: it
    -- uploads in the same pass but goes into the preview trailer, never `_att`,
    -- so it is in no gallery, search result or export. Must stay identical to
    -- its `ADDITIVE_COLUMNS` entry in local.rs.
    link_preview INTEGER NOT NULL DEFAULT 0 CHECK (link_preview IN (0, 1)),
    PRIMARY KEY (message_id, position)
);

-- An edit of one of this device's own messages that the DS has not confirmed
-- yet (#1555) — the outbox for edits. `edit_message` stores it here BEFORE any
-- network work and leaves the `message` row alone; only once the DS holds the
-- edit envelope does one transaction write the new text to the row and delete
-- this one. So a process killed in between never leaves the sender's copy
-- showing text no other member has: the row still holds what everyone holds,
-- and the drain (after unlock, on reconnect, on resume) posts the edit again.
-- The read paths show the pending text, with `edit_state`, over the row.
--
-- One per target: a newer edit replaces an unconfirmed older one, as the DS
-- replaces a target's pending edit envelope. `envelope_id` is kept across
-- every attempt at the same edit, so a retry after a post that landed unseen
-- replaces that envelope with one carrying the same text. Same states as
-- `message.send_state`; the drain retries pending and failed, never rejected.
-- Kept across a keep-data sign-out like the rest of the outbox.
CREATE TABLE IF NOT EXISTS outbox_edit (
    target_message_id TEXT PRIMARY KEY,
    envelope_id       TEXT NOT NULL UNIQUE,
    conversation_id   TEXT NOT NULL,
    sender_id         TEXT NOT NULL,
    content           TEXT NOT NULL,
    send_state        TEXT NOT NULL DEFAULT 'pending'
                      CHECK (send_state IN ('pending', 'failed', 'rejected')),
    -- The edit's link preview (#1987), `LinkPreview` JSON; NULL = the edited
    -- message has none. Its thumbnail, until uploaded, is the target's
    -- `outbox_attachment` row with `link_preview = 1`. Also in `ADDITIVE_COLUMNS`.
    link_preview      TEXT,
    created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- The outbox drain's scan (#1335): only unsent rows, which are few.
CREATE INDEX IF NOT EXISTS idx_message_send_state ON message(sent_at) WHERE send_state IS NOT NULL;
-- A conversation's unsent line, in order (#1636): the outbox's ahead pass and re-stamp.
CREATE INDEX IF NOT EXISTS idx_message_unsent_line ON message(conversation_id, sent_at, id) WHERE send_state IS NOT NULL;

CREATE TABLE IF NOT EXISTS dm_conversation (
    id TEXT PRIMARY KEY,
    peer_user_id TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- User preferences (local-first mirror of remote user_preferences).
-- Single-row table — the DB file is already scoped to one user.
-- No seed row: a missing (or literal '{}') row tells get_preferences to pull
-- from remote and cache here. save_preferences upserts into this table.
CREATE TABLE IF NOT EXISTS preferences (
    preferences TEXT NOT NULL DEFAULT '{}',
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

-- UI state (window geometry, etc.)
CREATE TABLE IF NOT EXISTS ui_state (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
INSERT OR IGNORE INTO ui_state (key, value) VALUES ('window_state', '{"width":1024,"height":768,"x":0,"y":0}');

-- MLS StorageProvider backend.
-- All openmls state is stored here via MlsStore (src/signal/mls_storage.rs).
-- scope = entity-type discriminator string (see MLSProgress.md for convention).
-- key   = serde_json-serialised lookup key (hash_ref, group_id, public_key, …).
-- value = serde_json-serialised entity value.
CREATE TABLE IF NOT EXISTS mls_kv (
    scope TEXT    NOT NULL,
    key   BLOB    NOT NULL,
    value BLOB    NOT NULL,
    PRIMARY KEY (scope, key)
);

-- When this device last rotated its OWN leaf in a group (issue #666).
-- openmls keeps `unmerged_leaves` crate-private, so a device cannot ask the
-- ratchet tree "is my leaf still unmerged?"; it tracks its own rotations here
-- instead. Absence of a row means "never rotated" — which is exactly the
-- post-join state whose unmerged leaf inflates every other member's commits.
CREATE TABLE IF NOT EXISTS mls_self_update (
    conversation_id TEXT PRIMARY KEY,
    last_epoch      INTEGER NOT NULL,
    last_at         TEXT NOT NULL
);

-- Which suite GENERATION of a conversation's MLS group this device is on
-- (#454 P4). MLS binds the ciphersuite into the group, so upgrading a live
-- conversation to the post-quantum hybrid suite means standing up a SUCCESSOR
-- group and moving the roster into it — a second lineage, restarting at epoch 0.
--
-- Absence of a row means generation 0, which is every group that exists today,
-- so this table is inert until a conversation actually migrates. The value is
-- the lineage this device currently READS AND WRITES; a successor group that has
-- been created locally but not yet adopted (its predecessor is still being
-- drained) is stored under its own openmls GroupId and is invisible until this
-- row advances. See `commands/mls/generation.rs`.
CREATE TABLE IF NOT EXISTS mls_generation (
    conversation_id TEXT PRIMARY KEY,
    generation      INTEGER NOT NULL,
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS user_cache (
    id         TEXT PRIMARY KEY,
    username   TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    -- #2085: the display name, so message rows carry it beside the handle.
    preferred_name TEXT
);

-- Per-group alias names (#2003) this device last read for each group, so a
-- push for a group message names the sender as that group shows them without
-- a network round trip. Refreshed whole on every read of the group's aliases
-- (`commands::groups::aliases`); a miss falls back to the username, as before.
-- Best-effort and disposable, like `user_cache`.
CREATE TABLE IF NOT EXISTS group_alias_cache (
    group_id     TEXT NOT NULL,
    user_id      TEXT NOT NULL,
    display_name TEXT NOT NULL,
    updated_at   TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (group_id, user_id)
);

-- Delivery / read receipts for DM messages (#857).
--
-- PER MESSAGE, PER READER, PER KIND — never a boolean on the message. A DM can
-- have several members, so "who has received this" and "who has read this" are
-- sets, and the 1:1 case is just the N=1 row count. `reader_id` is always the
-- MLS credential recovered from inside the receipt's ciphertext, so a member can
-- only ever speak for themselves.
--
-- Device-local by design: a receipt is a fact this device has learned, and
-- keeping it off the server is the whole point — the DS never sees who read
-- what, or when. `at` is the reader's own timestamp, carried inside the
-- authenticated ciphertext.
CREATE TABLE IF NOT EXISTS message_receipt (
    message_id TEXT NOT NULL,
    reader_id  TEXT NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('delivered', 'read')),
    at         TEXT NOT NULL,
    PRIMARY KEY (message_id, reader_id, kind)
);
CREATE INDEX IF NOT EXISTS idx_message_receipt_message ON message_receipt(message_id);

-- "Read implies delivered" enforced at the LOWEST layer (see
-- docs/backend-core-invariants.md): you cannot have read a message your device
-- never received. Recording a read materialises the matching delivered row, so
-- the state "read but not delivered" is physically unrepresentable rather than
-- something every caller has to remember to maintain.
CREATE TRIGGER IF NOT EXISTS message_receipt_read_implies_delivered
AFTER INSERT ON message_receipt
WHEN NEW.kind = 'read'
BEGIN
    INSERT OR IGNORE INTO message_receipt (message_id, reader_id, kind, at)
    VALUES (NEW.message_id, NEW.reader_id, 'delivered', NEW.at);
END;

-- Safety-number / contact verification pins (Signal-style).
-- TOFU: the first account_id_pub seen for a peer is stored here. A later
-- mismatch is surfaced as a "changed" status and clears `verified`. Lives
-- in the local (secrets) DB so a malicious Turso write to
-- users.account_id_pub is detectable client-side.
CREATE TABLE IF NOT EXISTS contact_verification (
    peer_user_id     TEXT PRIMARY KEY,
    account_id_pub   BLOB NOT NULL,
    identity_version INTEGER NOT NULL,
    verified         INTEGER NOT NULL DEFAULT 0,
    first_seen_at    TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at       TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Safety-number change notices (#1605): one row per actual change of a pinned
-- key, durable, so a change found by ANY ingest path (the app, the iOS
-- Notification Service Extension, the Android FCM service) reaches the user.
-- The live `KeyChanged` event only has a listener while the desktop app runs;
-- a headless fetch has none, so the event alone lost those changes.
--
-- Written by the TRIGGER below, never by Rust: every path that re-pins a key
-- (batch TOFU on ingest and reconcile, the single-peer helper, Mark verified
-- re-pinning the current key) goes through `contact_verification`, so the
-- notice cannot be forgotten by a new call site. The WHEN clause compares the
-- row's OLD value at write time, under SQLite's write lock, so two processes
-- that both saw the old pin (the extension, then the app) write one notice:
-- the second UPDATE sets the key it already has and the trigger does not fire.
-- A first pin is an INSERT and is not a change.
--
-- Per PEER, not per conversation: the change is to the person's key, and the
-- path that noticed it may be a group reconcile. Every DM timeline with that
-- peer shows it at `detected_at` (Signal does the same).
CREATE TABLE IF NOT EXISTS key_change_notice (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    peer_user_id       TEXT NOT NULL,
    old_account_id_pub BLOB NOT NULL,
    new_account_id_pub BLOB NOT NULL CHECK (new_account_id_pub != old_account_id_pub),
    detected_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_key_change_notice_peer
    ON key_change_notice(peer_user_id, detected_at);

CREATE TRIGGER IF NOT EXISTS contact_verification_key_change
AFTER UPDATE OF account_id_pub ON contact_verification
WHEN OLD.account_id_pub IS NOT NEW.account_id_pub
BEGIN
    INSERT INTO key_change_notice (peer_user_id, old_account_id_pub, new_account_id_pub)
    VALUES (NEW.peer_user_id, OLD.account_id_pub, NEW.account_id_pub);
END;

-- The account's verification decisions, one per contact (#2482), as synced
-- between this user's own devices (`commands::verification_sync`). A pin in
-- `contact_verification` is this device's view of a peer's key; a record here
-- is the HUMAN's decision about one key: "I compared the key with this
-- SHA-256 fingerprint and it matched" (verified = 1) or "not verified" (0).
--
-- `contact_verification.verified` is derived from it: a pin shows verified
-- only when the record says verified AND its fingerprint is the pinned key's,
-- so a later key change un-verifies even while the record still says verified.
--
-- Merge: the later `decided_at` wins; on a tie "not verified" wins. Rows are
-- never deleted: a decision must keep beating an older one on another device.
CREATE TABLE IF NOT EXISTS verification_record (
    peer_user_id TEXT PRIMARY KEY,
    -- Lowercase hex SHA-256 of the account key the decision is about.
    key_fp       TEXT NOT NULL CHECK (length(key_fp) = 64),
    verified     INTEGER NOT NULL CHECK (verified IN (0, 1)),
    -- UTC, ISO 8601 with milliseconds; ordered as text.
    decided_at   TEXT NOT NULL
);


-- Saved / bookmarked messages (#854).
--
-- DEVICE-LOCAL BY DESIGN. Bookmarks are never sent to the DS or Turso and there
-- is no sync endpoint for them. Which messages a user chose to save is exactly
-- the kind of per-message interest metadata the threat model says the untrusted
-- server must never learn — syncing it would hand the server a ranked list of
-- the conversations and moments a user cares most about, which is strictly more
-- than it learns from envelope delivery alone. The cost is that bookmarks do not
-- follow you to a new device, which is consistent with accepted loss (2) in
-- CLAUDE.md: a new device starts empty (unless the user copies history from another
-- of their enrolled devices, #1735 — which copies messages, never bookmarks).
--
-- No foreign key to `message`: a bookmark is allowed to outlive local retention
-- eviction. The saved-items list resolves each row against `message` at read
-- time and renders an honest "you do not have this message" placeholder when the
-- join misses, rather than making the row silently disappear.
--
-- Additive CREATE TABLE IF NOT EXISTS — this file is re-applied on every open,
-- so existing databases gain the table with no LOCAL_SCHEMA_VERSION bump (a bump
-- would DELETE the user's message history; see the comment in local.rs).
-- Where the human has read up to, per conversation (#844).
--
-- A CURSOR, not a count. Unread state used to be an in-memory MobX field that
-- only the live-event dispatcher wrote, so a restart marked everything read and
-- anything that arrived while offline never badged at all — users silently
-- missed messages. A count cannot survive a restart honestly because it has no
-- way to say *which* messages it counted; a cursor can, and the count is then
-- derived from the `message` rows that ingest has already stored.
--
-- The position is the pair `(last_read_at, last_read_message_id)`, matching the
-- `ORDER BY sent_at DESC, id DESC` the message list itself uses — `sent_at`
-- alone is a sender-supplied timestamp and two messages can share one.
--
-- The cursor only ever moves FORWARD (see `advance_read_cursor`). That is what
-- makes multi-device merge a `max()` with no locking and no conflict
-- resolution: applying the same or an older position is a no-op, so devices
-- converge whatever order their updates arrive in.
CREATE TABLE IF NOT EXISTS read_cursor (
    conversation_id      TEXT PRIMARY KEY,
    last_read_at         TEXT NOT NULL,
    last_read_message_id TEXT NOT NULL,
    updated_at           TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS bookmark (
    message_id      TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    created_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

-- The saved-items surface lists newest-first across all conversations.
CREATE INDEX IF NOT EXISTS idx_bookmark_created_at ON bookmark(created_at DESC);

-- ── Full-text message search (#850) ──────────────────────────────────────────
--
-- ADDITIVE ONLY. Every statement below is `IF NOT EXISTS` and this file is
-- re-applied on every open, so an existing database gains the index with
-- nothing lost. Bumping LOCAL_SCHEMA_VERSION to add it would DELETE the user's
-- database including their MLS state — see the comment in `local.rs`.
--
-- `content=''` makes this a CONTENTLESS index: FTS5 stores the term dictionary
-- and nothing else, which is what keeps the cost at ~11 MB per 100k messages
-- and, more importantly, keeps a second copy of every decrypted message body
-- out of the file (still SQLCipher ciphertext at rest, but one copy is enough). Snippets are cut in Rust from `message.content`, not by
-- `snippet()`, which a contentless table cannot answer anyway.
--
-- `remove_diacritics 2` is what makes `cafe` find `café`, `resume` find
-- `résumé` and `nandu` find `Ñandú`. CJK is handled a layer up, by
-- `pollis_search_text` emitting overlapping bigrams — `unicode61` tokenises a
-- whole Han run as one token and `trigram` needs three characters, so neither
-- can find a two-character Chinese word.
CREATE VIRTUAL TABLE IF NOT EXISTS message_fts USING fts5(
    body,
    content='',
    tokenize="unicode61 remove_diacritics 2"
);

-- The index is maintained by TRIGGERS, not by the Rust write sites.
--
-- There are three INSERT sites, six UPDATE sites and one DELETE site on this
-- table today. Covering them by hand is the "code discipline" rung CLAUDE.md
-- ranks last, and a write path added next year would silently stop indexing.
-- A trigger is a DB-level guarantee: a row cannot be written without the index
-- learning about it. `db::local::tests::the_search_index_cannot_drift` is the
-- invariant test.
--
-- Both the delete and the insert halves call `pollis_search_text`, which is
-- registered on every connection in `local.rs`. A contentless FTS5 table is
-- told what to remove by being handed the body it indexed, which is why that
-- function must stay deterministic.
CREATE TRIGGER IF NOT EXISTS message_fts_ai AFTER INSERT ON message
WHEN new.content IS NOT NULL AND new.deleted_at IS NULL
BEGIN
    INSERT INTO message_fts (rowid, body) VALUES (new.rowid, pollis_search_text(new.content));
END;

-- Both delete-halves below additionally check `message_fts_docsize` — FTS5's
-- own per-row shadow table — so the 'delete' command is only ever issued for a
-- row the index actually holds. This is not an optimisation: until the
-- backfill reaches a pre-existing row, that row is unindexed, and a contentless
-- 'delete' against a rowid the index doesn't know HARD-ERRORS with
-- SQLITE_CORRUPT ("database disk image is malformed"), aborting whatever write
-- fired the trigger — the retention sweep on the very first post-upgrade open
-- being the deterministic case.
CREATE TRIGGER IF NOT EXISTS message_fts_ad AFTER DELETE ON message
WHEN old.content IS NOT NULL AND old.deleted_at IS NULL
BEGIN
    INSERT INTO message_fts (message_fts, rowid, body)
    SELECT 'delete', old.rowid, pollis_search_text(old.content)
    WHERE old.rowid IN (SELECT rowid FROM message_fts_docsize);
END;

-- Edits, soft deletes (content set to NULL) and moderator deletes all arrive
-- here. Remove whatever the old row contributed, then re-add the new row if it
-- still has indexable text — the two halves are guarded independently so a
-- delete does not try to un-index a row that was never indexed (NULL/tombstoned
-- old content, or a pre-backfill row the index has not reached yet).
CREATE TRIGGER IF NOT EXISTS message_fts_au AFTER UPDATE OF content, deleted_at ON message
BEGIN
    INSERT INTO message_fts (message_fts, rowid, body)
    SELECT 'delete', old.rowid, pollis_search_text(old.content)
    WHERE old.content IS NOT NULL AND old.deleted_at IS NULL
      AND old.rowid IN (SELECT rowid FROM message_fts_docsize);

    INSERT INTO message_fts (rowid, body)
    SELECT new.rowid, pollis_search_text(new.content)
    WHERE new.content IS NOT NULL AND new.deleted_at IS NULL;
END;

-- Local mirror of what a conversation id MEANS (#850).
--
-- Channel and group names are remote-only: `list_group_channels` and the
-- bootstrap read both go to the Delivery Service, and there is no embedded
-- replica. A local `message` row cannot even say whether its `conversation_id`
-- is a channel or a DM. Without this table every search result page would need
-- an N+1 network round trip to render a name, and search would be broken
-- offline — so the two places that already list channels and DMs write what
-- they learned here, exactly as `hydrate_rows` writes
-- `user_cache`.
--
-- Best-effort and disposable: a miss renders the id, which is what search did
-- for every result before this table existed.
CREATE TABLE IF NOT EXISTS conversation_cache (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL CHECK (kind IN ('channel', 'dm')),
    name       TEXT,
    group_id   TEXT,
    group_name TEXT,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- `in:#channel` / `in:@person` resolve a typed name back to a conversation id.
CREATE INDEX IF NOT EXISTS idx_conversation_cache_name ON conversation_cache(name);

-- This device's unwrapped copy of each conversation's pin master key (#99).
--
-- Kpin is the AES-256-GCM key every pin snapshot in a conversation is sealed
-- under. It is held HERE unwrapped because this database is the same trust
-- domain that holds the MLS group state itself (SQLCipher at rest, key behind
-- the PIN) — wrapping it again locally would protect it from nobody the MLS
-- state is not already exposed to. The SERVER-side copy is always wrapped
-- under the current epoch's exporter KEK.
--
-- (wrapped_generation, wrapped_epoch) records the newest (generation, epoch)
-- pair THIS DEVICE has published a wrap at — the local-first staleness check:
-- after an epoch advance, `maybe_rewrap_pin_key` compares these two columns
-- against the local group with no network round trip, and only a device that
-- is actually behind re-wraps and posts. `max_past_epochs = 0` makes this
-- cache load-bearing, not a convenience: the previous epoch's exporter is
-- destroyed at merge, so a device that lost Kpin cannot recover it from a
-- stale server wrap — only from this row or from a peer's fresh re-wrap.
CREATE TABLE IF NOT EXISTS pin_key_cache (
    conversation_id    TEXT PRIMARY KEY,
    kpin               BLOB NOT NULL,
    wrapped_generation INTEGER NOT NULL DEFAULT 0,
    wrapped_epoch      INTEGER NOT NULL DEFAULT 0,
    updated_at         TEXT NOT NULL DEFAULT (datetime('now'))
);

-- The attachment key ring (#1382) for each MLS conversation this device has
-- held it for: `keyring` is the unwrapped ring (48-byte entries: a 32-byte
-- key and the big-endian (generation, epoch) it was added at). Load-bearing
-- for the same reason as `pin_key_cache` — the previous epoch's exporter is
-- gone after a merge, so re-wrapping needs the plaintext ring. The wrapped_*
-- columns say which epoch this device last wrapped it at.
-- `rotation_owed_*` is set by the device that committed a removal and cleared
-- once the ring holds a key added at or after that point; it survives a crash
-- between the commit and the rotation.
CREATE TABLE IF NOT EXISTS file_key_cache (
    conversation_id          TEXT PRIMARY KEY,
    keyring                  BLOB NOT NULL,
    wrapped_generation       INTEGER NOT NULL DEFAULT 0,
    wrapped_epoch            INTEGER NOT NULL DEFAULT 0,
    rotation_owed_generation INTEGER,
    rotation_owed_epoch      INTEGER,
    updated_at               TEXT NOT NULL DEFAULT (datetime('now'))
);

-- The attachment ring's KEK (`export_secret("pollis-file-kek")`) of each epoch
-- this device has LEFT, kept per MLS lineage (`mls_group_id` is the openmls
-- group id: the conversation id, plus `#g<n>` on a migrated generation). The
-- ring is wrapped under one epoch's KEK and openmls keeps no exporter for a
-- past epoch, so without this a device that was not holding the ring could
-- open the stored wrap only while sitting at exactly that epoch — one commit
-- of its own before a key holder re-wrapped and it was locked out until that
-- holder came back online. Written right before every merge
-- (`file_keys::keep_epoch_kek`), bounded per lineage. A KEK opens only a wrap
-- of keys this device was entitled to as a member at that epoch.
CREATE TABLE IF NOT EXISTS file_kek_history (
    mls_group_id TEXT NOT NULL,
    epoch        INTEGER NOT NULL,
    kek          BLOB NOT NULL CHECK (length(kek) = 32),
    PRIMARY KEY (mls_group_id, epoch)
);

-- Decrypted vault entries (#107) — the local cache of the remote
-- `vault_message` rows, which are ciphertext under a key derived from the
-- account identity key. Unwrapped here for the same reason `message.content`
-- is decrypted: this database is the trusted store (SQLCipher at rest). Replaced wholesale by each sync
-- (the remote is the source of truth — the vault must behave like cloud
-- storage, surviving any single device), which is also what lets the vault
-- render offline from the last synced state.
--
-- Named `vault_entry_cache`, NOT `vault_message`: the local and remote
-- schemas keep DISJOINT table names by design, and the
-- `no_client_side_remote_writes` guard depends on that disjointness to tell
-- a local write from a banned remote one by table name alone.
CREATE TABLE IF NOT EXISTS vault_entry_cache (
    id         TEXT PRIMARY KEY,
    -- The entry's content string — the same `{"_att":[...],"_txt":"..."}`
    -- envelope shape chat messages use, so the renderer and the media grid
    -- parse it with the exact same code.
    content    TEXT NOT NULL,
    pinned     INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_vault_entry_cache_created ON vault_entry_cache(created_at DESC);

-- The Vault's durable queue (#2100), its twin of the message outbox (#1335): a save is written
-- here, files included (as `outbox_attachment` rows keyed by this id), before any network work,
-- and leaves only once the DS holds the entry and `vault_entry_cache` has it. The id is the
-- entry's id from the first attempt, so a repeat or a retry saves the same entry, once. `content`
-- is the caption-only envelope until the files are uploaded, then the final one.
CREATE TABLE IF NOT EXISTS vault_outbox (
    id         TEXT PRIMARY KEY,
    content    TEXT NOT NULL,
    created_at TEXT NOT NULL,
    send_state TEXT NOT NULL DEFAULT 'pending' CHECK (send_state IN ('pending', 'failed', 'rejected'))
);

-- Which process is working on an outbox key (#2100): a message or Vault save id, a
-- conversation's send line, an edit. The app and the iOS share extension share this database,
-- and an in-process lock cannot keep them off the same row. A claim is a lease: its holder
-- renews it while it works and deletes it when done; one a stopped or suspended process left
-- runs out at `until_ms` (wall-clock milliseconds) and is taken over. A row being stored holds
-- its claim too, so the orphan sweep leaves its bytes alone.
CREATE TABLE IF NOT EXISTS outbox_claim (
    key      TEXT PRIMARY KEY,
    holder   TEXT NOT NULL,
    until_ms INTEGER NOT NULL
);

-- An edit, self-redaction or admin tombstone that reached this device before
-- the message it targets (#1735) — the target is absent (sent before this
-- device joined, so only a history transfer can bring it) or a loss
-- placeholder (#1312, whose author is unknown, so the author check cannot run
-- yet). Applied by `messages::pending_change::apply` the moment a real row for
-- the target is created or healed — by a transfer import or by ingest — and
-- deleted then. Without it, a deleted or edited message copied in later from
-- a sibling device would come back in its old state.
--   * `actor_id` is the MLS-authenticated author of the change (NULL only for
--     a tombstone, which the DS authorised);
--   * an edit carries its new text, nothing else does;
--   * `seq` is the change's DS position, so the latest edit wins.
-- Bounded: at most 5000 per conversation (oldest dropped), pruned at 400
-- days and by the retention window.
CREATE TABLE IF NOT EXISTS pending_message_change (
    envelope_id     TEXT PRIMARY KEY,
    target_id       TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    kind            TEXT NOT NULL CHECK (kind IN ('edit', 'redact', 'tombstone')),
    actor_id        TEXT,
    content         TEXT,
    seq             INTEGER NOT NULL DEFAULT 0,
    recorded_at     TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK ((kind = 'edit') = (content IS NOT NULL)),
    CHECK ((kind = 'tombstone') = (actor_id IS NULL))
);
CREATE INDEX IF NOT EXISTS idx_pending_message_change_target
    ON pending_message_change(target_id);
CREATE INDEX IF NOT EXISTS idx_pending_message_change_conversation
    ON pending_message_change(conversation_id, recorded_at);

-- A history transfer this device takes part in (#1735), as the source ('src')
-- or the receiver ('dst'). Its key material lives only here, inside the
-- encrypted local DB, and is gone once the transfer ends:
--   * `kem_sk` (receiver only) — the key-agreement secret, until the source's
--     acceptance is verified and the transfer key derived;
--   * `transfer_key` — the 32-byte chunk key, while transferring.
-- `next_index` only moves forward (trigger), and an ended transfer never
-- reopens (trigger). One open transfer as receiver at a time (index). Ended
-- rows double as the record of handled requests, so a replayed request is
-- refused.
CREATE TABLE IF NOT EXISTS history_transfer_local (
    transfer_id      TEXT PRIMARY KEY,
    role             TEXT NOT NULL CHECK (role IN ('src', 'dst')),
    peer_device_id   TEXT NOT NULL,
    peer_device_name TEXT,
    via              TEXT NOT NULL CHECK (via IN ('link', 'sibling')),
    state            TEXT NOT NULL CHECK (state IN (
                         'awaiting_approval', 'transferring', 'paused',
                         'completed', 'declined', 'cancelled', 'expired', 'failed')),
    kem_sk           BLOB,
    transfer_key     BLOB CHECK (transfer_key IS NULL OR length(transfer_key) = 32),
    req              BLOB NOT NULL,
    acc              BLOB,
    -- Source: the plan fixed at the start (eligible + deferred conversations), JSON.
    plan             TEXT,
    -- Source: the last (conversation_id, sent_at, id) sent, JSON.
    cursor           TEXT,
    next_index       INTEGER NOT NULL DEFAULT 0 CHECK (next_index >= 0),
    prev_hash        BLOB NOT NULL DEFAULT (zeroblob(32)) CHECK (length(prev_hash) = 32),
    -- Source: the index of the final chunk once it is sealed.
    final_index      INTEGER,
    chunks_done      INTEGER NOT NULL DEFAULT 0 CHECK (chunks_done >= 0),
    rows_done        INTEGER NOT NULL DEFAULT 0 CHECK (rows_done >= 0),
    rows_skipped     INTEGER NOT NULL DEFAULT 0 CHECK (rows_skipped >= 0),
    deferred_count   INTEGER NOT NULL DEFAULT 0 CHECK (deferred_count >= 0),
    -- Receiver: conversations it belongs to but held no MLS group for when it
    -- asked (a Welcome not processed yet) — not requested, so not copied.
    local_deferred   INTEGER NOT NULL DEFAULT 0 CHECK (local_deferred >= 0),
    -- Rows the source expects to send (counted when it plans; the receiver
    -- learns it from chunk 0). A progress hint, never checked against.
    estimated_total  INTEGER CHECK (estimated_total IS NULL OR estimated_total >= 0),
    error            TEXT,
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    CHECK (role = 'dst' OR kem_sk IS NULL),
    CHECK (state IN ('awaiting_approval', 'transferring', 'paused')
           OR (kem_sk IS NULL AND transfer_key IS NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_history_transfer_local_one_receiving
    ON history_transfer_local(role)
    WHERE role = 'dst' AND state IN ('awaiting_approval', 'transferring', 'paused');

CREATE TRIGGER IF NOT EXISTS history_transfer_local_index_forward
BEFORE UPDATE OF next_index ON history_transfer_local
WHEN NEW.next_index < OLD.next_index
BEGIN
    SELECT RAISE(ABORT, 'history_transfer_local: next_index only moves forward');
END;

CREATE TRIGGER IF NOT EXISTS history_transfer_local_ended_stays_ended
BEFORE UPDATE OF state ON history_transfer_local
WHEN OLD.state IN ('completed', 'declined', 'cancelled', 'expired', 'failed')
 AND NEW.state != OLD.state
BEGIN
    SELECT RAISE(ABORT, 'history_transfer_local: an ended transfer never reopens');
END;

-- The source's sealed chunks between sealing and the receiver's ack (#1735).
-- Written in the same transaction that advances `next_index`, BEFORE the
-- upload, so a restart re-sends the very same bytes (the DS refuses
-- different bytes at an index) and never re-seals an index.
CREATE TABLE IF NOT EXISTS history_transfer_outgoing (
    transfer_id TEXT NOT NULL,
    idx         INTEGER NOT NULL CHECK (idx >= 0),
    sealed      BLOB NOT NULL,
    PRIMARY KEY (transfer_id, idx)
);

-- A poster this device decoded itself for a video whose sender had none (#1894):
-- a build older than #1837 put no `pv` in the `_att` envelope, so the receiver
-- decodes a frame locally. Saved here, keyed by the attachment's content hash,
-- so that happens once instead of on every render. Device-local, never sent
-- anywhere; dropped with the database on a wipe, a logout that deletes data,
-- an account deletion or an identity reset (a fresh DB key). A video that
-- carries `pv` never gets a row: the clients look here only when it is absent.
-- `jpeg` is `poster::PosterJpeg` (12 KiB decoded at most, so 16384 base64
-- characters); NULL when no JPEG that small could be made, as with `pv`.
CREATE TABLE IF NOT EXISTS video_poster_cache (
    content_hash TEXT PRIMARY KEY CHECK (length(content_hash) BETWEEN 1 AND 128),
    jpeg         TEXT CHECK (jpeg IS NULL OR length(jpeg) BETWEEN 1 AND 16384),
    blurhash     TEXT NOT NULL CHECK (length(blurhash) BETWEEN 6 AND 128),
    width        INTEGER NOT NULL CHECK (width > 0),
    height       INTEGER NOT NULL CHECK (height > 0),
    created_at   TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Add-host requests this bot host already acted on (#1182): wrapped, or found
-- wrapped by a sibling host. A host approval naming one is refused as a replay.
-- Only bot installations write it; it stays empty for a person's device.
CREATE TABLE IF NOT EXISTS bot_consumed_host_request (
    request_id  TEXT PRIMARY KEY CHECK (length(request_id) BETWEEN 1 AND 64),
    consumed_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- The bot runtime's read cursor per channel (#1182): the newest message its job
-- loop has finished with. Ids and times only, inside the encrypted store. Only
-- bot installations write it; it stays empty for a person's device.
CREATE TABLE IF NOT EXISTS bot_trigger_cursor (
    channel_id TEXT PRIMARY KEY CHECK (length(channel_id) BETWEEN 1 AND 64),
    sent_at    TEXT NOT NULL,
    message_id TEXT NOT NULL CHECK (length(message_id) <= 64)
);

-- App approvals this bot host accepted (#2005): the highest approval `seq` per
-- installation, so a server that withholds a newer approval cannot roll the
-- installation back to an older App, and the last report this host sent its
-- group's admins (so a steady state sends nothing). Only bot installations
-- write it; it stays empty for a person's device. `seq` never goes back.
CREATE TABLE IF NOT EXISTS bot_app_accepted (
    installation_id TEXT PRIMARY KEY CHECK (length(installation_id) BETWEEN 1 AND 128),
    seq             INTEGER NOT NULL CHECK (seq >= 0),
    last_report     TEXT
);

CREATE TRIGGER IF NOT EXISTS bot_app_accepted_seq_never_goes_back
BEFORE UPDATE OF seq ON bot_app_accepted
FOR EACH ROW
WHEN NEW.seq < OLD.seq
BEGIN
    SELECT RAISE(ABORT, 'an accepted App approval seq never goes back');
END;

-- The App hashes this bot host ran under each App approval (#2005), in order:
-- the approved hash, then any newer artifact from the approval's pinned
-- source it accepted under `auto_update`. Going back to a superseded hash
-- under the same approval is refused, so an automatic update cannot be undone
-- by serving the older file again. Append-only. Only bot installations write
-- it; it stays empty for a person's device.
CREATE TABLE IF NOT EXISTS bot_app_accepted_hash (
    installation_id TEXT NOT NULL CHECK (length(installation_id) BETWEEN 1 AND 128),
    seq             INTEGER NOT NULL CHECK (seq >= 1),
    ordinal         INTEGER NOT NULL CHECK (ordinal >= 0),
    app_hash        TEXT NOT NULL CHECK (length(app_hash) = 64),
    PRIMARY KEY (installation_id, seq, ordinal),
    UNIQUE (installation_id, seq, app_hash)
);

CREATE TRIGGER IF NOT EXISTS bot_app_accepted_hash_append_only
BEFORE UPDATE ON bot_app_accepted_hash
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'accepted App hashes are append-only');
END;

-- Discord claim records (#2465): a member's claim of the Discord messages forwarded
-- for them, an unclaim, or an admin's revocation, from `0xFB` claim frames. A claim
-- row is written only once its attestation verified against a built-in claim key and
-- its nonce recomputed from the group, the poster and `r`
-- (`discord_claim::record_received`). Which claim wins is decided on read.
CREATE TABLE IF NOT EXISTS discord_claim_record (
    id              TEXT PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 64),
    group_id        TEXT NOT NULL CHECK (length(group_id) BETWEEN 1 AND 128),
    poster_id       TEXT NOT NULL CHECK (length(poster_id) BETWEEN 1 AND 128),
    op              TEXT NOT NULL CHECK (op IN ('claim', 'unclaim', 'revoke')),
    discord_user_id TEXT CHECK (discord_user_id IS NULL OR length(discord_user_id) BETWEEN 1 AND 20),
    kid             TEXT,
    iat             INTEGER,
    target_id       TEXT,
    CHECK (
        (op = 'claim' AND discord_user_id IS NOT NULL AND kid IS NOT NULL AND iat IS NOT NULL AND target_id IS NULL)
        OR (op <> 'claim' AND target_id IS NOT NULL AND discord_user_id IS NULL AND kid IS NULL AND iat IS NULL)
    )
);
CREATE INDEX IF NOT EXISTS idx_discord_claim_record_group ON discord_claim_record(group_id);

-- Moving a group from Discord (#1180, docs/discord-move.md).
--
-- The group's ingest key ring, as this device opened it from the DS (`discord_move::keys`):
-- hybrid key pairs, kept like `file_key_cache`, with the same owed-rotation mark.
CREATE TABLE IF NOT EXISTS ingest_key_cache (
    group_id                 TEXT PRIMARY KEY,
    keyring                  BLOB NOT NULL,
    wrapped_generation       INTEGER NOT NULL,
    wrapped_epoch            INTEGER NOT NULL,
    rotation_owed_generation INTEGER,
    rotation_owed_epoch      INTEGER,
    updated_at               TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK ((rotation_owed_generation IS NULL) = (rotation_owed_epoch IS NULL))
);

-- How far this device has read a group's imported records, and the DS's Undo counter it saw.
CREATE TABLE IF NOT EXISTS ingest_cursor (
    group_id TEXT PRIMARY KEY,
    seq      INTEGER NOT NULL DEFAULT 0 CHECK (seq >= 0),
    reset    INTEGER NOT NULL DEFAULT 0 CHECK (reset >= 0)
);

-- The channels a group's imported records went to, so Undo finds every imported row.
CREATE TABLE IF NOT EXISTS ingest_channel (
    group_id        TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    PRIMARY KEY (group_id, conversation_id)
);

-- Admins' assignments of an imported author to a member, from `0xFB` records like claims
-- (`discord_claim`). Which one stands is decided on read, against the group's current admins.
-- `user_id` NULL clears the author's assignment.
CREATE TABLE IF NOT EXISTS imported_author_assignment (
    id          TEXT PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 64),
    group_id    TEXT NOT NULL CHECK (length(group_id) BETWEEN 1 AND 128),
    poster_id   TEXT NOT NULL CHECK (length(poster_id) BETWEEN 1 AND 128),
    source      TEXT NOT NULL CHECK (source IN ('discord', 'slack', 'telegram', 'matrix')),
    external_id TEXT NOT NULL CHECK (length(external_id) BETWEEN 1 AND 255),
    user_id     TEXT CHECK (user_id IS NULL OR length(user_id) BETWEEN 1 AND 128)
);
CREATE INDEX IF NOT EXISTS idx_imported_author_assignment_group ON imported_author_assignment(group_id);

-- A rotation of a group's ingest ring this device owes (a removal it processed, or a repair),
-- recorded before the ring is even read, so a failed read is retried (`discord_move::keys`).
CREATE TABLE IF NOT EXISTS ingest_rotation_owed (
    group_id   TEXT PRIMARY KEY,
    generation INTEGER NOT NULL,
    epoch      INTEGER NOT NULL
);

-- A rotation the relay has not been told of yet: the newest key id to report.
CREATE TABLE IF NOT EXISTS ingest_relay_owed (
    group_id TEXT PRIMARY KEY,
    key_id   INTEGER NOT NULL CHECK (key_id >= 2)
);

-- Imported records this device could not open yet (a key its ring does not hold, or a ring
-- still being repaired), kept as fetched and opened again with a backoff (`next_try_ms`), or
-- at once when the ring grew past `tried_ring`. Bounded per group by count and age. A record
-- whose relay signature does not verify is never kept.
CREATE TABLE IF NOT EXISTS ingest_pending (
    record_id   TEXT PRIMARY KEY,
    group_id    TEXT NOT NULL,
    seq         INTEGER NOT NULL,
    record      TEXT NOT NULL,
    tries       INTEGER NOT NULL DEFAULT 0,
    added_at_ms INTEGER NOT NULL,
    next_try_ms INTEGER NOT NULL,
    tried_ring  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_ingest_pending_group ON ingest_pending(group_id, seq);

-- Imported messages deleted in Discord: a delete that arrives before its message still wins.
CREATE TABLE IF NOT EXISTS ingest_tombstone (
    target_id TEXT PRIMARY KEY,
    group_id  TEXT NOT NULL
);

-- The newest edit time shown for an imported message: an older edit changes nothing.
CREATE TABLE IF NOT EXISTS ingest_edit_seen (
    target_id TEXT PRIMARY KEY,
    group_id  TEXT NOT NULL,
    at_ms     INTEGER NOT NULL
);

-- The Discord reactions of an imported message (#1180), as the relay's newest snapshot said:
-- one row per emoji, in Discord's order (`position`), counts only, never who reacted. Merged
-- with the message's Pollis reactions when they are read (one pill per emoji).
CREATE TABLE IF NOT EXISTS imported_reaction (
    message_id TEXT NOT NULL,
    group_id   TEXT NOT NULL,
    emoji      TEXT NOT NULL,
    count      INTEGER NOT NULL CHECK (count >= 1),
    position   INTEGER NOT NULL,
    PRIMARY KEY (message_id, emoji)
);
CREATE INDEX IF NOT EXISTS idx_imported_reaction_group ON imported_reaction(group_id);

-- The time of the newest reaction snapshot shown for an imported message: an older one
-- changes nothing.
CREATE TABLE IF NOT EXISTS imported_reaction_seen (
    message_id TEXT PRIMARY KEY,
    group_id   TEXT NOT NULL,
    at_ms      INTEGER NOT NULL
);

-- How far this device has read a group's Discord reaction stream (`/v1/read/ingest-reactions`).
CREATE TABLE IF NOT EXISTS ingest_reaction_cursor (
    group_id TEXT PRIMARY KEY,
    seq      INTEGER NOT NULL
);

-- When this device last rotated a group's ingest ring to repair it (at most hourly).
CREATE TABLE IF NOT EXISTS ingest_repair (
    group_id TEXT PRIMARY KEY,
    at_ms    INTEGER NOT NULL
);

-- The DS's head (generation, epoch) when the newest entry of a group's ingest ring was
-- registered: a ring entry claiming a later one is not trusted past it.
CREATE TABLE IF NOT EXISTS ingest_registered (
    group_id   TEXT PRIMARY KEY,
    key_id     INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    epoch      INTEGER NOT NULL
);

-- A repair of a group's ingest ring this device owes: an entry that is not what was registered
-- for it. Any entry registered after `after_key` satisfies it, whoever writes it.
CREATE TABLE IF NOT EXISTS ingest_repair_owed (
    group_id  TEXT PRIMARY KEY,
    after_key INTEGER NOT NULL
);

-- The newest wrap of each ingest entry this device knows opens (#1180): a re-wrap adds only the
-- entries with none at the device's epoch.
CREATE TABLE IF NOT EXISTS ingest_entry_wrapped (
    group_id   TEXT NOT NULL,
    key_id     INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    epoch      INTEGER NOT NULL,
    PRIMARY KEY (group_id, key_id)
);

-- Ingest entries this device found to be not what was registered for them: never read again.
CREATE TABLE IF NOT EXISTS ingest_entry_bad (
    group_id TEXT NOT NULL,
    key_id   INTEGER NOT NULL,
    PRIMARY KEY (group_id, key_id)
);

-- The newest server profile of each author of a moved group's imported messages (#1180): the
-- name and picture Discord shows for them in that server, from the record that read it last
-- (`profile_at`, the relay's time). Every message of theirs is drawn with it
-- (`discord_move::profiles`). The picture is a shared object the relay stored (#2109).
CREATE TABLE IF NOT EXISTS ingest_author (
    group_id      TEXT NOT NULL,
    author_id     TEXT NOT NULL CHECK (length(author_id) BETWEEN 1 AND 64),
    name          TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 512),
    avatar_id     TEXT,
    avatar_sha256 TEXT,
    avatar_type   TEXT,
    profile_at    INTEGER NOT NULL,
    PRIMARY KEY (group_id, author_id),
    CHECK ((avatar_id IS NULL) = (avatar_sha256 IS NULL) AND (avatar_id IS NULL) = (avatar_type IS NULL))
);

-- A claim or an admin's assignment that attributes an imported author to `user_id`, made or
-- received on this device, whose Discord name and picture that member's own device still has
-- to set as their group alias (`discord_move::alias`). Applied once, then deleted.
CREATE TABLE IF NOT EXISTS discord_alias_owed (
    event_id    TEXT PRIMARY KEY CHECK (length(event_id) BETWEEN 1 AND 64),
    group_id    TEXT NOT NULL,
    user_id     TEXT NOT NULL,
    external_id TEXT NOT NULL,
    owed_at_ms  INTEGER NOT NULL
);
