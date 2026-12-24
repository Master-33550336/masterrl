-- Doc 06 §1.6: a judge's latest calibration against human gold labels is stored on its
-- version: {agreement, lo, hi, pairs, min_agreement, min_pairs, passed, dataset_version_id,
-- job_id, measured_at}. It is measured, not content, so a published version may get it.
ALTER TABLE reward_versions ADD COLUMN calibration jsonb NULL;
