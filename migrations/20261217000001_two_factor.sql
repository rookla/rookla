-- Two-factor authentication (TOTP + recovery codes) and operator-assisted
-- password resets.
ALTER TABLE users
    -- Active TOTP secret; NULL = two-factor authentication is off.
    ADD COLUMN totp_secret BYTEA,
    -- Secret handed out by setup, active once a code from it is confirmed.
    ADD COLUMN totp_pending_secret BYTEA,
    -- Last accepted time step: a code can't be used twice.
    ADD COLUMN totp_last_step BIGINT,
    -- An operator set a temporary password; the next login must replace it.
    ADD COLUMN must_change_password BOOLEAN NOT NULL DEFAULT false;

-- Single-use recovery codes (SHA-256 of the normalized code).
CREATE TABLE recovery_codes (
    user_id    BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code_hash  BYTEA NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);

-- Single-use password reset tokens an operator created (SHA-256 of the
-- token). At most one per user.
CREATE TABLE password_resets (
    token_hash  BYTEA PRIMARY KEY,
    user_id     BIGINT NOT NULL UNIQUE REFERENCES users (id) ON DELETE CASCADE,
    created_by  BIGINT REFERENCES users (id) ON DELETE SET NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at  TIMESTAMPTZ NOT NULL
);
