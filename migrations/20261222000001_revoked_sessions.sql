-- Revoked sessions (refresh token families) whose access and media tokens
-- may still be unexpired. The in-memory guard rejects them; this copy
-- survives a restart, which would otherwise make them valid again.
CREATE TABLE revoked_sessions (
    session_id BIGINT      PRIMARY KEY,
    expires_at TIMESTAMPTZ NOT NULL
);
