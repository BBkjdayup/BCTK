-- Rebuild exact identities with case-sensitive stem and answer text.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 7 AND fingerprint_comparable = 1;
