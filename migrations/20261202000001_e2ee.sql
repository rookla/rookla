-- Milestone M5: end-to-end encryption (MLS) for DMs.

-- Devices of local users. This server certifies each device's MLS
-- signature key (see opencom_proto::e2ee::DeviceCertificate).
CREATE TABLE devices (
    id            BIGINT PRIMARY KEY,
    user_id       BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name          TEXT        NOT NULL,
    signature_key TEXT        NOT NULL UNIQUE,
    -- DeviceCertificate as JSON text, exactly as issued.
    certificate   TEXT        NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX devices_user ON devices (user_id);

-- Unclaimed MLS key packages. One-time packages are deleted when claimed;
-- the single last-resort package per device is handed out repeatedly.
CREATE TABLE key_packages (
    id          BIGSERIAL PRIMARY KEY,
    device_id   BIGINT  NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    data        TEXT    NOT NULL,
    last_resort BOOLEAN NOT NULL DEFAULT false
);
CREATE INDEX key_packages_device ON key_packages (device_id, last_resort, id);
CREATE UNIQUE INDEX key_packages_one_last_resort ON key_packages (device_id) WHERE last_resort;

-- Encrypted channels accept only MLS messages. Switching on is one-way.
ALTER TABLE channels ADD COLUMN encrypted BOOLEAN NOT NULL DEFAULT false;

-- Delivery-service state of a channel's MLS group. The row is locked while
-- a message is stored so message ids follow the order of epochs.
CREATE TABLE mls_groups (
    channel_id BIGINT PRIMARY KEY REFERENCES channels (id) ON DELETE CASCADE,
    epoch      BIGINT      NOT NULL,
    group_info TEXT        NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- MLS messages are stored as messages with empty content.
-- mls_kind: 1 = application message, 2 = commit.
ALTER TABLE messages ADD COLUMN mls_kind SMALLINT;
ALTER TABLE messages ADD COLUMN mls_data TEXT;
ALTER TABLE messages ADD COLUMN mls_epoch BIGINT;
-- Device id (on the author's home server) that sent the message.
ALTER TABLE messages ADD COLUMN sender_device BIGINT;
ALTER TABLE messages ADD CONSTRAINT messages_mls_shape CHECK (
    (mls_kind IS NULL AND mls_data IS NULL AND mls_epoch IS NULL)
    OR (mls_kind IN (1, 2) AND mls_data IS NOT NULL AND mls_epoch IS NOT NULL
        AND sender_device IS NOT NULL AND content = '')
);

-- Welcomes waiting for devices (local or remote users' devices).
CREATE TABLE mls_welcomes (
    id                BIGINT PRIMARY KEY,
    channel_id        BIGINT      NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    user_id           BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    device_id         BIGINT      NOT NULL,
    commit_message_id BIGINT      NOT NULL,
    data              TEXT        NOT NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX mls_welcomes_user ON mls_welcomes (user_id, id);

-- Key backup of local users: decrypted history sealed with a key only the
-- user's devices know.
CREATE TABLE key_backups (
    user_id    BIGINT PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    version    BIGINT      NOT NULL,
    key_check  TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE backup_entries (
    user_id    BIGINT NOT NULL REFERENCES key_backups (user_id) ON DELETE CASCADE,
    server     TEXT   NOT NULL,
    channel_id BIGINT NOT NULL,
    message_id BIGINT NOT NULL,
    data       TEXT   NOT NULL,
    PRIMARY KEY (user_id, server, channel_id, message_id)
);

-- Reports on encrypted messages carry content supplied by the reporter,
-- which the server cannot verify.
ALTER TABLE reports ADD COLUMN content_unverified BOOLEAN NOT NULL DEFAULT false;
