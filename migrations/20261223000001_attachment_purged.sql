-- `deleted` takes a file out of use at once; `purged` records that its blobs
-- are gone too. A deleted row whose blobs couldn't be removed yet stays
-- deleted (so it can never be sent) and the cleanup task retries it.
ALTER TABLE attachments ADD COLUMN purged BOOLEAN NOT NULL DEFAULT false;
UPDATE attachments SET purged = true WHERE deleted;
CREATE INDEX attachments_purge ON attachments (id) WHERE deleted AND NOT purged;
