-- Permission overwrites of channel categories. The channels of a category
-- inherit them: for each target, bits the channel's own overwrite doesn't
-- set come from the category. Same meaning of the columns as in
-- channel_overwrites.
CREATE TABLE category_overwrites (
    category_id BIGINT   NOT NULL REFERENCES channel_categories (id) ON DELETE CASCADE,
    target_id   BIGINT   NOT NULL,
    target_kind SMALLINT NOT NULL CHECK (target_kind IN (0, 1)),
    allow       BIGINT   NOT NULL DEFAULT 0,
    deny        BIGINT   NOT NULL DEFAULT 0,
    PRIMARY KEY (category_id, target_id)
);
CREATE INDEX category_overwrites_target ON category_overwrites (target_id);
