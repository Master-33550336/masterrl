-- Gap GB-4: each file's entity tag when the last full re-hash read it, so "already verified
-- and unchanged" is a size and tag check (no bytes read on the request path).
ALTER TABLE checkpoint_files ADD COLUMN verified_etag text NULL;
