-- A welcome goes to many devices: keep it once per commit instead of once
-- per recipient.
CREATE TABLE mls_welcome_data (
    commit_message_id BIGINT PRIMARY KEY,
    channel_id        BIGINT NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    data              TEXT   NOT NULL
);

INSERT INTO mls_welcome_data (commit_message_id, channel_id, data)
SELECT DISTINCT ON (commit_message_id) commit_message_id, channel_id, data
FROM mls_welcomes
ORDER BY commit_message_id, id;

ALTER TABLE mls_welcomes DROP COLUMN data;
ALTER TABLE mls_welcomes ADD CONSTRAINT mls_welcomes_data
    FOREIGN KEY (commit_message_id) REFERENCES mls_welcome_data (commit_message_id) ON DELETE CASCADE;
CREATE INDEX mls_welcomes_commit ON mls_welcomes (commit_message_id);
