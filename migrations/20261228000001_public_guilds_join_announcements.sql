-- Public guilds: listed in the server's directory, where every user of
-- the server can join them without an invite.
ALTER TABLE guilds ADD COLUMN public BOOLEAN NOT NULL DEFAULT false;
CREATE INDEX guilds_public ON guilds (id) WHERE public;

-- Text channel where the server announces new members (NULL: off).
ALTER TABLE guilds ADD COLUMN system_channel_id BIGINT REFERENCES channels (id) ON DELETE SET NULL;

-- 0 = written by a user, 1 = member join notice (content empty).
ALTER TABLE messages ADD COLUMN kind SMALLINT NOT NULL DEFAULT 0;
-- Rejoining within a day isn't announced again: finds earlier notices.
CREATE INDEX messages_member_join ON messages (author_id, channel_id) WHERE kind = 1;
