-- Recompute identities that previously discarded spaces inside string literals.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 8 AND fingerprint_comparable = 1;
