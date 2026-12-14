-- Recompute visible indentation and ordered list markers before exact matching.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 14 AND fingerprint_comparable = 1;
