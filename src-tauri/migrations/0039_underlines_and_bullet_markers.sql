-- Rebuild exact fingerprints for visible underlines and unordered list markers.
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 15 AND fingerprint_comparable = 1;
