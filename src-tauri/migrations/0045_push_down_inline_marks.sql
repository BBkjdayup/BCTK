-- Rebuild question identities using leaf-pushed inline marks including inline code (v20).
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 20 AND fingerprint_comparable = 1;
