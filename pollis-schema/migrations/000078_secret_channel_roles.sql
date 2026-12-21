-- #2581 — secret channels that follow a role: a secret channel given to one or more of its group's
-- roles (a `group_tag`, or `admin`, the built-in Admin role: `group_member.role = 'admin'`) holds
-- everyone with one of them. Given the role, they join; losing it (and every other role of the
-- channel), they leave, unless they were added directly. Discord's role-based channel access.
--
-- `secret_channel_role`: which roles a secret channel is given to. Only a secret channel, and only
-- `admin` or a role of the channel's own group (the insert guard). A deleted role or channel takes
-- its rows with it.
--
-- `secret_channel_member.direct`: 1 for someone added directly (the creator, a member's add, a
-- Discord claim: every row before this migration), 0 for someone in the channel only through one
-- of its roles. A direct member stays direct; losing a role never removes them.
--
-- The roster is kept in step with the roles by the triggers below, so no write path can leave a
-- role holder out or keep someone whose role went: `secret_channel_member` stays the one roster
-- every gate, retention floor and MLS reconcile already reads, and an app that predates this
-- reads a role-synced channel's members exactly as direct ones. A row a role brings in has its
-- live devices' watermarks seeded at the channel's head (history from the join, as for a direct
-- add) and bumps the channel's membership version, as does one whose role went, so the next
-- sender re-checks the MLS tree before sealing (#1874): a member device commits the add or the
-- removal, the channel's keys never reach the server.
--
-- Additive and backward-compatible: a DEFAULT'ed column every existing row satisfies (direct), a
-- new table and triggers that fire only once a channel has a role. A shipped DS writes direct rows
-- only; a shipped client never reads the column.
ALTER TABLE secret_channel_member ADD COLUMN direct INTEGER NOT NULL DEFAULT 1
    CHECK (direct IN (0, 1));

CREATE TABLE IF NOT EXISTS secret_channel_role (
    channel_id TEXT NOT NULL,
    role_id    TEXT NOT NULL CHECK (length(role_id) BETWEEN 1 AND 128),
    added_by   TEXT NOT NULL,
    added_at   TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (channel_id, role_id)
);
CREATE INDEX IF NOT EXISTS idx_secret_channel_role_role ON secret_channel_role (role_id);
CREATE INDEX IF NOT EXISTS idx_secret_channel_role_added_by ON secret_channel_role (added_by);

-- Only a secret channel, and only Admin or a role of the channel's own group.
CREATE TRIGGER IF NOT EXISTS secret_channel_role_insert_guard
BEFORE INSERT ON secret_channel_role
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM channels c
    WHERE c.id = NEW.channel_id AND c.visibility = 'secret'
      AND (NEW.role_id = 'admin'
           OR EXISTS (SELECT 1 FROM group_tag t WHERE t.id = NEW.role_id AND t.group_id = c.group_id))
)
BEGIN
    SELECT RAISE(ABORT, 'a secret channel is given only to a role of its group');
END;

-- A channel's role row is never re-pointed at another channel or role.
CREATE TRIGGER IF NOT EXISTS secret_channel_role_update_guard
BEFORE UPDATE OF channel_id, role_id ON secret_channel_role
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'secret channel role rows are not re-pointed');
END;

-- A row that is there only through a role is only for someone holding one of the channel's roles.
CREATE TRIGGER IF NOT EXISTS secret_channel_member_role_guard
BEFORE INSERT ON secret_channel_member
FOR EACH ROW
WHEN NEW.direct = 0 AND NOT EXISTS (
    SELECT 1 FROM secret_channel_role r
    JOIN channels c ON c.id = r.channel_id
    JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = NEW.user_id
    WHERE r.channel_id = NEW.channel_id
      AND ((r.role_id = 'admin' AND gm.role = 'admin')
           OR EXISTS (SELECT 1 FROM group_tag_member tm
                      WHERE tm.tag_id = r.role_id AND tm.user_id = NEW.user_id))
)
BEGIN
    SELECT RAISE(ABORT, 'only a holder of one of its roles is in a secret channel through one');
END;

-- A direct member stays direct: a role coming or going never decides whether they stay.
CREATE TRIGGER IF NOT EXISTS secret_channel_member_direct_fixed
BEFORE UPDATE OF direct ON secret_channel_member
FOR EACH ROW
WHEN OLD.direct = 1 AND NEW.direct = 0
BEGIN
    SELECT RAISE(ABORT, 'a direct secret channel member stays direct');
END;

-- Someone a role brings in: history from the join (their live devices' cursors at the channel's
-- head, the seed every join path writes, in its nanosecond RFC 3339 form) and the next sender
-- re-checks the tree. Out of the "left" list, as a direct add takes them out of it.
CREATE TRIGGER IF NOT EXISTS secret_channel_member_role_joined
AFTER INSERT ON secret_channel_member
FOR EACH ROW
WHEN NEW.direct = 0
BEGIN
    DELETE FROM secret_channel_left WHERE channel_id = NEW.channel_id AND user_id = NEW.user_id;
    INSERT OR IGNORE INTO conversation_watermark
        (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at)
    SELECT NEW.channel_id, NEW.user_id, ud.device_id,
           strftime('%Y-%m-%dT%H:%M:%f', 'now') || '000000+00:00',
           COALESCE((SELECT next_seq FROM conversation_seq WHERE conversation_id = NEW.channel_id), 0),
           datetime('now')
    FROM user_device ud
    WHERE ud.user_id = NEW.user_id AND ud.revoked_at IS NULL AND ud.mls_signature_pub IS NOT NULL;
    INSERT OR IGNORE INTO conversation_membership_version (conversation_id, version)
        VALUES (NEW.channel_id, 0);
    UPDATE conversation_membership_version
        SET version = version + 1, updated_at = datetime('now')
        WHERE conversation_id = NEW.channel_id;
END;

-- Someone whose role went: the next sender re-checks the tree and commits the removal. Only a
-- version that is still there moves (a teardown purges it before the member rows).
CREATE TRIGGER IF NOT EXISTS secret_channel_member_role_left
AFTER DELETE ON secret_channel_member
FOR EACH ROW
WHEN OLD.direct = 0
BEGIN
    UPDATE conversation_membership_version
        SET version = version + 1, updated_at = datetime('now')
        WHERE conversation_id = OLD.channel_id;
END;

-- A channel given to a role: everyone holding it joins. No conflict is possible (a row already
-- there is left alone), so an outer statement's conflict policy never reaches a direct row.
CREATE TRIGGER IF NOT EXISTS secret_channel_role_added
AFTER INSERT ON secret_channel_role
FOR EACH ROW
BEGIN
    INSERT INTO secret_channel_member (channel_id, user_id, added_by, direct)
    SELECT NEW.channel_id, gm.user_id, NEW.added_by, 0
    FROM channels c
    JOIN group_member gm ON gm.group_id = c.group_id
    WHERE c.id = NEW.channel_id
      AND ((NEW.role_id = 'admin' AND gm.role = 'admin')
           OR EXISTS (SELECT 1 FROM group_tag_member tm
                      WHERE tm.tag_id = NEW.role_id AND tm.user_id = gm.user_id))
      AND NOT EXISTS (SELECT 1 FROM secret_channel_member scm
                      WHERE scm.channel_id = NEW.channel_id AND scm.user_id = gm.user_id);
END;

-- A role taken off a channel: whoever was in it only through roles it no longer has leaves.
CREATE TRIGGER IF NOT EXISTS secret_channel_role_removed
AFTER DELETE ON secret_channel_role
FOR EACH ROW
BEGIN
    DELETE FROM secret_channel_member
    WHERE channel_id = OLD.channel_id AND direct = 0
      AND NOT EXISTS (
          SELECT 1 FROM secret_channel_role r
          JOIN channels c ON c.id = r.channel_id
          JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = secret_channel_member.user_id
          WHERE r.channel_id = OLD.channel_id
            AND ((r.role_id = 'admin' AND gm.role = 'admin')
                 OR EXISTS (SELECT 1 FROM group_tag_member tm
                            WHERE tm.tag_id = r.role_id AND tm.user_id = secret_channel_member.user_id))
      );
END;

-- Given a role: into every secret channel that has it.
CREATE TRIGGER IF NOT EXISTS group_tag_member_joins_secret_channels
AFTER INSERT ON group_tag_member
FOR EACH ROW
BEGIN
    INSERT INTO secret_channel_member (channel_id, user_id, added_by, direct)
    SELECT r.channel_id, NEW.user_id, r.added_by, 0
    FROM secret_channel_role r
    WHERE r.role_id = NEW.tag_id
      AND NOT EXISTS (SELECT 1 FROM secret_channel_member scm
                      WHERE scm.channel_id = r.channel_id AND scm.user_id = NEW.user_id);
END;

-- A role taken away: out of every secret channel they were in only through roles they no longer hold.
CREATE TRIGGER IF NOT EXISTS group_tag_member_leaves_secret_channels
AFTER DELETE ON group_tag_member
FOR EACH ROW
BEGIN
    DELETE FROM secret_channel_member
    WHERE user_id = OLD.user_id AND direct = 0
      AND channel_id IN (SELECT channel_id FROM secret_channel_role WHERE role_id = OLD.tag_id)
      AND NOT EXISTS (
          SELECT 1 FROM secret_channel_role r
          JOIN channels c ON c.id = r.channel_id
          JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = OLD.user_id
          WHERE r.channel_id = secret_channel_member.channel_id
            AND ((r.role_id = 'admin' AND gm.role = 'admin')
                 OR EXISTS (SELECT 1 FROM group_tag_member tm
                            WHERE tm.tag_id = r.role_id AND tm.user_id = OLD.user_id))
      );
END;

-- Made an admin, or no longer one: the Admin role is `group_member.role`.
CREATE TRIGGER IF NOT EXISTS group_member_admin_secret_channels
AFTER UPDATE OF role ON group_member
FOR EACH ROW
WHEN NEW.role IS NOT OLD.role
BEGIN
    INSERT INTO secret_channel_member (channel_id, user_id, added_by, direct)
    SELECT r.channel_id, NEW.user_id, r.added_by, 0
    FROM secret_channel_role r
    JOIN channels c ON c.id = r.channel_id
    WHERE NEW.role = 'admin' AND r.role_id = 'admin' AND c.group_id = NEW.group_id
      AND NOT EXISTS (SELECT 1 FROM secret_channel_member scm
                      WHERE scm.channel_id = r.channel_id AND scm.user_id = NEW.user_id);
    DELETE FROM secret_channel_member
    WHERE OLD.role = 'admin' AND user_id = NEW.user_id AND direct = 0
      AND channel_id IN (SELECT r.channel_id FROM secret_channel_role r
                         JOIN channels c ON c.id = r.channel_id
                         WHERE r.role_id = 'admin' AND c.group_id = NEW.group_id)
      AND NOT EXISTS (
          SELECT 1 FROM secret_channel_role r
          WHERE r.channel_id = secret_channel_member.channel_id AND r.role_id <> 'admin'
            AND EXISTS (SELECT 1 FROM group_tag_member tm
                        WHERE tm.tag_id = r.role_id AND tm.user_id = NEW.user_id)
      );
END;

-- Joining a group as an admin (its creator, a Discord owner): into its channels given to Admin.
CREATE TRIGGER IF NOT EXISTS group_member_admin_joins_secret_channels
AFTER INSERT ON group_member
FOR EACH ROW
WHEN NEW.role = 'admin'
BEGIN
    INSERT INTO secret_channel_member (channel_id, user_id, added_by, direct)
    SELECT r.channel_id, NEW.user_id, r.added_by, 0
    FROM secret_channel_role r
    JOIN channels c ON c.id = r.channel_id
    WHERE r.role_id = 'admin' AND c.group_id = NEW.group_id
      AND NOT EXISTS (SELECT 1 FROM secret_channel_member scm
                      WHERE scm.channel_id = r.channel_id AND scm.user_id = NEW.user_id);
END;

-- A deleted role is off every channel it was given (and its people leave as above).
CREATE TRIGGER IF NOT EXISTS group_tag_delete_secret_channel_roles
AFTER DELETE ON group_tag
FOR EACH ROW
BEGIN
    DELETE FROM secret_channel_role WHERE role_id = OLD.id;
END;

-- A deleted channel takes its roles with it.
CREATE TRIGGER IF NOT EXISTS channels_delete_secret_roles
AFTER DELETE ON channels
FOR EACH ROW
BEGIN
    DELETE FROM secret_channel_role WHERE channel_id = OLD.id;
END;
