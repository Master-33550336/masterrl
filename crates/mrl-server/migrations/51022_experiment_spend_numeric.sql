-- contract: pre-1.0 money column float to numeric(18,6), reviewed in #175 (Doc 09 §1).
-- Session spend is money, compared against provider spend (`numeric`): Doc 09 §1
-- `numeric(18,6)` instead of a float.
ALTER TABLE experiment_sessions ALTER COLUMN spend TYPE numeric(18,6) USING spend::numeric(18,6);
