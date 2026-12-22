-- When a member's join was last announced, so that deleting the notice or
-- moving the system channel doesn't allow another one right away.
CREATE TABLE join_notices (
    guild_id   BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    user_id    BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

INSERT INTO join_notices (guild_id, user_id, created_at)
SELECT c.guild_id, m.author_id, max(m.created_at)
FROM messages m JOIN channels c ON c.id = m.channel_id
WHERE m.kind = 1 AND c.guild_id IS NOT NULL AND m.created_at > now() - interval '1 day'
GROUP BY c.guild_id, m.author_id;
