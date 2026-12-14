-- Rebuild ordered list markers that use the CSS shorthand.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 13 AND fingerprint_comparable = 1;
