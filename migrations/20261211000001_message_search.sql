-- Message search: substring matching (ILIKE) on plaintext message content
-- and attachment names, backed by trigram indexes. pg_trgm is a trusted
-- extension, so a database owner without superuser rights can install it.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE INDEX messages_content_trgm ON messages USING gin (content gin_trgm_ops)
    WHERE mls_kind IS NULL;
CREATE INDEX attachments_filename_trgm ON attachments USING gin (filename gin_trgm_ops)
    WHERE NOT encrypted AND message_id IS NOT NULL;
