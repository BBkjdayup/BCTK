-- Rebuild exact identities using the effective ordered-list start and marker type.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 11 AND fingerprint_comparable = 1;
