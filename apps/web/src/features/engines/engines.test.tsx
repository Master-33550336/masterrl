import { screen, within } from '@testing-library/react';
import { http, HttpResponse } from 'msw';
import { afterEach, describe, expect, it } from 'vitest';
import { setPrefs } from '../../app/prefs';
import { resetSession, setDesktopBridge } from '../../app/session';
import { fakeCore } from '../../app/session/fake-core';
import { axeViolations, renderDesktop } from '../../app/session/test-render';
import { API_URL } from '../../lib/api';
import { server } from '../../mocks/test-setup';

const url = (path: string) => `${API_URL}/api/v1${path}`;

afterEach(() => {
  setDesktopBridge(undefined);
  resetSession();
});

describe('engines', () => {
  it('shows what can train on these machines and each engine’s checks', async () => {
    setPrefs({ mode: 'advanced' });
    server.use(
      http.get(url('/capabilities'), () =>
        HttpResponse.json({
          hardware: ['apple'],
          items: [
            {
              engine: 'mlx',
              version: '0.1.0',
              algorithm: 'sft',
              display_name: 'Fine-tuning (MLX)',
              maturity: 'beta',
              runnable: true,
              enabled_hardware: ['apple', 'nvidia'],
              precision: ['bf16'],
              update_strategies: ['lora'],
              problems: [],
            },
            {
              engine: 'trl',
              version: '0.2.0',
              algorithm: 'grpo',
              display_name: 'GRPO (TRL)',
              maturity: 'stable',
              runnable: false,
              enabled_hardware: [],
              precision: [],
              update_strategies: [],
              problems: [
                {
                  code: 'MRL-CAP-001',
                  message: 'Needs an NVIDIA GPU.',
                  hint: 'Add a machine with one.',
                  path: null,
                },
              ],
            },
          ],
        }),
      ),
      http.get(url('/engines'), () =>
        HttpResponse.json({
          items: [
            {
              name: 'trl',
              kind: 'engine',
              display_name: 'TRL',
              description: 'Hugging Face TRL.',
              versions: [
                {
                  version: '0.2.0',
                  status: 'ENABLED',
                  algorithms: ['sft', 'grpo'],
                  hardware: { cpu: 'ENABLED', nvidia: 'FAILED' },
                },
              ],
            },
          ],
        }),
      ),
    );
    const { container } = await renderDesktop('/engines', { core: fakeCore({ step: 'done' }) });
    const methods = await screen.findByRole('list', { name: 'Training methods' });
    expect(
      within(methods).getByText(/Probed on connected hardware: Apple silicon\. Compatibility/),
    ).toBeDefined();
    expect(
      within(methods).getByText(/Needs an NVIDIA GPU\. Add a machine with one\./),
    ).toBeDefined();
    expect(screen.getByText('Your machines: Apple silicon.')).toBeDefined();
    const engines = screen.getByRole('list', { name: 'Engines' });
    expect(
      within(engines).getByText(
        (_, el) =>
          el?.tagName === 'LI' &&
          /^0\.2\.0: Enabled · CPU passed, NVIDIA GPU failed · sft, grpo/.test(el.textContent),
      ),
    ).toBeDefined();
    expect(await axeViolations(container)).toEqual([]);
  });

  it.each([false, true])(
    'lists experimental methods only when the workspace turns them on (on=%s)',
    async (on) => {
      const method = (algorithm: string, maturity: string) => ({
        engine: 'trl',
        version: '0.2.0',
        algorithm,
        display_name: algorithm.toUpperCase() + ' (TRL)',
        maturity,
        runnable: true,
        enabled_hardware: ['cpu'],
        precision: [],
        update_strategies: [],
        problems: [],
      });
      server.use(
        http.get(url('/capabilities'), () =>
          HttpResponse.json({
            hardware: ['cpu'],
            items: [method('sft', 'beta'), method('orpo', 'experimental')],
          }),
        ),
        http.get(url('/engines'), () => HttpResponse.json({ items: [] })),
        http.get(url('/orgs/:org/settings'), ({ params }) =>
          HttpResponse.json({
            etag: '"1"',
            experimental_methods: on && params.org === 'org_home' ? ['ws_personal'] : false,
          }),
        ),
      );
      await renderDesktop('/engines', { core: fakeCore({ step: 'done' }) });
      const methods = await screen.findByRole('list', { name: 'Training methods' });
      await within(methods).findByText('SFT (TRL)');
      if (on) {
        const orpo = await within(methods).findByText('ORPO (TRL)');
        expect(orpo.textContent).toContain('Experimental');
      } else {
        expect(within(methods).queryByText('ORPO (TRL)')).toBeNull();
      }
    },
  );
});
