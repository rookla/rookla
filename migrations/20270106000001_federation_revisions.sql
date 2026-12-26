-- The newest S2S notification applied, so one that arrives late (its sender
-- gave up waiting and sent a newer one) can't undo it.
ALTER TABLE users ADD COLUMN profile_revision BIGINT;
ALTER TABLE dm_participants ADD COLUMN blocked_revision BIGINT;
ALTER TABLE remote_dms ADD COLUMN name_revision BIGINT;
