import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';
import type { JsonObject } from '@mrl/ui';
import { readDraft, writeDraft } from './draft';
import { MachineStep, MethodStep, SettingsStep } from './steps';
import { RunCheck, StartRun, TrainingDraft, useTrainingDraft } from './TrainingDraft';

const get = vi.fn();
const post = vi.fn();
vi.mock('../../app/session', () => ({ mrl: () => ({ GET: get, POST: post }) }));
vi.mock('../../app/scopes', async (original) => ({
  ...(await original<typeof import('../../app/scopes')>()),
  useScopeTree: () => ({
    data: {
      orgs: [
        {
          id: 'org_a',
          name: 'Org',
          workspaces: [{ id: 'ws_a', name: 'Lab', projects: [{ id: 'test', name: 'Test' }] }],
        },
      ],
    },
  }),
}));
vi.mock('../../../../../packages/ui/src/forms/monaco-host', () => ({
  default: ({ value, onChange }: { value: string; onChange: (text: string) => void }) => (
    <textarea
      aria-label="YAML"
      value={value}
      onChange={(e) => {
        onChange(e.target.value);
      }}
    />
  ),
}));

const initial = {
  base_model_version_id: 'mv_one',
  dataset_version_ids: ['dsv_one'],
  algorithm_id: 'sft',
  config: { common: { engine: 'trl@1' } },
};
const schema = {
  presets: [
    { id: 'all', title: 'All weights', patch: { common: { update: { strategy: 'full' } } } },
  ],
  config_schema: {
    type: 'object',
    properties: {
      common: {
        type: 'object',
        properties: {
          update: {
            type: 'object',
            default: { strategy: 'lora' },
            properties: {
              strategy: {
                type: 'string',
                title: 'Strategy',
                enum: ['full', 'lora', 'qlora'],
                default: 'lora',
              },
            },
          },
        },
      },
    },
  },
};
beforeEach(() => {
  get.mockReset().mockImplementation((path: string) => {
    if (path.endsWith('/schema')) return schema;
    if (path.endsWith('/machines'))
      return {
        items: [
          { id: 'a', hostname: 'Apple' },
          { id: 'b', hostname: 'Nvidia' },
        ],
      };
    return { items: [] };
  });
  post.mockReset();
});

function show(children: ReactNode, draft: JsonObject = initial) {
  writeDraft(localStorage, 'test', draft);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrap = (step: ReactNode) => (
    <QueryClientProvider client={client}>
      <TrainingDraft project="test">{step}</TrainingDraft>
    </QueryClientProvider>
  );
  const { rerender } = render(wrap(children));
  return (step: ReactNode) => {
    rerender(wrap(step));
  };
}
function Fields() {
  const props = { ...useTrainingDraft(), level: 'beginner' as const };
  return (
    <>
      <MachineStep {...props} />
      <MethodStep {...props} />
      <SettingsStep {...props} />
    </>
  );
}

const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const change = (label: string, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
const success = { ok: true, issues: [], resolved_config: { common: { seed: 1 } } };

it.each([true, false])(
  'requires the latest check to succeed across steps (guided=%s)',
  async (guided) => {
    let fail!: (error: Error) => void;
    const pending = new Promise<never>((_, reject) => {
      fail = reject;
    });
    post.mockResolvedValueOnce(success).mockReturnValueOnce(pending).mockResolvedValueOnce(success);
    const view = show(<RunCheck />);
    await waitFor(() => {
      expect(
        screen.getByRole<HTMLButtonElement>('button', { name: 'Check settings' }).disabled,
      ).toBe(false);
    });
    click('Check settings');
    await screen.findByText('These settings can start.');
    click('Check settings');
    await screen.findByText(/Checking training/);
    expect(screen.queryByText('These settings can start.')).toBeNull();
    const review = <StartRun guided={guided} />;
    view(review);
    const disabled = () =>
      screen.getByRole<HTMLButtonElement>('button', { name: 'Start training' }).disabled;
    expect(disabled()).toBe(true);
    await act(async () => {
      fail(new Error('Recheck failed'));
      await pending.catch(() => undefined);
    });
    expect(disabled()).toBe(true);
    view(<RunCheck />);
    await screen.findByText('Recheck failed');
    click('Check settings');
    view(review);
    await waitFor(() => {
      expect(disabled()).toBe(false);
    });
  },
);

it.each([
  ['apple', 'a', 'b'],
  ['nvidia', 'b', 'a'],
])(
  'drops the hidden %s constraint when moving machines or switching to CPU',
  async (vendor, from, to) => {
    const trainer = {
      role: 'trainer',
      replicas: 1,
      gpu: { vendor },
      gpu_count: 1,
      node_ids: [from],
    };
    const other = { role: 'rollout', gpu: { vendor } };
    show(<Fields />, { ...initial, resources: { roles: [other, trainer] } });
    await screen.findByRole('option', { name: /Nvidia/ });
    change('Machine', to);
    const saved = () => readDraft(localStorage, 'test');
    expect(saved()).toMatchObject({
      resources: { roles: [other, { node_ids: [to], gpu_count: 1 }] },
    });
    expect(saved()).not.toHaveProperty('resources.roles.1.gpu.vendor');
  },
);

it('uses the schema, preset and YAML strategy in the picker and submitted settings', async () => {
  post.mockImplementation((_path: string, { body }: { body: JsonObject }) => ({
    ...success,
    resolved_config: body.config,
  }));
  show(
    <>
      <Fields />
      <RunCheck />
      <StartRun />
    </>,
  );
  await screen.findByLabelText('Preset');
  const strategy = () => screen.getByLabelText<HTMLSelectElement>('How to update the model').value;
  expect(strategy()).toBe('lora');
  click('Check settings');
  await screen.findByText('These settings can start.');
  expect(post.mock.calls[0]?.[1]).toMatchObject({
    body: { config: { common: { update_strategy: 'lora', update: { strategy: 'lora' } } } },
  });
  change('Preset', 'all');
  expect(strategy()).toBe('full');
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start training' }).disabled).toBe(
    true,
  );
  click('Edit YAML');
  const editor = await screen.findByLabelText<HTMLTextAreaElement>('YAML');
  expect(editor.value).toContain('strategy: full');
  change('YAML', 'common:\n  update:\n    strategy: qlora');
  expect(strategy()).toBe('qlora');
  click('Check settings');
  await screen.findByText('These settings can start.');
  click('Start training');
  await waitFor(() => {
    expect(post).toHaveBeenCalledTimes(3);
  });
  for (const call of post.mock.calls.slice(1))
    expect(call[1]).toMatchObject({
      body: { config: { common: { update_strategy: 'qlora', update: { strategy: 'qlora' } } } },
    });
});

it('preserves legacy update_strategy in both editors and validation', async () => {
  show(
    <>
      <Fields />
      <RunCheck />
    </>,
    { ...initial, config: { common: { engine: 'trl@1', update_strategy: 'full' } } },
  );
  await screen.findByLabelText('Preset');
  expect(screen.getByLabelText<HTMLSelectElement>('How to update the model').value).toBe('full');
  click('Edit YAML');
  expect((await screen.findByLabelText<HTMLTextAreaElement>('YAML')).value).toContain(
    'strategy: full',
  );
  post.mockResolvedValueOnce(success);
  click('Check settings');
  await screen.findByText('These settings can start.');
  expect(post.mock.calls[0]?.[1]).toMatchObject({
    body: { config: { common: { update_strategy: 'full', update: { strategy: 'full' } } } },
  });
});

it.each([
  [1, 0],
  [0, 1],
])('clears stale hardware when changing GPU count from %i to %i', (before, after) => {
  show(<Fields />, {
    ...initial,
    resources: {
      roles: [
        {
          role: 'trainer',
          gpu_count: before,
          gpu: { vendor: 'apple', platform: 'apple_silicon', min_vram_bytes: 100 },
        },
      ],
    },
  });
  change('Number of graphics processors', String(after));
  const saved = readDraft(localStorage, 'test');
  expect(saved).toHaveProperty('resources.roles.0.gpu_count', after);
  expect(saved).toHaveProperty('resources.roles.0.gpu', {});
});

it("caps graphics processors at the method's own limit from /capabilities", async () => {
  get.mockImplementation((path: string) => {
    if (path.endsWith('/schema')) return schema;
    if (path.endsWith('/capabilities'))
      return { hardware: [], items: [{ ...item('sft', 'supervised', 'none'), max_gpus: 4 }] };
    return { items: [] };
  });
  show(<Fields />, initial);
  await waitFor(() => {
    expect(screen.getByLabelText('Number of graphics processors').getAttribute('max')).toBe('4');
  });
  expect(screen.getByText(/uses up to 4 on one machine/)).toBeTruthy();
});

it('does not revive a pending check after editing and reverting settings', async () => {
  let finish!: (answer: typeof success) => void;
  const pending = new Promise<typeof success>((resolve) => {
    finish = resolve;
  });
  post.mockReturnValueOnce(pending);
  show(
    <>
      <Fields />
      <RunCheck />
      <StartRun />
    </>,
    { ...initial, config: { common: { engine: 'trl@1', update: { strategy: 'lora' } } } },
  );
  click('Check settings');
  await screen.findByText(/Checking training/);
  change('How to update the model', 'full');
  change('How to update the model', 'lora');
  await act(async () => {
    finish(success);
    await pending;
  });
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start training' }).disabled).toBe(
    true,
  );
  expect(screen.queryByText('These settings can start.')).toBeNull();
});

it('keeps an implicit strategy blocked when its schema fails to load', async () => {
  let failed = false;
  get.mockImplementation((path: string) => {
    if (!path.endsWith('/schema')) return { items: [] };
    if (failed) return schema;
    failed = true;
    throw new Error('Schema unavailable');
  });
  show(<RunCheck />);
  await screen.findByText('Schema unavailable');
  const check = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Check settings' });
  expect(check().disabled).toBe(true);
  click('Retry loading settings');
  await waitFor(() => {
    expect(check().disabled).toBe(false);
  });
});

const item = (algorithm: string, family: string, reward: string, problem?: string) => ({
  engine: 'trl',
  version: '1',
  algorithm,
  display_name: algorithm.toUpperCase() + ' method',
  maturity: 'stable',
  runnable: !problem,
  update_strategies: ['full'],
  precision: [],
  enabled_hardware: ['cpu'],
  problems: problem
    ? [
        problem === 'MRL-CAP-245'
          ? { code: problem, message: 'No machine is online.', hint: 'Connect one.' }
          : { code: problem, message: 'Model too old.', hint: 'Pick another.' },
      ]
    : [],
  family,
  requires: { dataset_schemas: ['x.v1'], reward, reference: 'none', teacher: 'none' },
});

it('keeps a method selectable when only the hardware is missing, with the note', async () => {
  get.mockImplementation((path: string) => {
    if (path.endsWith('/schema')) return schema;
    if (path.endsWith('/capabilities'))
      return { hardware: [], items: [item('sft', 'supervised', 'none', 'MRL-CAP-245')] };
    return { items: [] };
  });
  function Picker() {
    return <MethodStep {...useTrainingDraft()} level="beginner" />;
  }
  show(<Picker />, initial);
  const sft = await screen.findByRole<HTMLInputElement>('radio', { name: /SFT method/ });
  expect(sft.disabled).toBe(false);
  screen.getByText(/No machine is online\. Connect one\./);
});

it('groups methods from /capabilities by family, disables them with the reason, and picks the reward step from requires', async () => {
  get.mockImplementation((path: string) => {
    if (path.endsWith('/schema')) return schema;
    if (path.endsWith('/capabilities'))
      return {
        hardware: ['cpu'],
        items: [
          item('sft', 'supervised', 'none'),
          item('new_rl', 'rl', 'required'),
          item('dpo', 'preference', 'none', 'MRL-CAP-244'),
        ],
      };
    return { items: [] };
  });
  const { wizardSteps } = await import('./wizard-steps.registry');
  const signals = wizardSteps.find((s) => s.id === 'signals');
  function Probe() {
    const { draft, method } = useTrainingDraft();
    return <p>signals step: {String(signals?.appliesTo?.(draft, method))}</p>;
  }
  function Picker() {
    const props = { ...useTrainingDraft(), level: 'beginner' as const };
    return (
      <>
        <MethodStep {...props} />
        <Probe />
      </>
    );
  }
  show(<Picker />, { ...initial, reward_version_id: 'rwdv_a' });
  expect((await screen.findByRole('group', { name: 'Supervised' })).textContent).toContain(
    'SFT method',
  );
  screen.getByRole('group', { name: 'Reinforcement learning' });
  expect(screen.getByRole<HTMLInputElement>('radio', { name: /DPO method/ }).disabled).toBe(true);
  screen.getByText(/Model too old\. Pick another\./);
  expect(screen.getByText(/signals step:/).textContent).toBe('signals step: false');
  fireEvent.click(await screen.findByRole('radio', { name: /NEW_RL method/ }));
  expect(readDraft(localStorage, 'test')).toMatchObject({
    algorithm_id: 'new_rl',
    config: { common: { engine: 'trl@1' } },
  });
  await screen.findByText('signals step: true');
  fireEvent.click(screen.getByRole('radio', { name: /SFT method/ }));
  expect(readDraft(localStorage, 'test')).not.toHaveProperty('reward_version_id');
});

it.each([false, true])(
  'lists experimental methods and engines only when the workspace allows them (on=%s)',
  async (on) => {
    const experimental = (algorithm: string, engine = 'trl') => ({
      ...item(algorithm, 'preference', 'none'),
      engine,
      maturity: 'experimental',
    });
    get.mockImplementation((path: string) => {
      if (path.endsWith('/schema')) return schema;
      if (path.endsWith('/settings'))
        return { etag: 'e', experimental_methods: on ? ['ws_a'] : false };
      if (path.endsWith('/capabilities'))
        return {
          hardware: ['cpu'],
          items: [
            item('sft', 'supervised', 'none'),
            experimental('orpo'),
            item('dpo', 'preference', 'none'),
            experimental('dpo', 'ref'),
          ],
        };
      return { items: [] };
    });
    function Picker() {
      return <MethodStep {...useTrainingDraft()} level="beginner" />;
    }
    show(<Picker />, { ...initial, algorithm_id: 'dpo' });
    await screen.findByRole('radio', { name: /SFT method/ });
    await waitFor(() => {
      expect(!!screen.queryByRole('radio', { name: /ORPO method/ })).toBe(on);
    });
    if (on) screen.getByRole('radio', { name: /^ORPO method\s*Experimental$/ });
    const engines = screen.queryAllByRole('option').map((o) => o.textContent);
    expect(engines.filter((e) => e.startsWith('ref'))).toEqual(on ? ['ref 1 (experimental)'] : []);
  },
);
