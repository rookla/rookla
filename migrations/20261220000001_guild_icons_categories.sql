-- Guild icons: hash of the image in storage (`guildicons/<guild>/<hash>`).
ALTER TABLE guilds ADD COLUMN icon_hash TEXT;

-- Channel categories: named groups that sort a guild's channels. Every
-- member sees them; channels the member can't see stay hidden.
CREATE TABLE channel_categories (
    id         BIGINT PRIMARY KEY,
    guild_id   BIGINT      NOT NULL REFERENCES guilds (id) ON DELETE CASCADE,
    name       TEXT        NOT NULL,
    position   INT         NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX channel_categories_guild ON channel_categories (guild_id);

-- Deleting a category leaves its channels uncategorized.
ALTER TABLE channels
    ADD COLUMN category_id BIGINT REFERENCES channel_categories (id) ON DELETE SET NULL;
CREATE INDEX channels_category ON channels (category_id) WHERE category_id IS NOT NULL;
