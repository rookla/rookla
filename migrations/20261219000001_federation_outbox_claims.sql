-- Marks outbox rows a worker is sending right now, so a newer notification
-- with the same key is queued behind the in-flight one instead of racing it.
ALTER TABLE federation_outbox ADD COLUMN claimed_until TIMESTAMPTZ;
