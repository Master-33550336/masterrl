-- Doc 20 item 12: an attempt lease lasts 120 s on static agent pools and 600 s on
-- cloud and temporary (ephemeral) pools. The column default can't read provider_kind,
-- so a pool created without a lease gets it from this trigger.
ALTER TABLE compute_pools ALTER COLUMN attempt_lease_ttl DROP DEFAULT;

CREATE FUNCTION compute_pools_lease_default() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.attempt_lease_ttl IS NULL THEN
        NEW.attempt_lease_ttl := CASE WHEN NEW.provider_kind IN ('cloud_vm', 'ephemeral')
            THEN interval '600 seconds' ELSE interval '120 seconds' END;
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER compute_pools_lease_default BEFORE INSERT ON compute_pools
    FOR EACH ROW EXECUTE FUNCTION compute_pools_lease_default();

-- Pools still on the old 90 s default move to the new one.
UPDATE compute_pools SET attempt_lease_ttl = CASE WHEN provider_kind IN ('cloud_vm', 'ephemeral')
    THEN interval '600 seconds' ELSE interval '120 seconds' END
 WHERE attempt_lease_ttl = interval '90 seconds';
