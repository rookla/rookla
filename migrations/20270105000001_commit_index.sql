-- Finding the commit of an epoch, and listing a channel's commits.
CREATE INDEX messages_commits ON messages (channel_id, mls_epoch) WHERE mls_kind = 2;
