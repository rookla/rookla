-- Closing a DM hides it from one participant's list until a new message
-- arrives or they open it again; the other participant keeps it.
ALTER TABLE dm_participants ADD COLUMN hidden BOOLEAN NOT NULL DEFAULT false;

-- Copies of users from other servers that are in no guild and no DM here
-- anymore: since when (set by the cleanup task), and when their sessions
-- and personal data were removed (the row stays when messages, bans,
-- reports or audit entries still refer to it).
ALTER TABLE users
    ADD COLUMN inactive_since TIMESTAMPTZ,
    ADD COLUMN pruned_at TIMESTAMPTZ;
CREATE INDEX users_remote_inactive ON users (inactive_since)
    WHERE home_server IS NOT NULL AND inactive_since IS NOT NULL;
