-- #294 — group tags: named subsets of a group's members (`@moderators`, `@raid-team`) that admins
-- manage. A tag does two things: `@name` in a channel mentions every member of it who can see that
-- channel, and an admin picking members for a secret channel can pick a tag to add all of them.
-- A tag grants nothing: no permission, no reading, no admin rights.
--
-- `group_tag`: one row per tag. `name` is what follows `@`: 1-32 of `a-z`, `0-9`, `_` and `-`, starting
-- and ending with a letter or digit, never `all`, `everyone` or `here`
-- (`pollis_api::tags::is_tag_name`), unique within the group. `mentionable` 0: only the group's admins may mention it (Discord's
-- "Allow anyone to @mention this role" off). `discord_role_id`: the Discord role a move seeded it
-- from (#1180), at most one tag per role and group.
--
-- `group_tag_member`: who is in each tag. A row may only name a CURRENT member of the tag's group
-- (the insert guard). Leaving or removal from the group takes the person out of its tags (the
-- cascade trigger, a backstop: the DS deletes them in the same transaction). `added_by` is the
-- admin, or `discord` for a row a Discord role put there (a claim, or a role change on Discord
-- while the move is live), which only Discord takes away again.
--
-- `discord_move_member`: which member claimed which Discord account in a moving group, so a role
-- change on Discord while the move is live reaches their tags. Written by a claim's proof,
-- deleted at Finish, Undo, removal from the group and account deletion.
--
-- Additive and backward-compatible: new tables and triggers. A shipped client never reads them;
-- a tag mention in its view is the plain text `@name`.
CREATE TABLE IF NOT EXISTS group_tag (
    id              TEXT PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 128),
    group_id        TEXT NOT NULL CHECK (length(group_id) BETWEEN 1 AND 128),
    name            TEXT NOT NULL CHECK (
                        length(name) BETWEEN 1 AND 32
                        AND name NOT GLOB '*[^a-z0-9_-]*'
                        AND substr(name, 1, 1) GLOB '[a-z0-9]'
                        AND substr(name, -1, 1) GLOB '[a-z0-9]'
                        AND name NOT IN ('all', 'everyone', 'here')
                    ),
    mentionable     INTEGER NOT NULL DEFAULT 1 CHECK (mentionable IN (0, 1)),
    discord_role_id TEXT CHECK (discord_role_id IS NULL OR length(discord_role_id) BETWEEN 1 AND 20),
    created_by      TEXT NOT NULL,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE (group_id, name)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_group_tag_discord_role
    ON group_tag (group_id, discord_role_id) WHERE discord_role_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS group_tag_member (
    tag_id   TEXT NOT NULL,
    user_id  TEXT NOT NULL,
    added_by TEXT NOT NULL,
    added_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (tag_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_group_tag_member_user ON group_tag_member (user_id);

-- A tag never moves to another group: its members are drawn from its group.
CREATE TRIGGER IF NOT EXISTS group_tag_group_fixed
BEFORE UPDATE OF group_id ON group_tag
FOR EACH ROW
WHEN NEW.group_id IS NOT OLD.group_id
BEGIN
    SELECT RAISE(ABORT, 'a tag stays in its group');
END;

-- Only a current member of the tag's group.
CREATE TRIGGER IF NOT EXISTS group_tag_member_insert_guard
BEFORE INSERT ON group_tag_member
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM group_tag t
    JOIN group_member gm ON gm.group_id = t.group_id AND gm.user_id = NEW.user_id
    WHERE t.id = NEW.tag_id
)
BEGIN
    SELECT RAISE(ABORT, 'tag members must be members of its group');
END;

-- A membership row is never re-pointed at another tag or person.
CREATE TRIGGER IF NOT EXISTS group_tag_member_update_guard
BEFORE UPDATE OF tag_id, user_id ON group_tag_member
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'tag membership rows are not re-pointed');
END;

-- Leaving or being removed from a group leaves every tag in it.
CREATE TRIGGER IF NOT EXISTS group_member_leaves_tags
AFTER DELETE ON group_member
FOR EACH ROW
BEGIN
    DELETE FROM group_tag_member
    WHERE user_id = OLD.user_id
      AND tag_id IN (SELECT id FROM group_tag WHERE group_id = OLD.group_id);
END;

-- A deleted tag takes its member list with it.
CREATE TRIGGER IF NOT EXISTS group_tag_delete_members
AFTER DELETE ON group_tag
FOR EACH ROW
BEGIN
    DELETE FROM group_tag_member WHERE tag_id = OLD.id;
END;

CREATE TABLE IF NOT EXISTS discord_move_member (
    group_id        TEXT NOT NULL,
    discord_user_id TEXT NOT NULL CHECK (length(discord_user_id) BETWEEN 1 AND 20),
    user_id         TEXT NOT NULL,
    claimed_at      TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (group_id, discord_user_id)
);
CREATE INDEX IF NOT EXISTS idx_discord_move_member_user ON discord_move_member (user_id);
