-- Rebuild ordered option identities with their printed text, including significant spaces.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 5 AND fingerprint_comparable = 1;
