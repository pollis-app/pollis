-- Moving a group from Discord (#1180): the relay's signature on each imported record, so a
-- member's device can tell the relay's records from anything else (the DS cannot sign).
-- Additive: two nullable columns (a row without them is dropped by the apps) and one table.
ALTER TABLE ingest_record ADD COLUMN sig TEXT CHECK (sig IS NULL OR length(sig) BETWEEN 1 AND 128);
ALTER TABLE ingest_record ADD COLUMN sig_kid TEXT CHECK (sig_kid IS NULL OR length(sig_kid) BETWEEN 1 AND 32);

-- The entries of a group's ingest ring (#1180), one row each, append-only: each entry wrapped
-- on its own under the ingest KEK of (wrap_generation, wrap_epoch), so an entry nobody can
-- open spoils only itself; its public halves, X25519 || ML-KEM-768 (1216 bytes) and the
-- Ed25519 key that signs later entries (32 bytes), as the admin device that wrote it
-- registered them; and the group's head (generation, epoch) then, from the DS's own log
-- (never the writer's word). The relay takes a reported key only when it matches a row here.
-- `ingest_keystate` keeps the newest entry's id and public key. Goes with the group.
CREATE TABLE IF NOT EXISTS ingest_entry (
    group_id        TEXT NOT NULL,
    key_id          INTEGER NOT NULL CHECK (key_id >= 1),
    wrapped         BLOB NOT NULL CHECK (length(wrapped) = 160),
    nonce           BLOB NOT NULL CHECK (length(nonce) = 12),
    wrap_generation INTEGER NOT NULL CHECK (wrap_generation >= 0),
    wrap_epoch      INTEGER NOT NULL CHECK (wrap_epoch >= 0),
    public_key      BLOB NOT NULL CHECK (length(public_key) = 1216),
    signing_public  BLOB NOT NULL CHECK (length(signing_public) = 32),
    head_generation INTEGER NOT NULL CHECK (head_generation >= 0),
    head_epoch      INTEGER NOT NULL CHECK (head_epoch >= 0),
    created_at_ms   INTEGER NOT NULL,
    PRIMARY KEY (group_id, key_id)
);
