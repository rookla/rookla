-- The order a user gave their guilds, as "server|guild id". It covers the
-- guilds of all servers, so only the user's home server keeps it.
ALTER TABLE users ADD COLUMN guild_order TEXT[] NOT NULL DEFAULT '{}';
