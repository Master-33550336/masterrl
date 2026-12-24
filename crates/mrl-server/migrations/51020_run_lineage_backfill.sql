-- Run lineage (Doc 08 §3.4): `run trained_on dsv|mv` for training runs and `run produced ckpt`
-- for committed checkpoints. New rows are written at submit and at the checkpoint commit;
-- this fills in runs and checkpoints made before that. The graph org is the run's org id
-- text (`org_` + Crockford base32), or `local` for the local tenant.
WITH r AS (
  SELECT r.id, r.kind, r.base_model_version_id, c.dataset_version_ids, g.org
  FROM runs r
  JOIN run_configs c ON c.run_id = r.id
  CROSS JOIN LATERAL (
    SELECT CASE WHEN r.org_id = '00000000-0000-0000-0000-000000000000' THEN 'local' ELSE 'org_' || (
      SELECT string_agg(substr('0123456789ABCDEFGHJKMNPQRSTVWXYZ',
                               substring(b FROM i * 5 + 1 FOR 5)::bit(5)::int + 1, 1), '' ORDER BY i)
      FROM (SELECT B'00' || ('x' || replace(r.org_id::text, '-', ''))::bit(128) AS b) s,
           generate_series(0, 25) i) END AS org
  ) g
  WHERE r.kind = 'TRAIN'
)
INSERT INTO lineage_edges (org_id, from_kind, from_id, relation, to_kind, to_id)
SELECT org, 'run', id, 'trained_on', 'dsv', d FROM r CROSS JOIN LATERAL unnest(dataset_version_ids) d
UNION ALL
SELECT org, 'run', id, 'trained_on', 'mv', base_model_version_id FROM r
 WHERE base_model_version_id IS NOT NULL
ON CONFLICT DO NOTHING;

INSERT INTO lineage_edges (org_id, from_kind, from_id, relation, to_kind, to_id)
SELECT CASE WHEN c.org_id = '00000000-0000-0000-0000-000000000000' THEN 'local' ELSE 'org_' || (
         SELECT string_agg(substr('0123456789ABCDEFGHJKMNPQRSTVWXYZ',
                                  substring(b FROM i * 5 + 1 FOR 5)::bit(5)::int + 1, 1), '' ORDER BY i)
         FROM (SELECT B'00' || ('x' || replace(c.org_id::text, '-', ''))::bit(128) AS b) s,
              generate_series(0, 25) i) END,
       'run', c.run_id, 'produced', 'ckpt', c.id
FROM checkpoints c
WHERE c.committed_at IS NOT NULL
ON CONFLICT DO NOTHING;
