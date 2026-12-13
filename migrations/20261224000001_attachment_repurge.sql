-- 20261223000001 marked every row deleted before then as purged. A worker
-- that stopped between marking a row deleted and removing its blobs left
-- files the cleanup would then skip for good: let it remove the blobs of
-- all deleted rows once more (deleting a missing blob succeeds).
UPDATE attachments SET purged = false WHERE deleted;
