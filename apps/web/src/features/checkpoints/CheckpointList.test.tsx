import { QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { http, HttpResponse } from 'msw';
import { expect, it } from 'vitest';
import { createQueryClient } from '../../lib/api';
import { server } from '../../mocks/test-setup';
import { CheckpointList } from './CheckpointList';

const checkpoint = {
  id: 'ckpt_a',
  run_id: 'run_a',
  attempt_id: 'att_a',
  attempt_epoch: 1,
  step: 40,
  kind: 'full_resume',
  layout: 'hf-trainer-v1',
  is_final: true,
  state: 'COMMITTED',
  verification_level: 'manifest_head',
  metrics: {},
  created_at: '2026-12-24T00:00:00Z',
};

it('promotes a checkpoint into the model the user names (GB-7)', async () => {
  const bodies: unknown[] = [];
  server.use(
    http.get('*/runs/run_a/checkpoints', () => HttpResponse.json({ items: [checkpoint] })),
    http.post('*/checkpoints/:action', async ({ request }) => {
      bodies.push(await request.json());
      return HttpResponse.json({ id: 'mv_new' }, { status: 202 });
    }),
  );
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={createQueryClient()}>
      <CheckpointList runId="run_a" />
    </QueryClientProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'Promote to Model Registry' }));
  const dialog = await screen.findByRole('dialog', { name: 'Promote to Model Registry' });
  await user.type(within(dialog).getByLabelText('Model name'), 'assistant');
  await user.click(within(dialog).getByRole('button', { name: 'Promote' }));
  expect(await screen.findByRole('link', { name: 'Open model version' })).toBeDefined();
  expect(bodies).toEqual([{ name: 'assistant' }]);

  // Empty: the server's default, the model named after the run.
  await user.click(screen.getByRole('button', { name: 'Promote to Model Registry' }));
  await user.click(
    within(await screen.findByRole('dialog')).getByRole('button', { name: 'Promote' }),
  );
  await waitFor(() => {
    expect(bodies).toEqual([{ name: 'assistant' }, {}]);
  });
});

it('says when a large checkpoint is still being checked in the background (GB-4)', async () => {
  server.use(
    http.get('*/runs/run_a/checkpoints', () => HttpResponse.json({ items: [checkpoint] })),
    http.post('*/checkpoints/:action', () => HttpResponse.json(checkpoint, { status: 202 })),
  );
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={createQueryClient()}>
      <CheckpointList runId="run_a" />
    </QueryClientProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'Verify' }));
  expect(await screen.findByText(/Checking every file in the background/)).toBeDefined();
});
