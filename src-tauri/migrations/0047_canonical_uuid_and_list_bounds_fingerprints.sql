-- Rebuild question identities so uppercase resource UUIDs, nested underline marks, and out-of-range list attributes match across HTML and Tiptap JSON (v22).
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 22 AND fingerprint_comparable = 1;
