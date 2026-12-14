-- Rebuild question identities so empty list-style declarations are ignored per CSS syntax (v23).
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 23 AND fingerprint_comparable = 1;
