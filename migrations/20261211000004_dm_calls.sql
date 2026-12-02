-- Calls in DMs: voice states without a guild.
ALTER TABLE voice_states ALTER COLUMN guild_id DROP NOT NULL;
