-- Rebuild exact identities with code whitespace, block boundaries and list item numbers.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 10 AND fingerprint_comparable = 1;
