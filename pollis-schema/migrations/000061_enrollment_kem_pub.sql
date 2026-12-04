-- #2314: the new device's (or new bot host's) ML-KEM-768 key, so the account
-- seed is handed over under hybrid X25519 + ML-KEM-768 instead of X25519 alone.
--
-- Opaque to the DS: the requester advertises a commitment to it inside the id
-- the approver already authenticates, and the approver checks the key against
-- that commitment. Nullable and additive: older clients send none and keep the
-- X25519-only handover.
ALTER TABLE device_enrollment_request ADD COLUMN new_device_kem_pub BLOB
    CHECK (new_device_kem_pub IS NULL OR length(new_device_kem_pub) = 1184);
ALTER TABLE bot_pairing_request ADD COLUMN kem_pub BLOB
    CHECK (kem_pub IS NULL OR length(kem_pub) = 1184);
