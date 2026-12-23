import { describe, it, expect } from 'vitest';
import type { Schemas } from '../../app/session';
import { wizardSteps } from '../training/wizard-steps.registry';
import { applyGuidedPlan, submission } from '../training/draft';
import { acceptsDataset } from './Signals';
import { chartPoints, groupSamples, metricLabel } from './charts';

describe('RL setup', () => {
  const takes = (reward: string) => ({
    requires: { reward, reference: 'none', teacher: 'none', dataset_schemas: [] },
  });
  it.each(['Advanced', 'Guided'])('removes a stale reward when %s changes to SFT', (flow) => {
    const draft = {
      algorithm_id: 'grpo',
      dataset_version_ids: ['dsv_a'],
      base_model_version_id: 'mv_a',
      reward_version_id: 'rwdv_old',
    };
    const sft = { algorithm_id: 'sft' };
    const next = flow === 'Guided' ? applyGuidedPlan(draft, sft, false) : { ...draft, ...sft };
    const method = flow === 'Guided' ? undefined : takes('none');
    expect(submission(next, '', method)?.algorithm_id).toBe('sft');
    expect(submission(next, '', method)).not.toHaveProperty('reward_version_id');
    expect(submission(draft, '', takes('required'))?.reward_version_id).toBe('rwdv_old');
    // A Guided plan that uses a reward names it, and it is kept.
    const plan = { algorithm_id: 'grpo', reward_version_id: 'rwdv_new' };
    expect(applyGuidedPlan(draft, plan, false).reward_version_id).toBe('rwdv_new');
  });
  it('checks the current ready dataset and published version without leaking step state', () => {
    const step = wizardSteps.find((s) => s.id === 'signals');
    if (!step?.validate || !step.appliesTo) throw new Error('Signals step missing');
    // Decided by what the method needs (from /capabilities), not by its id.
    expect(step.appliesTo({ algorithm_id: 'any' }, takes('required'))).toBe(true);
    expect(step.appliesTo({ algorithm_id: 'any' }, takes('optional'))).toBe(true);
    expect(step.appliesTo({ algorithm_id: 'grpo' }, takes('none'))).toBe(false);
    expect(step.appliesTo({ algorithm_id: 'grpo' })).toBe(false);
    const dataset = { id: 'dsv_a', state: 'READY', schema_id: 'rl.prompt.v1' };
    expect(acceptsDataset('dsv_a', dataset)).toBe(true);
    expect(acceptsDataset('dsv_a', { ...dataset, schema_id: 'sft.messages.v1' })).toBe(false);
    expect(acceptsDataset('dsv_a', { ...dataset, state: 'ARCHIVED' })).toBe(false);
    expect(acceptsDataset('dsv_b', dataset)).toBe(false);
    const draft = {
      algorithm_id: 'grpo',
      base_model_version_id: 'mv_a',
      dataset_version_ids: ['dsv_a'],
      reward_version_id: 'rwdv_a',
      guided: { signals: ['dsv_a', 'rwdv_a'] },
    };
    expect(step.validate(draft)).toBeNull();
    expect(step.validate({ ...draft, dataset_version_ids: ['dsv_b'] })).toBeTruthy();
    expect(step.validate({ ...draft, reward_version_id: null })).toBeTruthy();
    expect(submission(draft)).not.toHaveProperty('guided');
    expect(submission(draft)?.reward_version_id).toBe('rwdv_a');
  });

});
describe('RL measurements', () => {
  it('uses the last snapshot value per step and drops invalid points', () => {
    expect(
      chartPoints([
        { x: 4, value: 2, n: 1 },
        { x: 2, value: 0, n: 1 },
        { x: 4, value: 3, n: 2 },
        { x: 5, value: NaN, n: 1 },
      ]),
    ).toEqual([
      { x: 2, value: 0, n: 1 },
      { x: 4, value: 3, n: 2 },
    ]);
    expect(metricLabel('rl/reward/component/math.verify/mean')).toBe('Component · math.verify');
    expect(metricLabel('reward/component/format')).toBe('Component · format');
    expect(metricLabel('rl/reward/component/math.verify/weight_share')).toBeUndefined();
    expect(metricLabel('rl/clip_fraction')).toBe('Clip fraction');
  });
  it('deduplicates replays without mixing attempts, steps, policies or questions', () => {
    const sample = {
      step: 1,
      policy_version: 1,
      attempt_id: 'a',
      batch_id: 5,
      group_id: 'g',
      sample_id: 's',
      prompt: 'Q',
      reward_total: 0,
    } as Schemas['SampleView'];
    const groups = groupSamples([
      sample,
      sample,
      { ...sample, sample_id: 'two' },
      { ...sample, step: 2 },
      { ...sample, attempt_id: 'b' },
      { ...sample, policy_version: 2 },
      { ...sample, prompt: 'A' },
    ]);
    expect(groups.map((g) => g.rows.length)).toEqual([1, 2, 1, 1, 1]);
  });
});
