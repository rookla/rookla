-- @everyone/@here/role mentions, encrypted edit markers and notification
-- settings.

-- Anyone may mention a mentionable role; other roles need MENTION_EVERYONE.
ALTER TABLE roles ADD COLUMN mentionable BOOLEAN NOT NULL DEFAULT false;

-- Effective mentions of a plaintext message (only set if the author was
-- allowed to make them).
ALTER TABLE messages ADD COLUMN mention_everyone BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE messages ADD COLUMN mention_here BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE messages ADD COLUMN mention_roles BIGINT[] NOT NULL DEFAULT '{}';

-- Encrypted messages that only edit an earlier message (as declared by the
-- sender); they don't make a channel unread.
ALTER TABLE messages ADD COLUMN mls_edit BOOLEAN NOT NULL DEFAULT false;

-- Per-user notification settings for a guild or a channel (incl. DMs),
-- stored on the server hosting it. `level`: NULL = inherit/default,
-- 0 = all messages, 1 = only mentions, 2 = nothing.
CREATE TABLE notification_settings (
    user_id   BIGINT   NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    target_id BIGINT   NOT NULL,
    level     SMALLINT,
    muted     BOOLEAN  NOT NULL DEFAULT false,
    PRIMARY KEY (user_id, target_id)
);
