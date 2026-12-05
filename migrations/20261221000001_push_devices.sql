-- Mobile devices that receive push notifications (on the user's home
-- server only). A device belongs to the session (refresh token family) that
-- registered it: once that session ends (logout, password change,
-- suspension, expiry) the device gets no more pushes and is cleaned up.
CREATE TABLE push_devices (
    id         BIGINT      PRIMARY KEY,
    user_id    BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    session_id BIGINT      NOT NULL,
    -- 0 = FCM via the push gateway (endpoint = registration token),
    -- 1 = UnifiedPush (endpoint = distributor URL).
    kind       SMALLINT    NOT NULL,
    endpoint   TEXT        NOT NULL,
    -- RFC 8291 keys of the device: P-256 public key and auth secret.
    p256dh     BYTEA       NOT NULL,
    auth       BYTEA       NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- One owner per endpoint: a phone that switches accounts must not keep
    -- getting the previous account's notifications.
    UNIQUE (kind, endpoint)
);
CREATE INDEX push_devices_user ON push_devices (user_id);
CREATE INDEX push_devices_session ON push_devices (session_id);
