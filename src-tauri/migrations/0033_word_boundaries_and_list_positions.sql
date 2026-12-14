-- The v9 identity includes word boundaries and ordered-list starts.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 9 AND fingerprint_comparable = 1;
