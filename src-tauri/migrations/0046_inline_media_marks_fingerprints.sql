-- Rebuild question identities so inline marks wrapping formulas and images match across HTML and Tiptap JSON (v21).
UPDATE questions SET fingerprint_comparable = 0 WHERE fingerprint_version < 21 AND fingerprint_comparable = 1;
