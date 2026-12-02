-- Franking tags of encrypted messages (base64url HMAC-SHA256), see PROTOCOL "Message franking".
ALTER TABLE messages ADD COLUMN franking_tag TEXT;
