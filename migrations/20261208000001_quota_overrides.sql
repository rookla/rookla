-- Per-user storage quota set by an operator: NULL = the server default
-- (ROOKLA_UPLOAD_QUOTA_MB), -1 = no limit, otherwise bytes.
ALTER TABLE users ADD COLUMN storage_quota BIGINT;

-- Listing a user's own files, newest first.
CREATE INDEX attachments_uploader_id ON attachments (uploader_id, id DESC) WHERE NOT deleted;
DROP INDEX attachments_uploader_live;
