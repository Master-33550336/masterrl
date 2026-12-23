import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { expect, it, vi } from 'vitest';
import Install from './Install';

const api = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }));
vi.mock('../../../app/session', () => ({ mrl: () => api }));
vi.mock('../../../app/scopes', () => ({ useCurrentScope: () => ({ current: null }) }));

it('keeps signing and approval separate and lets an owner turn off a version', async () => {
  const user = userEvent.setup();
  const list = (status: string) => ({
    items: [
      { name: 'trl', versions: [{ version: '0.2.5', status: 'ENABLED' }] },
      { name: 'ext-hello', versions: [{ version: '1', status }] },
    ],
  });
  api.GET.mockResolvedValueOnce(list('PENDING_APPROVAL'))
    .mockResolvedValueOnce(list('PROBING'))
    .mockResolvedValueOnce(list('DISABLED'));
  const { container } = render(
    <QueryClientProvider client={new QueryClient()}>
      <Install />
    </QueryClientProvider>,
  );
  const file = screen.getByLabelText('Signed engine file');
  const button = screen.getByRole('button', { name: 'Check signature' });
  await user.upload(file, new File(['{}'], 'bad.json'));
  await user.click(button);
  await screen.findByRole('alert');
  expect(api.POST).not.toHaveBeenCalled();
  const body = { bundle: 'hello', signature: 'proof', digest: 'hash' };
  await user.upload(file, new File([JSON.stringify(body)], 'signed.json'));
  await user.click(button);
  const approve = await screen.findByRole('button', { name: 'Approve ext-hello 1' });
  expect(api.POST).toHaveBeenCalledExactlyOnceWith('/api/v1/engines', { body });
  expect((await axe.run(container)).violations).toEqual([]);
  await user.click(approve);
  await screen.findByText('Waiting for a machine to pass its check');
  expect(api.POST).toHaveBeenLastCalledWith('/api/v1/engine-versions/{ev}:approve', {
    path: { ev: 'ext-hello@1' },
  });
  await user.click(screen.getByRole('button', { name: /Turn off/ }));
  await screen.findByText('Turned off');
  expect(api.POST).toHaveBeenLastCalledWith('/api/v1/engine-versions/{ev}:disable', {
    path: { ev: 'ext-hello@1' },
  });
  expect(screen.queryByText(/trl/)).toBeNull();
});
