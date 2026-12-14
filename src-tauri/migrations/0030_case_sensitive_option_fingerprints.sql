-- Exact choice identities now retain case in options across different questions.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 6 AND fingerprint_comparable = 1;
