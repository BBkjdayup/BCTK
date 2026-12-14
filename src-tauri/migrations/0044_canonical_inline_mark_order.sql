-- Rebuild question identities using canonicalized nested inline mark order (v19).
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 19 AND fingerprint_comparable = 1;
