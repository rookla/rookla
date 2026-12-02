-- Most users connected to a voice channel at once (NULL = no limit).
ALTER TABLE channels ADD COLUMN user_limit smallint
    CHECK (user_limit IS NULL OR user_limit BETWEEN 1 AND 99);
