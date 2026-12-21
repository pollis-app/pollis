-- Moving a group from Discord (#1180): the reaction counts of its imported messages. The relay
-- writes a snapshot of a message's Discord reactions (every emoji and its count, sealed and
-- signed like any imported record) when it copies the message and whenever they change while
-- the move is live. One row per message: the newest snapshot by its signed time. `seq` is the
-- group's own reaction stream, which every member's device reads past its cursor
-- (`/v1/read/ingest-reactions`); a newer snapshot takes the next seq. Kept apart from
-- `ingest_record`, whose stream an older app reads and whose `kind` CHECK knows no reactions.
-- Additive: a new table. Goes with its message, its group or with Undo.
CREATE TABLE IF NOT EXISTS ingest_reaction (
    id              TEXT PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 64),
    group_id        TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    seq             INTEGER NOT NULL CHECK (seq >= 1),
    key_id          INTEGER NOT NULL CHECK (key_id >= 1),
    ciphertext      BLOB NOT NULL,
    quiet           INTEGER NOT NULL CHECK (quiet IN (0, 1)),
    sent_at_ms      INTEGER NOT NULL,
    sig             TEXT NOT NULL CHECK (length(sig) BETWEEN 1 AND 128),
    sig_kid         TEXT NOT NULL CHECK (length(sig_kid) BETWEEN 1 AND 32),
    channel_key     INTEGER NOT NULL DEFAULT 0 CHECK (channel_key IN (0, 1)),
    created_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ingest_reaction_target ON ingest_reaction(group_id, target_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ingest_reaction_seq ON ingest_reaction(group_id, seq);
