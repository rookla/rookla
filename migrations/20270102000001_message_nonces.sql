-- Nonces of recently sent messages, so a repeated request (its answer got
-- lost) returns the stored message instead of sending it twice.
CREATE TABLE message_nonces (
    author_id  BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel_id BIGINT      NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    nonce      TEXT        NOT NULL,
    message_id BIGINT      NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (author_id, channel_id, nonce)
);
CREATE INDEX message_nonces_created ON message_nonces (created_at);
