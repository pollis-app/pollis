-- #2478: no stored envelope names its author, whatever its kind.
--
-- Sealed sender (#331, #607) put a non-identifying sentinel, `'sealed'`, in
-- `message_envelope.sender_id` for ordinary sends, redactions and receipts.
-- Edits and admin-delete tombstones still stored the acting account's id. The
-- true author of every envelope a client writes is the MLS credential inside
-- its ciphertext, and every client since #607 authorizes edits and redactions
-- by that credential alone, so the column carries nothing a reader needs.
--
-- The rule moves down to the schema:
--
--   * Existing rows are scrubbed to the sentinel (as 000032 scrubbed the
--     attachment owner columns).
--   * `message_envelope_sender_sealed` (AFTER INSERT, only when the row came
--     with anything but the sentinel) rewrites it to the sentinel inside the
--     same statement, so the real id is never committed. It rewrites rather
--     than refuses so a DS deployed before #2478 keeps working against this
--     database during a rolling deploy or a rollback: its edits and tombstones
--     land, sealed.
--   * `message_envelope_sender_stays_sealed` (BEFORE UPDATE OF sender_id)
--     refuses any later write of an author into the column.
--
-- Additive (CLAUDE.md migration rule): `NOT NULL` and the column stay, so SQL
-- that reads `sender_id` keeps working; `IF NOT EXISTS` makes a re-apply a
-- no-op.

UPDATE message_envelope SET sender_id = 'sealed', sealed = 1
 WHERE sender_id IS NOT 'sealed' OR sealed IS NOT 1;

CREATE TRIGGER IF NOT EXISTS message_envelope_sender_sealed
AFTER INSERT ON message_envelope
FOR EACH ROW
WHEN NEW.sender_id IS NOT 'sealed' OR NEW.sealed IS NOT 1
BEGIN
    UPDATE message_envelope SET sender_id = 'sealed', sealed = 1 WHERE id = NEW.id;
END;

CREATE TRIGGER IF NOT EXISTS message_envelope_sender_stays_sealed
BEFORE UPDATE OF sender_id, sealed ON message_envelope
FOR EACH ROW
WHEN NEW.sender_id IS NOT 'sealed' OR NEW.sealed IS NOT 1
BEGIN
    SELECT RAISE(ABORT, 'message_envelope.sender_id is always the sealed sentinel (#2478)');
END;
