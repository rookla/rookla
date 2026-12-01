-- Signed S2S notifications that could not be delivered yet. A background
-- task retries them with backoff. Only the latest notification per
-- (destination, dedupe_key) is kept, e.g. the current block state of a DM.
CREATE TABLE federation_outbox (
    id              BIGINT PRIMARY KEY,
    destination     TEXT        NOT NULL,
    path            TEXT        NOT NULL,
    dedupe_key      TEXT        NOT NULL,
    -- The JSON request body.
    body            TEXT        NOT NULL,
    attempts        INT         NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (destination, dedupe_key)
);
CREATE INDEX federation_outbox_due ON federation_outbox (next_attempt_at);
