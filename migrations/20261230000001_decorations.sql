-- Decorations: avatar frames, nameplates (background of a user's row) and
-- profile banners. Files are content-addressed (`decorations/<hash>`) and
-- shared by everyone who wears them.

-- What a user wears: image hashes, like avatar_hash. For users of other
-- servers the copy their home server announced (no banner: it is part of
-- the profile, which is fetched on demand).
ALTER TABLE users
    ADD COLUMN frame_hash     TEXT,
    ADD COLUMN nameplate_hash TEXT,
    ADD COLUMN banner_hash    TEXT;
CREATE INDEX users_frame ON users (frame_hash) WHERE frame_hash IS NOT NULL;
CREATE INDEX users_nameplate ON users (nameplate_hash) WHERE nameplate_hash IS NOT NULL;
CREATE INDEX users_banner ON users (banner_hash) WHERE banner_hash IS NOT NULL;

CREATE TABLE decorations (
    id          BIGINT PRIMARY KEY,
    -- NULL: ships with the server (`builtin` is its stable name then).
    creator_id  BIGINT REFERENCES users (id) ON DELETE CASCADE,
    builtin     TEXT UNIQUE,
    kind        TEXT        NOT NULL CHECK (kind IN ('frame', 'nameplate', 'banner')),
    name        TEXT        NOT NULL,
    hash        TEXT        NOT NULL,
    -- private: only its creator can put it on; published: in the gallery.
    status      TEXT        NOT NULL DEFAULT 'private'
                CHECK (status IN ('private', 'pending', 'published', 'rejected')),
    review_note TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX decorations_creator ON decorations (creator_id);
CREATE INDEX decorations_hash ON decorations (hash);
CREATE INDEX decorations_status ON decorations (status, id);

-- Built-in decorations that were added once, so one that reviewers removed
-- doesn't come back with the next start.
CREATE TABLE decoration_seeds (
    builtin TEXT PRIMARY KEY
);

-- Users who, besides the operators, review decorations.
CREATE TABLE decoration_reviewers (
    user_id  BIGINT PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    added_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE decoration_reports (
    hash        TEXT        NOT NULL,
    reporter_id BIGINT      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    reason      TEXT        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (hash, reporter_id)
);
