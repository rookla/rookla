-- MLS switched to the post-quantum hybrid ciphersuite
-- MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519. A group's ciphersuite is
-- fixed, so every encrypted channel starts a new group: clients drop their
-- old groups, the first device to open the channel creates the new one and
-- the others are welcomed or join externally. Old ciphertext stays in
-- `messages`; devices read it from their local copy or key backup.
-- Devices and their certificates stay valid (signatures are still Ed25519);
-- key packages of the old ciphersuite are useless and replaced by clients.
DELETE FROM mls_welcomes;
DELETE FROM mls_groups;
DELETE FROM key_packages;
