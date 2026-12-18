-- #2555 — secret channels: channels inside a group that only their own members can see or read.
--
-- `channels.visibility`: 'public' (every group member, as every channel was before) or 'secret'.
-- Fixed when the channel is created: the trigger below refuses any change, so a public channel's
-- history can never become a secret channel's, nor the reverse. A secret channel is its own MLS
-- group, keyed by the channel id, whose roster is `secret_channel_member` (the shape of a DM).
--
-- `channels.admin_visibility`: what a group admin who is NOT a member learns of a secret channel.
-- 'none' (nothing), 'count' (that it exists, so it counts and can be deleted; launch default) or
-- 'details' (also its name and member count). A DS filter only: it never grants reading, which
-- only membership does. Meaningless on a public channel, which every member sees anyway.
--
-- `secret_channel_member`: who is in each secret channel. A row may only name a CURRENT member of
-- the channel's group and only a secret channel (the insert guard). Removal from the group takes
-- the person out of every secret channel of it (the cascade trigger, a backstop: the DS deletes
-- them explicitly in the same transaction, and tears down a channel its last member left). The
-- DS's membership predicate also joins `group_member`, so a row orphaned some other way would
-- still grant nothing.
--
-- Additive and backward-compatible: two DEFAULT'ed columns whose CHECKs every existing row already
-- satisfies, a new table and triggers. A shipped client never reads them; a shipped DS writes
-- every channel as public, the default.
ALTER TABLE channels ADD COLUMN visibility TEXT NOT NULL DEFAULT 'public'
    CHECK (visibility IN ('public', 'secret'));
ALTER TABLE channels ADD COLUMN admin_visibility TEXT NOT NULL DEFAULT 'count'
    CHECK (admin_visibility IN ('none', 'count', 'details'));

CREATE TABLE IF NOT EXISTS secret_channel_member (
    channel_id TEXT NOT NULL,
    user_id    TEXT NOT NULL,
    added_by   TEXT NOT NULL,
    added_at   TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (channel_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_secret_channel_member_user
    ON secret_channel_member (user_id);

-- What a device's build can do (bit 1: it can show secret channels). Reported with every key
-- package publish, so a build that predates it reports nothing and is never handed a secret
-- channel's keys or wakes; it joins once it updates.
ALTER TABLE user_device ADD COLUMN caps INTEGER NOT NULL DEFAULT 0 CHECK (caps >= 0);

-- Public or secret is decided once, at creation.
CREATE TRIGGER IF NOT EXISTS channels_visibility_fixed
BEFORE UPDATE OF visibility ON channels
FOR EACH ROW
WHEN NEW.visibility IS NOT OLD.visibility
BEGIN
    SELECT RAISE(ABORT, 'channel visibility is fixed at creation');
END;

-- A secret channel never moves to another group: its roster is drawn from its group.
CREATE TRIGGER IF NOT EXISTS channels_secret_group_fixed
BEFORE UPDATE OF group_id ON channels
FOR EACH ROW
WHEN OLD.visibility = 'secret' AND NEW.group_id IS NOT OLD.group_id
BEGIN
    SELECT RAISE(ABORT, 'a secret channel stays in its group');
END;

-- Only a current member of the channel's group, and only into a secret channel.
CREATE TRIGGER IF NOT EXISTS secret_channel_member_insert_guard
BEFORE INSERT ON secret_channel_member
FOR EACH ROW
WHEN NOT EXISTS (
    SELECT 1 FROM channels c
    JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = NEW.user_id
    WHERE c.id = NEW.channel_id AND c.visibility = 'secret'
)
BEGIN
    SELECT RAISE(ABORT, 'secret channel members must be members of its group');
END;

-- A membership row is never re-pointed at another channel or person.
CREATE TRIGGER IF NOT EXISTS secret_channel_member_update_guard
BEFORE UPDATE OF channel_id, user_id ON secret_channel_member
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'secret channel membership rows are not re-pointed');
END;

-- Leaving or being removed from a group leaves every secret channel in it.
CREATE TRIGGER IF NOT EXISTS group_member_leaves_secret_channels
AFTER DELETE ON group_member
FOR EACH ROW
BEGIN
    DELETE FROM secret_channel_member
    WHERE user_id = OLD.user_id
      AND channel_id IN (SELECT id FROM channels WHERE group_id = OLD.group_id);
END;

-- A deleted channel takes its member list with it.
CREATE TRIGGER IF NOT EXISTS channels_delete_secret_members
AFTER DELETE ON channels
FOR EACH ROW
BEGIN
    DELETE FROM secret_channel_member WHERE channel_id = OLD.id;
END;

-- A secret channel a Discord move created for a channel private on Discord. A claim's signed
-- list may add its holder to these only: never to a secret channel made any other way, which an
-- admin running a move could otherwise name as a mapping target to let themselves in.
--
-- Its imported records are sealed to the channel's own ingest key, derived from the channel's
-- file key ring (so from its own MLS group): `ingest_key_id` is the ring version, and
-- `ingest_key_sha256` the SHA-256 of the public key the admin registered for it, once. The DS
-- stores a record of the channel only when it is sealed to that key.
CREATE TABLE IF NOT EXISTS discord_move_secret_channel (
    channel_id        TEXT PRIMARY KEY,
    group_id          TEXT NOT NULL,
    ingest_key_id     INTEGER CHECK (ingest_key_id IS NULL OR ingest_key_id >= 1),
    ingest_key_sha256 TEXT CHECK (ingest_key_sha256 IS NULL OR length(ingest_key_sha256) = 64),
    created_at        TEXT NOT NULL DEFAULT (datetime('now')),
    CHECK ((ingest_key_id IS NULL) = (ingest_key_sha256 IS NULL))
);

-- A registered channel key is never replaced.
CREATE TRIGGER IF NOT EXISTS discord_move_secret_channel_key_fixed
BEFORE UPDATE OF ingest_key_id, ingest_key_sha256 ON discord_move_secret_channel
FOR EACH ROW
WHEN OLD.ingest_key_id IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'a secret channel ingest key is registered once');
END;

-- An imported record sealed to its secret channel's own key rather than the group's.
ALTER TABLE ingest_record ADD COLUMN channel_key INTEGER NOT NULL DEFAULT 0
    CHECK (channel_key IN (0, 1));

-- Someone who left a secret channel. A later Discord claim never puts them back; being added by
-- a member does (and clears the row).
CREATE TABLE IF NOT EXISTS secret_channel_left (
    channel_id TEXT NOT NULL,
    user_id    TEXT NOT NULL,
    left_at    TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (channel_id, user_id)
);
