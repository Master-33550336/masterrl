import { screen, waitFor, act } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, it, expect } from 'vitest';
import { renderDesktop } from '../../app/session/test-render';
import { fakeCore } from '../../app/session/fake-core';
import { resetSession, setDesktopBridge } from '../../app/session';
import { http, HttpResponse } from 'msw';
import { server } from '../../mocks/test-setup';
import { API_URL } from '../../lib/api';

afterEach(() => {
  resetSession();
  setDesktopBridge(undefined);
  sessionStorage.clear();
});
const path = (host: string) =>
  '/team/join/' +
  btoa(JSON.stringify({ address: 'https://' + host })).replaceAll('=', '') +
  '/' +
  's'.repeat(43);
it('restores the invite after onboarding', async () => {
  const { router } = await renderDesktop(path('one.test'), {
    core: fakeCore({ step: 'check', signIn: 'active' }),
  });
  await userEvent.click(await screen.findByRole('button', { name: 'Start using MasterRL' }));
  await waitFor(() => {
    expect(router.state.location.pathname).toBe(path('one.test'));
  });
  expect(await screen.findByText('https://one.test')).toBeDefined();
});
it('accepts the new invite on an already mounted join route', async () => {
  const { router } = await renderDesktop(path('one.test'), {
    core: fakeCore({ step: 'done', signIn: 'active' }),
  });
  expect(await screen.findByText('https://one.test')).toBeDefined();
  await act(() => router.navigate({ to: path('two.test') }));
  expect(await screen.findByText('https://two.test')).toBeDefined();
  expect(screen.queryByText('https://one.test')).toBeNull();
});
it('asks to trust a new team server once, then joins with trust', async () => {
  const sent: { trust?: boolean }[] = [];
  server.use(
    http.post(API_URL + '/api/v1/team/desktop', async ({ request }) => {
      const body = (await request.json()) as { trust?: boolean };
      sent.push(body);
      if (!body.trust)
        return HttpResponse.json(
          {
            type: 'about:blank',
            title: 'Confirm you trust this team server.',
            status: 422,
            code: 'MRL-LINK-951',
            detail: 'Confirm you trust this team server.',
          },
          { status: 422 },
        );
      return HttpResponse.json({});
    }),
  );
  await renderDesktop(path('one.test'), {
    core: fakeCore({ step: 'done', signIn: 'active' }),
  });
  await userEvent.click(await screen.findByRole('button', { name: 'Join team' }));
  await userEvent.click(await screen.findByRole('button', { name: 'Trust this team server' }));
  await waitFor(() => {
    expect(sent.slice(0, 2).map((b) => b.trust ?? false)).toEqual([false, true]);
  });
});
