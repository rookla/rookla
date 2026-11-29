-- Per-channel permission overwrites for roles and members.
-- target_kind: 0 = role (the guild id means @everyone), 1 = member
CREATE TABLE channel_overwrites (
    channel_id  BIGINT   NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    target_id   BIGINT   NOT NULL,
    target_kind SMALLINT NOT NULL CHECK (target_kind IN (0, 1)),
    allow       BIGINT   NOT NULL DEFAULT 0,
    deny        BIGINT   NOT NULL DEFAULT 0,
    PRIMARY KEY (channel_id, target_id)
);
CREATE INDEX channel_overwrites_target ON channel_overwrites (target_id);
