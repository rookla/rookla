-- Deleted encrypted application messages, so clients that were offline
-- can drop their local plaintext copies (the server never had the
-- plaintext). Filled by a trigger, which covers every way messages are
-- deleted (author, moderators, bans, reports, account deletion). Messages
-- that go with their channel are not recorded. Old rows are purged.
CREATE TABLE message_tombstones (
    id         BIGSERIAL   PRIMARY KEY,
    channel_id BIGINT      NOT NULL,
    message_id BIGINT      NOT NULL,
    deleted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX message_tombstones_channel ON message_tombstones (channel_id, id);
CREATE INDEX message_tombstones_age ON message_tombstones (deleted_at);

CREATE FUNCTION record_message_tombstone() RETURNS trigger AS $$
BEGIN
    -- mls_kind 1 = application message.
    IF OLD.mls_kind = 1 AND EXISTS (SELECT 1 FROM channels WHERE id = OLD.channel_id) THEN
        INSERT INTO message_tombstones (channel_id, message_id) VALUES (OLD.channel_id, OLD.id);
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER messages_tombstone AFTER DELETE ON messages
    FOR EACH ROW EXECUTE FUNCTION record_message_tombstone();
