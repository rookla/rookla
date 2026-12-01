-- Link previews fetched by this server for its users (cache). `preview`
-- is NULL when the page had no usable metadata or could not be fetched.
CREATE TABLE link_previews (
    url        TEXT        PRIMARY KEY,
    preview    JSONB,
    fetched_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX link_previews_fetched_at ON link_previews (fetched_at);
