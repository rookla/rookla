-- Size of a user's key backup, for its quota (ROOKLA_BACKUP_QUOTA_MB). Kept
-- up to date by the endpoints that change entries, which lock this row; same
-- formula as BACKUP_ENTRY_SIZE in api/e2ee.rs.
ALTER TABLE key_backups ADD COLUMN bytes BIGINT NOT NULL DEFAULT 0;

UPDATE key_backups b SET bytes = s.bytes
FROM (
    SELECT user_id, sum(octet_length(data) + octet_length(server) + 100)::BIGINT AS bytes
    FROM backup_entries GROUP BY user_id
) s
WHERE s.user_id = b.user_id;
