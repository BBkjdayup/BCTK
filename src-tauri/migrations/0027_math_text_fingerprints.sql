-- Startup rebuilds earlier exact identities in the migration candidate before
-- switching databases. Keep question content, versions and paper snapshots intact.
UPDATE questions SET fingerprint_comparable = 0
WHERE fingerprint_version < 3 AND fingerprint_comparable = 1;
