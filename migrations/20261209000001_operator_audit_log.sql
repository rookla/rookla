-- What server operators did (suspensions, guild deletions, quotas,
-- escalated reports). Kept separately from the per-guild audit log because
-- deleted guilds take their log with them.
CREATE TABLE operator_audit_log (
    id         BIGINT PRIMARY KEY,
    actor_id   BIGINT      REFERENCES users (id) ON DELETE SET NULL,
    action     TEXT        NOT NULL,
    target_id  BIGINT,
    details    TEXT        NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
