-- Rebuild exact fingerprints for emphasis, underline styles and list defaults.
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 16 AND fingerprint_comparable = 1;
