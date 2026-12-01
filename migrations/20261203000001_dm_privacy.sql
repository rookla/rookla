-- DM privacy and blocking.

-- Who may open a new DM with a local user: 0 = everyone,
-- 1 = users sharing a guild (default), 2 = nobody.
ALTER TABLE users ADD COLUMN dm_policy SMALLINT NOT NULL DEFAULT 1;

-- Users blocked by a local user, by global handle (blocked users can live
-- on any server). Stored at the blocker's home server.
CREATE TABLE user_blocks (
    user_id        BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    blocked_handle TEXT        NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, blocked_handle)
);

-- Set on the hosting server when this participant blocked the other one.
-- Nobody can send messages in a DM while any participant blocks.
ALTER TABLE dm_participants ADD COLUMN blocked BOOLEAN NOT NULL DEFAULT false;
