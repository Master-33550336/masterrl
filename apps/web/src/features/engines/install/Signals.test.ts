import { expect, it } from 'vitest';
import { readDraft, submission, writeDraft } from '../../training/draft';
import { wizardSteps } from '../../training/wizard-steps.registry';

it.each([
  ['ppo', 'required'],
  ['x-new.rl', 'optional'],
  ['sft', 'none'],
])('shows and submits the reward for a restored %s draft (reward %s)', (method, reward) => {
  const draft = {
    algorithm_id: method,
    base_model_version_id: 'mv_a',
    dataset_version_ids: ['dsv_a'],
    reward_version_id: 'rwdv_a',
    guided: { signals: ['dsv_a', 'rwdv_a'] },
  };
  const needs = { requires: { reward, reference: 'none', teacher: 'none', dataset_schemas: [] } };
  writeDraft(localStorage, method, draft);
  const restored = readDraft(localStorage, method);
  const step = wizardSteps.find((entry) => entry.id === 'signals');
  expect(step?.appliesTo?.(restored, needs)).toBe(reward !== 'none');
  expect(submission(restored, '', needs)?.reward_version_id).toBe(
    reward === 'none' ? undefined : 'rwdv_a',
  );
  expect(step?.validate?.(restored)).toBeNull();
});
