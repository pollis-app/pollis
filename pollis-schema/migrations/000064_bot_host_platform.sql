-- #2389: a bot host says which operating system it runs on, so the bot's page
-- can tell its hosts apart ("rack-2 · Linux · last seen 2 hours ago").
--
-- The runtime files it with its pairing request; the DS keeps it only from an
-- allowlist of OS names and copies it onto the host's device row when the
-- host joins. Nullable and additive: an older runtime files none.
ALTER TABLE bot_pairing_request ADD COLUMN platform TEXT
    CHECK (platform IS NULL OR length(platform) <= 16);
ALTER TABLE user_device ADD COLUMN platform TEXT
    CHECK (platform IS NULL OR length(platform) <= 16);
