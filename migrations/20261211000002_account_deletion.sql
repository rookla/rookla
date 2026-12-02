-- Self-service account deletion. Deleted accounts stay as anonymous
-- tombstones (also marked suspended) so the username is never reused.
ALTER TABLE users ADD COLUMN deleted_at TIMESTAMPTZ;
