import { QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { http, HttpResponse } from 'msw';
import { expect, it } from 'vitest';
import { createQueryClient } from '../../lib/api';
import { server } from '../../mocks/test-setup';
import { Workspace } from './PlaygroundPage';

it('"Try your model" starts the base and trained models side by side', async () => {
  const started: unknown[] = [];
  server.use(
    http.get('*/projects/prj_a/playground', () =>
      HttpResponse.json({
        models: [
          { id: 'mv_base', label: 'Base · v1' },
          { id: 'ckpt_a', label: 'Tutor · step 40', run_id: 'run_a' },
        ],
        machines: [{ id: 'node_a', label: 'Laptop' }],
        engines: [{ id: 'hf-generate', label: 'Transformers' }],
        sessions: [],
        prompt_sets: [],
        team: false,
      }),
    ),
    http.get('*/runs/run_a', () =>
      HttpResponse.json({ id: 'run_a', base_model_version_id: 'mv_base' }),
    ),
    http.post('*/projects/prj_a/playground/sessions', async ({ request }) => {
      const body = (await request.json()) as { subject: string };
      started.push(body.subject);
      return HttpResponse.json({ id: 'sess_' + body.subject });
    }),
  );
  render(
    <QueryClientProvider client={createQueryClient()}>
      <Workspace prj="prj_a" runId="run_a" />
    </QueryClientProvider>,
  );
  fireEvent.click(await screen.findByRole('button', { name: 'Compare before and after' }));
  await waitFor(() => {
    expect(started).toEqual(['mv_base', 'ckpt_a']);
  });
});
