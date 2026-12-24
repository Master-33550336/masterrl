import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { writeDraft } from '../training/draft';
import { GuidedLink } from './GuidedLink';

const get = vi.fn();
const post = vi.fn();
vi.mock('../../app/session', () => ({ mrl: () => ({ GET: get, POST: post }) }));
vi.mock('../../app/scopes', () => ({
  useCurrentScope: () => ({ current: { project: { id: 'test' } } }),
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

it.each([false, true])(
  'shows GRPO plans on an experimental engine only when the workspace allows it (on=%s)',
  async (on) => {
    get.mockImplementation((path: string) => {
      if (path.endsWith('/settings'))
        return { etag: 'e', experimental_methods: on ? ['ws_a'] : false };
      if (path.endsWith('/capabilities'))
        return {
          hardware: ['cpu'],
          items: [
            { engine: 'trl', version: '1', algorithm: 'grpo', maturity: 'beta' },
            { engine: 'ref', version: '1', algorithm: 'grpo', maturity: 'experimental' },
          ],
        };
      return { items: [] };
    });
    const plan = { recipe_id: 'grpo-verifiable', verdict: 'fits', method: 'grpo', fix: '' };
    post.mockResolvedValue({
      plans: [
        { ...plan, machine: 'Stable box', engine: 'trl@1' },
        { ...plan, machine: 'Reference box', engine: 'ref@1' },
      ],
    });
    writeDraft(localStorage, 'test', {
      base_model_version_id: 'mv_one',
      dataset_version_ids: ['dsv_one'],
    });
    render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <GuidedLink project="test" version="rwdv_one" />
      </QueryClientProvider>,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Get better at checkable answers' }));
    expect((await screen.findByText(/Stable box/)).textContent).toBe('Stable box ');
    await waitFor(() => {
      expect(screen.queryByText(/Reference box/)?.textContent).toBe(
        on ? 'Reference box Experimental' : undefined,
      );
    });
  },
);
