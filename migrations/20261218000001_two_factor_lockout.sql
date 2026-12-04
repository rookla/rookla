-- Brute-force protection for two-factor codes, kept in the database so it
-- holds across restarts and with in-memory rate limiting turned off.
ALTER TABLE users
    -- Wrong codes since the last correct one or lockout.
    ADD COLUMN two_factor_failures INTEGER NOT NULL DEFAULT 0,
    -- Lockouts since the last correct code; each one doubles the next.
    ADD COLUMN two_factor_lockouts INTEGER NOT NULL DEFAULT 0,
    -- Codes are refused until then.
    ADD COLUMN two_factor_locked_until TIMESTAMPTZ;
