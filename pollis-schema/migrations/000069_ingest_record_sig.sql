-- Moving a group from Discord (#1180): the relay's signature on each imported record, so a
-- member's device can tell the relay's records from anything else (the DS cannot sign).
-- Additive: two nullable columns (a row without them is dropped by the apps) and one table.
ALTER TABLE ingest_record ADD COLUMN sig TEXT CHECK (sig IS NULL OR length(sig) BETWEEN 1 AND 128);
ALTER TABLE ingest_record ADD COLUMN sig_kid TEXT CHECK (sig_kid IS NULL OR length(sig_kid) BETWEEN 1 AND 32);

-- The public halves registered for each entry of a group's ingest ring (#1180), by the member
-- device that minted or rotated it: X25519 || ML-KEM-768 (1216 bytes) and the Ed25519 key that
-- signs the next entry (32 bytes). The relay takes a reported rotation only when it matches
-- the row here. Goes with the group.
CREATE TABLE IF NOT EXISTS ingest_public_key (
    group_id       TEXT NOT NULL,
    key_id         INTEGER NOT NULL CHECK (key_id >= 1),
    public_key     BLOB NOT NULL CHECK (length(public_key) = 1216),
    signing_public BLOB NOT NULL CHECK (length(signing_public) = 32),
    -- The group's head (generation, epoch) when the entry was written, from the DS's own log
    -- (never the writer's word): members rotate after a removal past it.
    head_generation INTEGER NOT NULL CHECK (head_generation >= 0),
    head_epoch      INTEGER NOT NULL CHECK (head_epoch >= 0),
    created_at     TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (group_id, key_id)
);
