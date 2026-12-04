-- #2184: index the avatar references the avatar reclaim checks.
--
-- `aliases::reclaim_released_avatars` asks, for each released avatar key,
-- whether a profile (`users.avatar_url`) or an alias (`group_alias.avatar_url`)
-- still names it. Nothing indexed either column, so every check read both
-- tables in full. With these, each check is a direct lookup.
--
-- Partial (`WHERE avatar_url IS NOT NULL`): most rows have no avatar, and the
-- lookup's `avatar_url = ?1` implies NOT NULL, so SQLite uses the partial index
-- for the existing query unchanged.
--
-- Additive (CLAUDE.md migration rule): CREATE INDEX only; `IF NOT EXISTS`
-- makes a re-apply a no-op. No behaviour change for any shipped client.

CREATE INDEX IF NOT EXISTS idx_users_avatar_url ON users(avatar_url) WHERE avatar_url IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_group_alias_avatar_url ON group_alias(avatar_url) WHERE avatar_url IS NOT NULL;
