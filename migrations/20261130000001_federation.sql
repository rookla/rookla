-- Milestone M2: federation.

-- One-time identifiers already seen (federation token `jti`s and S2S
-- request ids), kept until they expire to reject replays.
CREATE TABLE federation_nonces (
    nonce      TEXT        PRIMARY KEY,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX federation_nonces_expiry ON federation_nonces (expires_at);

-- DMs with a local user that are hosted on another server. Lets the
-- client of the local user find and open them.
CREATE TABLE remote_dms (
    user_id           BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    server            TEXT        NOT NULL,
    channel_id        BIGINT      NOT NULL,
    with_handle       TEXT        NOT NULL,
    with_display_name TEXT        NOT NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, server, channel_id)
);
