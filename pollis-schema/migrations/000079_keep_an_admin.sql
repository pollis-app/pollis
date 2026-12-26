-- #2580: a group always has at least one admin. Demoting the group's only admin is refused here,
-- under every write path, so two admins demoting each other (in any order, or at once) leave
-- one. Writes are serialized, so the second of two concurrent demotions sees the first.
-- The DS answers it as `last_admin` (pollis-delivery/src/groups.rs `apply_set_member_role`).
-- Leaving, removal and group deletion delete the row and are not affected.

CREATE TRIGGER IF NOT EXISTS group_member_keeps_an_admin
BEFORE UPDATE OF role ON group_member
FOR EACH ROW
WHEN OLD.role = 'admin' AND NEW.role <> 'admin'
    AND NOT EXISTS (
        SELECT 1 FROM group_member
        WHERE group_id = OLD.group_id AND role = 'admin' AND user_id <> OLD.user_id
    )
BEGIN
    SELECT RAISE(ABORT, 'last_admin');
END;
