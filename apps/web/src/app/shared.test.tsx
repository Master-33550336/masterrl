import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, it, vi } from 'vitest';
import { Project, projectSlug } from './shared';

const post = vi.fn();
const choose = vi.fn();
const scope = vi.hoisted(() => ({
  current: {} as { workspace?: { id: string }; project?: { id: string; name: string } },
}));
vi.mock('./session', () => ({ mrl: () => ({ POST: post }) }));
vi.mock('./scopes', () => ({
  useCurrentScope: () => ({
    current: scope.current,
    query: { isPending: false, isError: false },
    choose,
  }),
}));

function show() {
  const client = new QueryClient();
  return render(
    <QueryClientProvider client={client}>
      <Project>{(id) => <p>Opened {id}</p>}</Project>
    </QueryClientProvider>,
  );
}

it('offers a new project instead of a bare project ID box', async () => {
  const user = userEvent.setup();
  scope.current = { workspace: { id: 'ws_a' } };
  post.mockResolvedValue({ id: 'prj_new', name: 'My Chat Bot!' });
  show();
  expect(screen.getByText('No project yet')).toBeDefined();
  expect(screen.queryByLabelText('Project ID')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'New project' }));
  await user.type(screen.getByLabelText('Project name'), 'My Chat Bot!');
  await user.click(screen.getByRole('button', { name: 'Create project' }));
  await waitFor(() => {
    expect(choose).toHaveBeenCalledWith('project', 'prj_new');
  });
  expect(post).toHaveBeenCalledWith('/api/v1/workspaces/{ws}/projects', {
    path: { ws: 'ws_a' },
    body: { name: 'My Chat Bot!', slug: 'my-chat-bot' },
  });
});

it('opens the current project, or says who can add one when there is no workspace', () => {
  scope.current = { workspace: { id: 'ws_a' }, project: { id: 'prj_a', name: 'A' } };
  const { unmount } = show();
  expect(screen.getByText('Opened prj_a')).toBeDefined();
  unmount();
  scope.current = {};
  show();
  expect(screen.getByText(/Ask an admin/)).toBeDefined();
  expect(screen.queryByRole('button', { name: 'New project' })).toBeNull();
});

it('makes address-safe slugs', () => {
  expect(projectSlug('  Été -- Bot 2 ')).toBe('t-bot-2');
  expect(projectSlug('!!!')).toBe('project');
  expect(projectSlug('a'.repeat(70)).length).toBe(63);
});
