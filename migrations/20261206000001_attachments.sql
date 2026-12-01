-- File attachments and avatars. Blobs live in the storage backend (local
-- disk or S3) under keys derived from the ids; rows hold the metadata.

CREATE TABLE attachments (
    id           BIGINT      PRIMARY KEY,
    -- No foreign keys: rows must outlive their channel or message until
    -- the cleanup task has removed the blob.
    channel_id   BIGINT      NOT NULL,
    uploader_id  BIGINT      NOT NULL,
    -- Set once the attachment is sent with a message; NULL again (via
    -- ON DELETE SET NULL) when that message is deleted.
    message_id   BIGINT      REFERENCES messages (id) ON DELETE SET NULL,
    -- An attachment is linked to at most one message, ever.
    linked       BOOLEAN     NOT NULL DEFAULT false,
    filename     TEXT        NOT NULL,
    size         BIGINT      NOT NULL,
    content_type TEXT        NOT NULL,
    -- Encrypted client-side (encrypted channels); the server sees ciphertext.
    encrypted    BOOLEAN     NOT NULL DEFAULT false,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ,
    -- The blob is gone (expired); the row stays so clients can say so.
    deleted      BOOLEAN     NOT NULL DEFAULT false
);
CREATE INDEX attachments_message ON attachments (message_id);
CREATE INDEX attachments_cleanup ON attachments (expires_at) WHERE NOT deleted;
CREATE INDEX attachments_unlinked ON attachments (created_at) WHERE message_id IS NULL;

-- Hash of the current avatar (local users: stored here; remote users: as
-- announced by their home server).
ALTER TABLE users ADD COLUMN avatar_hash TEXT;

-- New permission ATTACH_FILES (bit 16): granted to @everyone of existing
-- guilds, like new guilds get it by default.
UPDATE roles SET permissions = permissions | 65536 WHERE id = guild_id;
