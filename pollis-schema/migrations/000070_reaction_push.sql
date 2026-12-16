-- #2531: a reaction to one of your messages pushes your phone.
--
-- A reaction push handle (`kind = 'reaction'`) records who reacted and with
-- what, so the rich fetch can show "Alice reacted ❤️ to …" without a second
-- lookup. The reacted message goes in the existing `message_id`;
-- `message_sent_at` stays NULL, so a read clears the handle by time, never by
-- position.
--
-- WHAT THE SERVER LEARNS: that the reactor says the notified user wrote that
-- message, for as long as the handle lives (PUSH_HANDLE_TTL_DAYS, then the
-- sweep deletes the row). The reaction itself (`message_reaction`) already
-- names reactor, emoji and message.
--
-- Additive and backward-compatible: nullable ADD COLUMNs an older DS never
-- reads or writes.
ALTER TABLE push_handle ADD COLUMN actor_id TEXT;
ALTER TABLE push_handle ADD COLUMN emoji TEXT;
