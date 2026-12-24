import { QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen } from '@testing-library/react';
import { http, HttpResponse } from 'msw';
import { expect, it } from 'vitest';
import { setPrefs } from '../../../app/prefs';
import { axeViolations } from '../../../app/session/test-render';
import { createQueryClient } from '../../../lib/api';
import { server } from '../../../mocks/test-setup';
import { Compare, Rounds, readPairs } from './ComparePage';

it('keeps ties and rejects missing rows or invalid values', () => {
  const form = new FormData();
  for (const name of ['human', 'judge', 'verifier', 'rm']) form.set(name, '1\n0');
  expect(readPairs(form)[1]).toEqual({ id: '2', human: 0, judge: 0, rm: 0, verifier: 0 });
  form.set('rm', '0');
  expect(() => readPairs(form)).toThrow(/same/);
  form.set('rm', 'NaN\n0');
  expect(() => readPairs(form)).toThrow(/number/);
});

it('shows confidence intervals and accessible scatter plots alongside round history', async () => {
  let sampled: unknown;
  server.use(
    http.post('*/projects/prj_lab/reward-agreement', () =>
      HttpResponse.json([
        {
          left: 'human',
          right: 'rm',
          agreement: 1,
          n: 2,
          lo: 1,
          hi: 1,
          spearman: null,
          scatter: [
            [1, 2],
            [0, 0],
          ],
        },
      ]),
    ),
    http.get('*/projects/prj_lab/feedback/rounds', () =>
      HttpResponse.json([{ run_id: 'run_a', checkpoint_id: 'ckpt_a', pairs: 2, task_id: 'fbt_a' }]),
    ),
    http.get('*/projects/prj_lab/runs', ({ request }) => {
      expect(new URL(request.url).searchParams.get('state')).toBe('PAUSED');
      return HttpResponse.json({ items: [{ id: 'run_a', name: 'Math tutor' }] });
    }),
    http.get('*/runs/run_a/checkpoints', () =>
      HttpResponse.json({
        items: [
          { id: 'ckpt_a', step: 40, state: 'COMMITTED', is_final: false },
          { id: 'ckpt_b', step: 50, state: 'WRITING', is_final: false },
        ],
      }),
    ),
    http.post('*/projects/prj_lab/feedback/rounds', async ({ request }) => {
      sampled = await request.json();
      return HttpResponse.json({ pairs: 2 });
    }),
  );
  setPrefs({ mode: 'advanced' });
  const { container, unmount } = render(
    <QueryClientProvider client={createQueryClient()}>
      <main>
        <h1>Reward agreement</h1>
        <Compare prj="prj_lab" />
        <Rounds prj="prj_lab" />
      </main>
    </QueryClientProvider>,
  );
  try {
    await screen.findByText(/Review 2 pairs/);
    for (const item of screen.getAllByRole('textbox').slice(0, 4))
      fireEvent.change(item, { target: { value: '1\n0' } });
    fireEvent.click(screen.getByRole('button', { name: 'Compare scores' }));
    await screen.findByText('100.0%');
    expect(screen.getByText('At least 3 pairs needed')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Show as table' }));
    expect(screen.getByRole('table', { name: /human and reward model as a table/ })).toBeTruthy();
    expect(await axeViolations(container)).toEqual([]);
    // Rounds pick a paused run and one of its saved checkpoints; there are no ID boxes.
    expect(screen.queryByLabelText(/ID$/)).toBeNull();
    fireEvent.change(await screen.findByLabelText('Paused run'), { target: { value: 'run_a' } });
    const checkpoint = screen.getByLabelText<HTMLSelectElement>('Checkpoint');
    await screen.findByRole('option', { name: 'Step 40' });
    expect(screen.queryByRole('option', { name: 'Step 50' })).toBeNull();
    fireEvent.change(checkpoint, { target: { value: 'ckpt_a' } });
    fireEvent.change(screen.getByLabelText('Instructions for reviewers'), {
      target: { value: 'Prefer accurate answers.' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Sample pairs' }));
    await screen.findByText('Sampled 2 pairs.');
    expect(sampled).toMatchObject({ run_id: 'run_a', checkpoint_id: 'ckpt_a' });
  } finally {
    unmount();
    setPrefs({ mode: 'beginner' });
  }
});
