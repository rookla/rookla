-- Voice channels (kind 2), voice permissions and connected-user tracking.

ALTER TABLE channels DROP CONSTRAINT channels_kind_shape;
ALTER TABLE channels ADD CONSTRAINT channels_kind_shape CHECK (
    (kind IN (0, 2) AND guild_id IS NOT NULL AND name IS NOT NULL)
    OR (kind = 1 AND guild_id IS NULL)
);

-- Existing @everyone roles get CONNECT | SPEAK | VIDEO, like new guilds.
UPDATE roles SET permissions = permissions | 7168 WHERE id = guild_id;

-- Who is connected to which voice channel, maintained from LiveKit
-- webhooks. No foreign keys on purpose: when a channel or guild is deleted
-- the rows must survive until the participants were removed from LiveKit.
CREATE TABLE voice_states (
    channel_id      BIGINT      NOT NULL,
    user_id         BIGINT      NOT NULL,
    guild_id        BIGINT      NOT NULL,
    -- LiveKit participant sid; a reconnect replaces it, so a late
    -- "participant_left" for the old connection is ignored.
    participant_sid TEXT        NOT NULL,
    joined_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (channel_id, user_id)
);
CREATE INDEX voice_states_guild ON voice_states (guild_id);
CREATE INDEX voice_states_user ON voice_states (user_id);

-- Server mutes are guild-wide and survive leaving and rejoining.
CREATE TABLE voice_mutes (
    guild_id   BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    user_id    BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);
