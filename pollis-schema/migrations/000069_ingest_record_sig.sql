-- Moving a group from Discord (#1180): the relay's signature on each imported record, so a
-- member's device can tell the relay's records from anything else (the DS cannot sign).
-- Additive: two nullable columns; a row without them is dropped by the apps.
ALTER TABLE ingest_record ADD COLUMN sig TEXT CHECK (sig IS NULL OR length(sig) BETWEEN 1 AND 128);
ALTER TABLE ingest_record ADD COLUMN sig_kid TEXT CHECK (sig_kid IS NULL OR length(sig_kid) BETWEEN 1 AND 32);
