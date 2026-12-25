-- v0.75.6 (Pillar 5): WebAuthn/Passkey Step-Up for Critical Approvals.
-- Registered passkeys per user. The public key is stored as the base64url of
-- the COSE_Key bytes exactly as the authenticator returned them; the server
-- never sees a private key. Every row is UID-scoped.

CREATE TABLE IF NOT EXISTS webauthn_credentials (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    credential_id TEXT NOT NULL,
    public_key TEXT NOT NULL,
    counter INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    last_used_at TEXT,
    UNIQUE(user_id, credential_id)
);

CREATE INDEX IF NOT EXISTS idx_webauthn_user
    ON webauthn_credentials(user_id);

-- Short-lived, single-use challenges for the registration and assertion
-- ceremonies. A challenge is deleted on read (consume) so it can never be
-- replayed, and swept once it passes expires_at.
CREATE TABLE IF NOT EXISTS webauthn_challenges (
    challenge TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    approval_id TEXT,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_webauthn_challenges_user
    ON webauthn_challenges(user_id, expires_at);
