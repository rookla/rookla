-- Initial schema for milestone M1 (single-server core).
-- All ids are Snowflakes stored as BIGINT.

CREATE TABLE users (
    id            BIGINT PRIMARY KEY,
    username      TEXT        NOT NULL,
    -- NULL for local users; the home server name for remote users (M2).
    home_server   TEXT,
    display_name  TEXT        NOT NULL,
    -- NULL for remote users, who authenticate at their home server.
    password_hash TEXT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT users_handle_unique UNIQUE NULLS NOT DISTINCT (username, home_server)
);

CREATE TABLE refresh_tokens (
    -- SHA-256 of the token; the token itself is never stored.
    token_hash BYTEA       PRIMARY KEY,
    user_id    BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- All tokens created by rotation from one login share a family. Reuse of
    -- a rotated token revokes the whole family (token theft detection).
    family_id  BIGINT      NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at    TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX refresh_tokens_family ON refresh_tokens (family_id);
CREATE INDEX refresh_tokens_user ON refresh_tokens (user_id);

CREATE TABLE guilds (
    id         BIGINT PRIMARY KEY,
    name       TEXT        NOT NULL,
    owner_id   BIGINT      NOT NULL REFERENCES users (id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The @everyone role of a guild has the same id as the guild.
CREATE TABLE roles (
    id          BIGINT PRIMARY KEY,
    guild_id    BIGINT NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    name        TEXT   NOT NULL,
    permissions BIGINT NOT NULL DEFAULT 0,
    position    INT    NOT NULL DEFAULT 0
);
CREATE INDEX roles_guild ON roles (guild_id);

CREATE TABLE members (
    guild_id  BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    user_id   BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    joined_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX members_user ON members (user_id);

CREATE TABLE member_roles (
    guild_id BIGINT NOT NULL,
    user_id  BIGINT NOT NULL,
    role_id  BIGINT NOT NULL REFERENCES roles (id) ON DELETE CASCADE,
    PRIMARY KEY (guild_id, user_id, role_id),
    FOREIGN KEY (guild_id, user_id) REFERENCES members (guild_id, user_id) ON DELETE CASCADE
);

-- kind: 0 = guild text channel, 1 = direct message
CREATE TABLE channels (
    id         BIGINT PRIMARY KEY,
    kind       SMALLINT    NOT NULL,
    guild_id   BIGINT REFERENCES guilds (id) ON DELETE CASCADE,
    name       TEXT,
    topic      TEXT,
    position   INT         NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT channels_kind_shape CHECK (
        (kind = 0 AND guild_id IS NOT NULL AND name IS NOT NULL)
        OR (kind = 1 AND guild_id IS NULL)
    )
);
CREATE INDEX channels_guild ON channels (guild_id);

CREATE TABLE dm_participants (
    channel_id BIGINT NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    user_id    BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (channel_id, user_id)
);
CREATE INDEX dm_participants_user ON dm_participants (user_id);

-- Ensures exactly one DM channel per pair of users (low id first).
CREATE TABLE dm_pairs (
    user_a     BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    user_b     BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel_id BIGINT NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    PRIMARY KEY (user_a, user_b),
    CHECK (user_a < user_b)
);

CREATE TABLE messages (
    id         BIGINT PRIMARY KEY,
    channel_id BIGINT      NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    author_id  BIGINT      NOT NULL REFERENCES users (id),
    content    TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    edited_at  TIMESTAMPTZ
);
-- History pagination: newest first within a channel.
CREATE INDEX messages_channel_id ON messages (channel_id, id DESC);

CREATE TABLE invites (
    code       TEXT PRIMARY KEY,
    guild_id   BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    creator_id BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ,
    max_uses   INT,
    uses       INT         NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX invites_guild ON invites (guild_id);
