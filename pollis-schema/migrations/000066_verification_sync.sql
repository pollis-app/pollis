-- #2482 — safety-number verification decisions, synced across a user's own
-- devices as a blob the server cannot read.
--
-- Same construction as `read_cursor_sync` (000018): AES-256-GCM over a padded
-- JSON list, under a key the client derives with HKDF-SHA256 from the ACCOUNT
-- IDENTITY KEY (every device of the account holds it, the DS never has), with
-- its own `info` string (`pollis-verification-sync-v1`). Each entry is one
-- contact: who, a SHA-256 fingerprint of the key the user compared, verified or
-- not, and when the decision was made. Which contacts a user verified is not
-- recoverable from the row.
--
-- WHY NOT THE READ-CURSOR ROW. A client that shipped before this would open a
-- read-cursor blob carrying a different payload, fail to parse it, treat it as
-- empty and overwrite it, so one account's devices would keep wiping each
-- other's state. A row of its own keeps the two independent.
--
-- WHAT THE SERVER STILL LEARNS: that the blob changed, when, and roughly how
-- big it is (padded to the size buckets in `commands::messages::framing`).
--
-- ONE ROW PER USER, last-writer-wins. The merge is per contact on the CLIENT
-- after decrypting (later decision wins, "not verified" wins a tie), and a
-- device always pulls and merges before it pushes, so a racing overwrite loses
-- at most one push and the next converge restores it.
--
-- Additive + backward-compatible: one brand-new table. A previously shipped
-- client neither reads nor writes it.
CREATE TABLE IF NOT EXISTS verification_sync (
    -- The owning account; the DS binds it to the authenticated user.
    user_id    TEXT PRIMARY KEY,
    -- AES-256-GCM nonce, 12 bytes, fresh per push.
    nonce      BLOB NOT NULL,
    -- AES-256-GCM ciphertext + tag over the PADDED record JSON. Opaque here.
    blob       BLOB NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
