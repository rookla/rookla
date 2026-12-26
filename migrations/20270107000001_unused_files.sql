-- Files of deleted accounts and guilds, and others whose deletion failed:
-- the cleanup task deletes them until the storage confirms it.
CREATE TABLE unused_files (
    key       TEXT        PRIMARY KEY,
    queued_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- Rows that only exist for a message that is gone.
CREATE INDEX attachments_leftover ON attachments (id) WHERE purged AND message_id IS NULL;
