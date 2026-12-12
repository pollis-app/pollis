-- Moving a group from Discord (#1180): the relay's signature on each imported record, so a
-- member's device can tell the relay's records from anything else (the DS cannot sign).
-- Additive: two nullable columns (a row without them is dropped by the apps) and one table.
ALTER TABLE ingest_record ADD COLUMN sig TEXT CHECK (sig IS NULL OR length(sig) BETWEEN 1 AND 128);
ALTER TABLE ingest_record ADD COLUMN sig_kid TEXT CHECK (sig_kid IS NULL OR length(sig_kid) BETWEEN 1 AND 32);

-- The entries of a group's ingest ring (#1180), one row each, append-only: the public halves,
-- X25519 || ML-KEM-768 (1216 bytes) and the Ed25519 key that signs later entries (32 bytes), as
-- the admin device that wrote the entry registered them, and the group's head (generation,
-- epoch) then, from the DS's own log (never the writer's word). The relay takes a reported key
-- only when it matches a row here. `ingest_keystate` keeps the newest entry's id and public
-- key. Goes with the group.
CREATE TABLE IF NOT EXISTS ingest_entry (
    group_id        TEXT NOT NULL,
    key_id          INTEGER NOT NULL CHECK (key_id >= 1),
    public_key      BLOB NOT NULL CHECK (length(public_key) = 1216),
    signing_public  BLOB NOT NULL CHECK (length(signing_public) = 32),
    head_generation INTEGER NOT NULL CHECK (head_generation >= 0),
    head_epoch      INTEGER NOT NULL CHECK (head_epoch >= 0),
    created_at_ms   INTEGER NOT NULL,
    PRIMARY KEY (group_id, key_id)
);

-- The wraps of each entry: AES-256-GCM of the entry under the ingest KEK of (generation, epoch),
-- added by any member and never replaced, so a wrap nobody can open spoils nothing (members try
-- every wrap they hold an epoch for). The newest 64 epochs per entry are kept. `posted_by` is
-- blanked when the account goes. Goes with the group.
CREATE TABLE IF NOT EXISTS ingest_wrap (
    group_id      TEXT NOT NULL,
    key_id        INTEGER NOT NULL CHECK (key_id >= 1),
    generation    INTEGER NOT NULL CHECK (generation >= 0),
    epoch         INTEGER NOT NULL CHECK (epoch >= 0),
    wrap_sha256   TEXT NOT NULL CHECK (length(wrap_sha256) = 64),
    wrapped       BLOB NOT NULL CHECK (length(wrapped) = 160),
    nonce         BLOB NOT NULL CHECK (length(nonce) = 12),
    posted_by     TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (group_id, key_id, generation, epoch, wrap_sha256)
);
CREATE INDEX IF NOT EXISTS idx_ingest_wrap_poster ON ingest_wrap(group_id, posted_by, created_at_ms);

-- Each member's re-wrap requests in the last hour (#1180): the budget counts requests, not
-- entries. Rows older than an hour are dropped by the next request. `posted_by` is blanked
-- when the account goes.
CREATE TABLE IF NOT EXISTS ingest_wrap_post (
    group_id  TEXT NOT NULL,
    posted_by TEXT NOT NULL,
    at_ms     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ingest_wrap_post ON ingest_wrap_post(group_id, posted_by, at_ms);
