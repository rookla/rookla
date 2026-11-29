-- Milestone M3: moderation, reports and account suspension.

-- Bans keep a user out of a guild, including via invites.
CREATE TABLE guild_bans (
    guild_id   BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    user_id    BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    actor_id   BIGINT      REFERENCES users (id) ON DELETE SET NULL,
    reason     TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

-- Who did what in a guild. `details` is a small JSON object (stored as text).
CREATE TABLE audit_log (
    id         BIGINT PRIMARY KEY,
    guild_id   BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    actor_id   BIGINT      REFERENCES users (id) ON DELETE SET NULL,
    action     TEXT        NOT NULL,
    target_id  BIGINT,
    details    TEXT        NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX audit_log_guild ON audit_log (guild_id, id DESC);

-- Content reports (notice and action). Deliberately without foreign keys to
-- guilds, channels and messages: the record and its content snapshot must
-- survive deletion of the reported content for accountability.
-- status: 0 = open, 1 = resolved (action taken), 2 = dismissed
CREATE TABLE reports (
    id               BIGINT PRIMARY KEY,
    guild_id         BIGINT,
    channel_id       BIGINT      NOT NULL,
    message_id       BIGINT      NOT NULL,
    reporter_id      BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    reported_user_id BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    category         TEXT        NOT NULL,
    reason           TEXT        NOT NULL DEFAULT '',
    message_content  TEXT        NOT NULL,
    status           SMALLINT    NOT NULL DEFAULT 0,
    -- Escalated reports are visible to the server operators.
    escalated        BOOLEAN     NOT NULL DEFAULT false,
    resolution       TEXT,
    resolver_id      BIGINT      REFERENCES users (id) ON DELETE SET NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    resolved_at      TIMESTAMPTZ
);
CREATE INDEX reports_guild ON reports (guild_id, id DESC);
CREATE INDEX reports_escalated ON reports (escalated, status, id DESC);
CREATE INDEX reports_reporter ON reports (reporter_id, id DESC);
-- One open report per reporter and message.
CREATE UNIQUE INDEX reports_open_unique ON reports (reporter_id, message_id) WHERE status = 0;

-- Account suspension by server operators.
ALTER TABLE users ADD COLUMN suspended_at TIMESTAMPTZ;
ALTER TABLE users ADD COLUMN suspension_reason TEXT;
