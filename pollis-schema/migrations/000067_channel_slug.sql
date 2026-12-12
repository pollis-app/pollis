-- #2523 — channel slugs: a URL-safe handle for each channel, unique within its
-- group and derived from its name (`pollis_api::channel_slug`). Links keep
-- using channel ids; the slug is for matching (the Discord importer, #1180,
-- matches Discord channel names, which are slugs, against these).
--
-- THE COLUMN. Nullable, because SQLite cannot add a NOT NULL column without a
-- default, and because migrate-then-ship means a DS that predates this file
-- may still run against it (a desktop release can apply it first) and insert
-- channels without one. The CHECK is the shape rule of
-- `pollis_api::channel_slug::is_channel_slug`: 1 to 100 of `[a-z0-9-]`, no
-- leading, trailing or doubled `-`. A new column holds only NULLs, so the CHECK
-- is already satisfied.
--
-- THE BACKFILL is not here: the derivation transliterates Unicode, which SQL
-- cannot express. The DS fills every NULL slug when it starts
-- (`pollis_delivery::channel_slug::backfill_channel_slugs`), group by group,
-- collisions suffixed `-2`, `-3`, … in `created_at` order, and sets one on
-- every channel it creates or renames from then on.
--
-- THE INDEX makes a duplicate slug within a group impossible. NULLs are
-- distinct in a SQLite UNIQUE index, so un-backfilled rows do not collide.
--
-- THE TRIGGER keeps a slug from being cleared once set, so NULL only ever
-- means "not backfilled yet".
--
-- Additive and backward-compatible: a nullable column, an index and a
-- trigger. A shipped client never reads the column; a shipped DS never writes
-- it.
ALTER TABLE channels ADD COLUMN slug TEXT
    CHECK (slug IS NULL OR (
        length(slug) BETWEEN 1 AND 100
        AND slug NOT GLOB '*[^a-z0-9-]*'
        AND slug NOT GLOB '-*'
        AND slug NOT GLOB '*-'
        AND slug NOT GLOB '*--*'
    ));

CREATE UNIQUE INDEX IF NOT EXISTS idx_channels_group_slug
    ON channels (group_id, slug);

CREATE TRIGGER IF NOT EXISTS channels_slug_not_cleared
BEFORE UPDATE OF slug ON channels
FOR EACH ROW
WHEN OLD.slug IS NOT NULL AND NEW.slug IS NULL
BEGIN
    SELECT RAISE(ABORT, 'channels.slug cannot be cleared');
END;
