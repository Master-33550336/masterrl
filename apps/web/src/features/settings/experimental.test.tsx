import { QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { http, HttpResponse } from 'msw';
import { expect, it } from 'vitest';
import { axeViolations } from '../../app/session/test-render';
import { API_URL, createQueryClient } from '../../lib/api';
import { server } from '../../mocks/test-setup';
import { ExperimentalMethods } from './AppSettings';

const org = 'org_01AAAAAAAAAAAAAAAAAAAAAAAA';
const lab = 'ws_01AAAAAAAAAAAAAAAAAAAAAAAA';
const other = 'ws_01BBBBBBBBBBBBBBBBBBBBBBBB';

it('turns experimental methods on and off for the current workspace only', async () => {
  const user = userEvent.setup();
  const sent: unknown[] = [];
  const matched: (string | null)[] = [];
  let stored: unknown = true;
  let version = 1;
  server.use(
    http.get(`${API_URL}/api/v1/me/scopes`, () =>
      HttpResponse.json({
        orgs: [
          {
            id: org,
            name: 'Lab',
            workspaces: [
              { id: lab, name: 'Main', projects: [] },
              { id: other, name: 'Other', projects: [] },
            ],
          },
        ],
      }),
    ),
    http.get(`${API_URL}/api/v1/orgs/${org}/settings`, () =>
      HttpResponse.json({ experimental_methods: stored, etag: `"${String(version)}"` }),
    ),
    http.patch(`${API_URL}/api/v1/orgs/${org}/settings`, async ({ request }) => {
      const body = (await request.json()) as { experimental_methods: unknown };
      matched.push(request.headers.get('if-match'));
      sent.push(body.experimental_methods);
      stored = body.experimental_methods;
      version += 1;
      return HttpResponse.json({ ...body, etag: `"${String(version)}"` });
    }),
  );
  const { container } = render(
    <QueryClientProvider client={createQueryClient()}>
      <ExperimentalMethods />
    </QueryClientProvider>,
  );
  const box = await screen.findByRole('checkbox', { name: 'Offer experimental methods in Main' });
  expect(box).toHaveProperty('checked', true);
  // Turning it off here keeps it on in the org's other workspace.
  await user.click(box);
  await waitFor(() => {
    expect(box).toHaveProperty('checked', false);
  });
  await user.click(box);
  await waitFor(() => {
    expect(box).toHaveProperty('checked', true);
  });
  expect(sent).toEqual([[other], [other, lab]]);
  // Each save names the version it changed.
  expect(matched).toEqual(['"1"', '"2"']);
  expect(await axeViolations(container)).toEqual([]);
});
