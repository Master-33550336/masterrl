import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen } from '@testing-library/react';
import type { ReactNode } from 'react';
import { expect, it, vi } from 'vitest';
import { Indicators } from './Indicators';

const get = vi.fn((path: string) =>
  path === '/api/v1/jobs'
    ? { items: [{ state: 'RUNNING' }, { state: 'QUEUED' }, { state: 'COMPLETED' }] }
    : { items: [{ id: 'al_1' }], next_cursor: null },
);
vi.mock('./session', () => ({ mrl: () => ({ GET: get }) }));
vi.mock('./scopes', () => ({
  useCurrentScope: () => ({ current: { project: { id: 'prj_a', name: 'A' } } }),
}));
vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, children, ...rest }: { to: string; children: ReactNode }) => (
    <a href={'#' + to} {...rest}>
      {children}
    </a>
  ),
}));

it('shows active jobs and open alerts in the top bar', async () => {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <Indicators />
    </QueryClientProvider>,
  );
  expect((await screen.findByRole('link', { name: 'Jobs: 2 active' })).getAttribute('href')).toBe(
    '#/queue',
  );
  expect(screen.getByRole('link', { name: 'Alerts: 1 open' }).getAttribute('href')).toBe(
    '#/alerts',
  );
});
