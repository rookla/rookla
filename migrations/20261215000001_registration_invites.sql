-- Invite codes that allow creating an account while registration is
-- invite-only (ROOKLA_REGISTRATION=invite).
CREATE TABLE registration_invites (
    code        TEXT PRIMARY KEY,
    -- The operator who created it; NULL when the server app created it.
    created_by  BIGINT REFERENCES users (id) ON DELETE SET NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at  TIMESTAMPTZ,
    max_uses    INTEGER,
    uses        INTEGER NOT NULL DEFAULT 0
);
