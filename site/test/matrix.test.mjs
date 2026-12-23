import { test } from 'node:test';
import assert from 'node:assert/strict';
import { hardware, matrix } from '../src/catalog.mjs';

test('the hardware section reads the generated support matrix', () => {
  assert.ok(matrix.length > 0);
  for (const row of matrix) assert.ok(row.name && row.verified.length + row.estimated.length > 0);
});

test('cells group by hardware, keep any engine name and verify only until they expire', () => {
  const cell = { version: '1.0.0', algorithm: 'sft', hardware: 'nvidia', label: 'Estimated' };
  const run = 'https://github.com/01fe25bec239-collab/masterrl/actions/runs/1';
  const rows = hardware(
    [
      { ...cell, engine: 'any-new-engine' },
      { ...cell, engine: 'trl', label: 'Verified', run, expires: '2030-01-01T00:00:00+00:00' },
      { ...cell, engine: 'old', label: 'Verified', run, expires: '2020-01-01T00:00:00+00:00' },
      { ...cell, engine: 'trl', hardware: 'tpu' },
    ],
    Date.parse('2026-12-23'),
  );
  assert.deepEqual(rows, [
    {
      name: 'NVIDIA GPU',
      verified: [{ name: 'trl 1.0.0 · sft', run }],
      estimated: ['any-new-engine 1.0.0 (sft)', 'old 1.0.0 (sft)'],
    },
    { name: 'tpu', verified: [], estimated: ['trl 1.0.0 (sft)'] },
  ]);
  assert.throws(() => hardware({ hardware: [] }), /support-matrix/);
  assert.throws(() => hardware([{ ...cell }]), /engine/);
});
