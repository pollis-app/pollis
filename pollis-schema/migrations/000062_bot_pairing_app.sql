-- #2383: a new bot's pairing request names the App the bot will run, so the
-- admin who types the code approves that App in the same step.
--
-- The App's hash, its manifest text, where the runtime loads it from and (for
-- a development build) the developer key, as one JSON object. Display data for
-- the admin's client: the approval the admin signs binds the hash and the
-- manifest's hash, and the runtime checks its own artifact against it. Nullable
-- and additive: an older runtime files none.
ALTER TABLE bot_pairing_request ADD COLUMN app TEXT
    CHECK (app IS NULL OR length(app) <= 73728);
