-- Rebuild ordered-list identities with the inline CSS marker used for publication.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 12 AND fingerprint_comparable = 1;
