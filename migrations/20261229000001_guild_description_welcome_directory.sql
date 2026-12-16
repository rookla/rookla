-- Short description shown in the directory of public guilds.
ALTER TABLE guilds ADD COLUMN description TEXT;
-- Custom join notice; `{user}` stands for the new member. NULL: the
-- client's default text. Copied into each notice when it's posted.
ALTER TABLE guilds ADD COLUMN welcome_message TEXT;

-- Operators can turn the directory of public guilds off.
ALTER TABLE server_settings ADD COLUMN public_directory BOOLEAN NOT NULL DEFAULT true;

-- Join announcements on for guilds that existed before they did: in
-- #general, else the first unencrypted text channel. Skips guilds whose
-- settings were saved since (their choice stands).
UPDATE guilds g SET system_channel_id = (
    SELECT c.id FROM channels c
    WHERE c.guild_id = g.id AND c.kind = 0 AND NOT c.encrypted
    ORDER BY (c.name = 'general') DESC, c.position, c.id
    LIMIT 1
)
WHERE g.system_channel_id IS NULL
  AND NOT EXISTS (SELECT 1 FROM audit_log a
                  WHERE a.guild_id = g.id AND a.action = 'guild_update'
                    AND a.details LIKE '%"system_channel"%');
