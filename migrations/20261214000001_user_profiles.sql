-- Self-written profile shown on user cards. Lives at the user's home server;
-- other servers fetch it on demand (signed `/s2s/profile/query`).
ALTER TABLE users
    ADD COLUMN bio text NOT NULL DEFAULT '',
    ADD COLUMN pronouns text NOT NULL DEFAULT '',
    ADD COLUMN accent_color text,
    ADD COLUMN banner_color text;
