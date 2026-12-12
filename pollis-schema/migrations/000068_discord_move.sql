-- Moving a group from Discord (#1180, docs/discord-move.md). Additive: four new tables, one
-- new nullable column. No shipped client reads any of them.
--
-- The group's ingest key ring, wrapped as `file_keystate` wraps the attachment ring, plus the
-- public half of its newest entry: the key the Discord relay seals every record to. The DS
-- opens neither. The newest key's id is `key_version`.
CREATE TABLE IF NOT EXISTS ingest_keystate (
    group_id             TEXT PRIMARY KEY,
    wrapped_keyring      BLOB NOT NULL,
    nonce                BLOB NOT NULL CHECK (length(nonce) = 12),
    key_version          INTEGER NOT NULL CHECK (key_version >= 1),
    generation           INTEGER NOT NULL DEFAULT 0,
    epoch                INTEGER NOT NULL,
    -- X25519 (32) || ML-KEM-768 encapsulation key (1184).
    public_key           BLOB NOT NULL CHECK (length(public_key) = 1216),
    updated_at           TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by_device_id TEXT NOT NULL
);

-- One move per group, and one group per Discord server: `guild_id` is UNIQUE, so a server
-- that is moving or has moved cannot be bound to a second group, by construction. The row is
-- deleted by Undo (which frees the server) and kept after Finish.
--
-- `writer_hash` is the SHA-256 (hex) of the relay's writer secret for this move. It exists
-- exactly while the move can still write: a finished move has none.
CREATE TABLE IF NOT EXISTS discord_move (
    group_id        TEXT PRIMARY KEY,
    state           TEXT NOT NULL
        CHECK (state IN ('linking', 'review', 'copying', 'live', 'finished')),
    guild_id        TEXT UNIQUE
        CHECK (guild_id IS NULL OR (length(guild_id) BETWEEN 1 AND 20 AND guild_id NOT GLOB '*[^0-9]*')),
    server_name     TEXT CHECK (server_name IS NULL OR length(server_name) <= 100),
    writer_hash     TEXT CHECK (writer_hash IS NULL OR length(writer_hash) = 64),
    channels_done   INTEGER NOT NULL DEFAULT 0 CHECK (channels_done >= 0),
    channels_total  INTEGER NOT NULL DEFAULT 0 CHECK (channels_total >= 0),
    messages_done   INTEGER NOT NULL DEFAULT 0 CHECK (messages_done >= 0),
    messages_total  INTEGER CHECK (messages_total IS NULL OR messages_total >= 0),
    files_done      INTEGER NOT NULL DEFAULT 0 CHECK (files_done >= 0),
    files_total     INTEGER CHECK (files_total IS NULL OR files_total >= 0),
    eta_seconds     INTEGER CHECK (eta_seconds IS NULL OR eta_seconds >= 0),
    invite_pinned   INTEGER NOT NULL DEFAULT 0 CHECK (invite_pinned IN (0, 1)),
    lock_channels   INTEGER CHECK (lock_channels IS NULL OR lock_channels IN (0, 1)),
    invite_link_id  TEXT,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK ((state = 'finished') = (writer_hash IS NULL)),
    CHECK (state = 'linking' OR guild_id IS NOT NULL)
);

-- The records the relay wrote: each sealed to the group's ingest key (the DS cannot open
-- it). `id` is the Pollis message id (`message`) or the record's own id (`edit`, `delete`,
-- which name their `target_id`). `seq` is the group's delivery order and the clients' cursor.
-- `sent_at_ms` is the original Discord time, which the id's ULID time also carries.
CREATE TABLE IF NOT EXISTS ingest_record (
    id              TEXT PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 64),
    group_id        TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    seq             INTEGER NOT NULL CHECK (seq >= 1),
    kind            TEXT NOT NULL CHECK (kind IN ('message', 'edit', 'delete')),
    target_id       TEXT,
    key_id          INTEGER NOT NULL CHECK (key_id >= 1),
    ciphertext      BLOB NOT NULL,
    quiet           INTEGER NOT NULL CHECK (quiet IN (0, 1)),
    sent_at_ms      INTEGER NOT NULL,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK ((kind = 'message') = (target_id IS NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ingest_record_seq ON ingest_record(group_id, seq);
CREATE INDEX IF NOT EXISTS idx_ingest_record_target ON ingest_record(target_id) WHERE target_id IS NOT NULL;

-- How many times a group's imported history was removed (Undo). A member's device that saw a
-- smaller count deletes what it imported and reads again from the start. Kept after Undo,
-- which is the point; goes with the group.
CREATE TABLE IF NOT EXISTS ingest_reset (
    group_id TEXT PRIMARY KEY,
    reset    INTEGER NOT NULL CHECK (reset >= 1)
);

-- A Discord-gated invite link (#1180): it admits only someone whose Discord claim proves they
-- are in the group's moving server. Existing links are not gated.
ALTER TABLE group_invite_link ADD COLUMN discord_gated INTEGER NOT NULL DEFAULT 0
    CHECK (discord_gated IN (0, 1));
