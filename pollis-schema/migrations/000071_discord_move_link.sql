-- #2545: a Discord move started from New group takes the server's name, and the apps learn
-- how Discord's Add to server ended without catching a redirect.
--
-- `discord_move_name_owed`: the group was made for a move with a provisional name
-- (`provisional_name`, the group's name when the move began). Binding a server renames it to
-- the server's name, once, and only while the group still has that name: an admin who renamed
-- it meanwhile keeps theirs. Either way the row goes. It is its own table, not
-- a `discord_move` column, so it outlives an Undo (which deletes the move's row) and a later
-- begin of the same group: a group still carrying its provisional name is renamed whenever a
-- server is finally bound. It goes with the group.
--
-- `discord_move.link_error`: why Discord's step failed, as the relay reports it, while the
-- move is still linking. Cleared by a new begin and by binding a server.
--
-- Additive and backward-compatible: an older DS never reads or writes either.
CREATE TABLE IF NOT EXISTS discord_move_name_owed (
    group_id         TEXT PRIMARY KEY REFERENCES groups(id) ON DELETE CASCADE,
    provisional_name TEXT NOT NULL DEFAULT '',
    created_at       TEXT NOT NULL DEFAULT (datetime('now'))
);
ALTER TABLE discord_move ADD COLUMN link_error TEXT
    CHECK (link_error IS NULL OR link_error IN ('access_denied', 'not_allowed', 'server_taken', 'expired', 'busy', 'failed'));
