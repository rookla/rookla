-- Audio bitrate of a voice channel in kbps (NULL = the client default).
ALTER TABLE channels ADD COLUMN bitrate smallint
    CHECK (bitrate IS NULL OR bitrate BETWEEN 8 AND 128);
