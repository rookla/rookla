-- A DM with a user of another server exists here before that server is
-- told, so its link never points to a missing channel. false = not (known
-- to be) told yet: opening the DM again repeats the notification.
ALTER TABLE dm_pairs ADD COLUMN announced BOOLEAN NOT NULL DEFAULT true;
