-- Rebuild question identities using CSS emphasis, line thickness and declaration priority.
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 17 AND fingerprint_comparable = 1;
