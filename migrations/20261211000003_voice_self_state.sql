-- Client-reported voice state (mic off, sound off, camera, screen share),
-- shown to others outside the room.
ALTER TABLE voice_states
    ADD COLUMN self_mute   BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN self_deaf   BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN self_video  BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN self_stream BOOLEAN NOT NULL DEFAULT false;
