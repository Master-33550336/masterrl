-- Doc 07 §3.3, §4.6: why a GPU is QUARANTINED (`{reason, at, ...}`): `lost` (the GPU failed or
-- fell off the bus; cleared when the machine restarts) or `memory_not_freed` (memory stayed in
-- use after an attempt ended; cleared once it is back near `baseline_bytes` and the GPU is free).
ALTER TABLE gpu_devices ADD COLUMN quarantine jsonb NULL;
