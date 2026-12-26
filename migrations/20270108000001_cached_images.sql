-- Avatars and decorations of other servers' users kept in the storage
-- (`imagecache/`), so that their total size can be limited.
CREATE TABLE cached_images (
    key     TEXT        PRIMARY KEY,
    size    BIGINT      NOT NULL,
    used_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX cached_images_used_at ON cached_images (used_at);
