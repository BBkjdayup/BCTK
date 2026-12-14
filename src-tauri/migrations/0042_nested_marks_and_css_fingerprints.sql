-- Rebuild question identities using canonicalized inline marks, CSS font-style/priority validation and list attributes.
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 18 AND fingerprint_comparable = 1;
