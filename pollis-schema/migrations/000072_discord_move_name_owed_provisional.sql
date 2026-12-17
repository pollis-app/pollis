-- #2545: the provisional name a group made for its Discord move had when the move began.
-- Binding a server renames the group to the server's name only while it still has this name,
-- so an admin's own rename meanwhile stands. A row from before this column has '' and is
-- never renamed (the safe side); the row goes at bind either way.
--
-- Additive and backward-compatible: a DEFAULT'ed ADD COLUMN an older DS never reads.
ALTER TABLE discord_move_name_owed ADD COLUMN provisional_name TEXT NOT NULL DEFAULT '';
