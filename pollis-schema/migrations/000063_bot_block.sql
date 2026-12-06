-- #2387: the Apps and bots Pollis no longer serves, kept by the operator.
--
-- One row per blocked thing:
--   * `app_hash`: an App hash (64 lowercase hex). The DS refuses a pairing
--     request that files it, an approval of it, and every request from a bot
--     whose latest approval or runtime report names it.
--   * `installation`: one bot (its user id). The DS refuses every request from it.
--
-- Written by the operator only (no endpoint writes it); `note` is for the
-- operator. Additive: a new table nothing older reads.
CREATE TABLE IF NOT EXISTS bot_block (
    kind       TEXT NOT NULL CHECK (kind IN ('app_hash', 'installation')),
    value      TEXT NOT NULL CHECK (length(value) BETWEEN 1 AND 128),
    note       TEXT CHECK (note IS NULL OR length(note) <= 500),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (kind, value),
    CHECK (kind <> 'app_hash' OR (length(value) = 64 AND value NOT GLOB '*[^0-9a-f]*'))
);
