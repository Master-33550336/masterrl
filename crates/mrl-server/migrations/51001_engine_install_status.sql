-- Architecture fix (C-3/B-2): one status source for an installed adapter version.
-- Its lifecycle is engine_versions.status (Doc 20 item 9), registered at PENDING_APPROVAL
-- when the signed bundle is installed and changed only through the domain machine with
-- engine_version.* events. engine_installs keeps only the signed bundle; the machines where
-- its runtime passed stay in engine_install_probes, not in the version's immutable schemas.
--
-- Installs from before this change that never reached the registry (no engine_versions row)
-- were never usable; they are removed, and installing the same signed bundle again
-- registers it. Pre-1.0: no released server wrote these rows.
DELETE FROM engine_install_probes p
 WHERE NOT EXISTS (SELECT 1 FROM engine_versions v WHERE v.id = p.install_id);
DELETE FROM engine_installs i
 WHERE NOT EXISTS (SELECT 1 FROM engine_versions v WHERE v.id = i.id);
UPDATE engine_versions SET schemas = schemas - '__mrl_nodes' WHERE schemas ? '__mrl_nodes';
ALTER TABLE engine_installs
  DROP COLUMN status,
  DROP COLUMN approved_by,
  ADD CONSTRAINT engine_installs_version FOREIGN KEY (id) REFERENCES engine_versions(id);

-- The P47 engine was renamed to mrl-rl-reference (ADR-029). The agent no longer ships a
-- `verl` runtime, so hide the old first-party row from lists, probes and engine choice.
-- Rows stay for the history and foreign keys of earlier runs.
UPDATE training_engines SET listed = false WHERE name = 'verl' AND origin = 'first_party';
