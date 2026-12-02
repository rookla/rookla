-- When a key package was uploaded: old packages are no longer handed out
-- (see limits::KEY_PACKAGE_MAX_AGE_DAYS) and clients rotate them.
ALTER TABLE key_packages ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
