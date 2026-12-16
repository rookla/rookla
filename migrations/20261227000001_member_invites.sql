-- Members may invite people while registration is invite-only, if the
-- operators allow it. Who brought whom is kept, so operators can see the
-- invite tree and suspend a whole branch.

-- The account whose invite created this one (NULL: registered openly,
-- with an invite of the server app or command line, or before this).
ALTER TABLE users ADD COLUMN invited_by BIGINT REFERENCES users (id) ON DELETE SET NULL;
CREATE INDEX users_invited_by ON users (invited_by) WHERE invited_by IS NOT NULL;

-- Invites created by a member (not an operator). They only work while
-- member invites are on and their creator isn't suspended.
ALTER TABLE registration_invites ADD COLUMN by_member BOOLEAN NOT NULL DEFAULT false;

-- Server-wide settings operators change at runtime (a single row).
CREATE TABLE server_settings (
    id                   BOOLEAN PRIMARY KEY DEFAULT true CHECK (id),
    member_invites       BOOLEAN NOT NULL DEFAULT false,
    -- Open (unused, unexpired) invites a member may have at once.
    member_invite_limit  INTEGER NOT NULL DEFAULT 3
);
INSERT INTO server_settings DEFAULT VALUES;
