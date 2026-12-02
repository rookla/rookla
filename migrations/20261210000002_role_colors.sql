-- Display colour of a role as 0xRRGGBB; 0 = no colour.
ALTER TABLE roles ADD COLUMN color INT NOT NULL DEFAULT 0;
