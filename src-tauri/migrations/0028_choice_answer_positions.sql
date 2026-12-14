-- Recompute exact duplicates with the position of literal choice answers.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 4 AND fingerprint_comparable = 1;
