-- Whether clients should reconnect to this server after a fresh login
-- (the user has guilds or DMs there). Cleared by the client when it finds
-- nothing there; set again whenever the user opens a session there.
ALTER TABLE federation_peers ADD COLUMN reconnect BOOLEAN NOT NULL DEFAULT true;
