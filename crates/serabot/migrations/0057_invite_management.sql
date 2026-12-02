-- Invite management metadata (v0.74.47): opaque id, original uses count,
-- optional label/note, and revocation timestamp. Raw invite codes remain
-- unstored (only their SHA-256 hash is kept).

BEGIN;

ALTER TABLE invites ADD COLUMN id TEXT;
ALTER TABLE invites ADD COLUMN uses_total INTEGER;
ALTER TABLE invites ADD COLUMN label TEXT NOT NULL DEFAULT '';
ALTER TABLE invites ADD COLUMN revoked_at TEXT;

UPDATE invites
SET id = substr(code_hash, 1, 16)
WHERE id IS NULL;

UPDATE invites
SET uses_total = uses_left
WHERE uses_total IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_invites_id ON invites(id);

COMMIT;
