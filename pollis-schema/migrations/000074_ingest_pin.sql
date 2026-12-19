-- Moving a group from Discord (#1180): the Discord pins of its imported messages. The relay
-- cannot pin in Pollis (a pin is sealed under the conversation's pin key, which only members
-- hold), so it writes each pin or unpin here, sealed and signed like any imported record, and a
-- member's device applies it through `/v1/pins/pin` or `/v1/pins/unpin`. One row per message:
-- the newest pin or unpin of it. `applied_at_ms` is set by the first device to apply it, in the
-- same transaction as the pin, so no later device pins again what a member has unpinned since.
-- Kept apart from `ingest_record`, whose stream an older app reads and whose `kind` CHECK knows
-- no pins. Additive: a new table. Goes with its group or with Undo.
CREATE TABLE IF NOT EXISTS ingest_pin (
    id              TEXT PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 64),
    group_id        TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    key_id          INTEGER NOT NULL CHECK (key_id >= 1),
    ciphertext      BLOB NOT NULL,
    quiet           INTEGER NOT NULL CHECK (quiet IN (0, 1)),
    sent_at_ms      INTEGER NOT NULL,
    sig             TEXT NOT NULL CHECK (length(sig) BETWEEN 1 AND 128),
    sig_kid         TEXT NOT NULL CHECK (length(sig_kid) BETWEEN 1 AND 32),
    channel_key     INTEGER NOT NULL DEFAULT 0 CHECK (channel_key IN (0, 1)),
    applied_at_ms   INTEGER,
    created_at      TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ingest_pin_target ON ingest_pin(group_id, target_id);
CREATE INDEX IF NOT EXISTS idx_ingest_pin_owed ON ingest_pin(group_id) WHERE applied_at_ms IS NULL;
