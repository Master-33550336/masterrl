-- Model-version import states follow the Doc 09 §4 pattern: the row carries
-- `state_version`, bumped by every IMPORTING -> READY/INVALID step (with its outbox event).
ALTER TABLE model_versions ADD COLUMN state_version bigint NOT NULL DEFAULT 0;
