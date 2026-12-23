-- D-5/F-4: built-in rewards run without a sandbox on macOS and native Windows machines
-- (ADR draft: no Linux VM in 1.0). The API marks a job that ran on such a machine.
CREATE FUNCTION job_dev_isolation(job uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
  SELECT EXISTS (
    SELECT 1 FROM job_attempts a
    JOIN attempt_placements p ON p.attempt_id = a.id
    JOIN compute_nodes n ON n.id = p.node_id
    WHERE a.job_id = job
      AND n.inventory->>'platform' IN ('PLATFORM_MACOS', 'PLATFORM_WINDOWS'))
$$;
