-- Image dimensions and server-side thumbnails of attachments.
ALTER TABLE attachments
    ADD COLUMN width INTEGER,
    ADD COLUMN height INTEGER,
    ADD COLUMN thumbnail BOOLEAN NOT NULL DEFAULT false;

-- Storage quotas sum the live attachments of a user.
CREATE INDEX attachments_uploader_live ON attachments (uploader_id) WHERE NOT deleted;

-- Servers that know a local user (federated sessions, DMs), so profile
-- changes can be forwarded to them.
CREATE TABLE federation_peers (
    user_id BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    server TEXT NOT NULL,
    last_seen TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, server)
);
