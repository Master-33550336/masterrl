import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { _electron as electron, expect, test } from '@playwright/test';
import { contentSecurityPolicy } from '../src/main/security';

const release = path.join(import.meta.dirname, '../release');
const { version } = JSON.parse(
  readFileSync(path.join(import.meta.dirname, '../package.json'), 'utf8'),
) as {
  version: string;
};

/** The unpacked app that `electron-builder --dir` writes for this OS. */
function packagedApp(): string {
  if (process.platform === 'darwin') {
    const dir = process.arch === 'arm64' ? 'mac-arm64' : 'mac';
    return path.join(release, dir, 'MasterRL.app/Contents/MacOS/MasterRL');
  }
  if (process.platform === 'win32') return path.join(release, 'win-unpacked/MasterRL.exe');
  return path.join(release, 'linux-unpacked/masterrl');
}

test('packaged app opens one secure window', async () => {
  const app = await electron.launch({ executablePath: packagedApp() });
  try {
    const page = await app.firstWindow();
    await expect(page.getByRole('heading', { name: 'MasterRL' })).toBeVisible();
    expect(page.url()).toBe('app://app/index.html');
    expect(app.windows()).toHaveLength(1);

    // Typed bridge works; Node is not reachable from the page.
    expect(await page.evaluate(() => window.mrl.app.getVersion())).toBe(version);
    expect(
      await page.evaluate(() => ['require', 'process'].filter((k) => k in globalThis)),
    ).toEqual([]);

    // CSP blocks inline scripts.
    const inlineRan = await page.evaluate(() => {
      const script = document.createElement('script');
      script.textContent = 'document.body.dataset.inline = "ran"';
      document.head.append(script);
      return document.body.dataset.inline === 'ran';
    });
    expect(inlineRan).toBe(false);

    // The packaged app serves its pages with the strict CSP and a fresh nonce for styles,
    // which the page carries in its csp-nonce meta.
    const served = await app.evaluate(async ({ net }) => {
      const response = await net.fetch('app://app/index.html');
      return { csp: response.headers.get('content-security-policy'), html: await response.text() };
    });
    const nonce = /<meta property="csp-nonce" nonce="([^"]+)">/.exec(served.html)?.[1] ?? '';
    expect(nonce).not.toBe('');
    expect(served.csp).toBe(contentSecurityPolicy(nonce));
    expect(await page.evaluate(() => document.querySelector('style:not([nonce])'))).toBeNull();
  } finally {
    await app.close();
  }
});

test("the YAML editor's runtime styles apply under the packaged CSP", async () => {
  // Monaco's chunk from the web build the package ships (Vite names it after monaco-host.tsx).
  const chunk = readdirSync(path.join(import.meta.dirname, '../../web/dist/assets')).find((f) =>
    /^monaco-host-.*\.js$/.test(f),
  );
  expect(chunk).toBeDefined();
  const app = await electron.launch({ executablePath: packagedApp() });
  try {
    const page = await app.firstWindow();
    await expect(page.getByRole('heading', { name: 'MasterRL' })).toBeVisible();
    const result = await page.evaluate(
      async (src) => {
        const blocked: string[] = [];
        document.addEventListener('securitypolicyviolation', (e) => {
          blocked.push(`${e.effectiveDirective} ${e.blockedURI}`);
        });
        interface Monaco {
          editor: {
            create: (
              el: HTMLElement,
              o: { value: string; language: string },
            ) => { dispose(): void };
          };
        }
        const { monaco } = (await import(src)) as { monaco: Monaco };
        const host = document.createElement('div');
        host.style.height = '200px';
        document.body.append(host);
        const editor = monaco.editor.create(host, { value: 'seed: 19\n', language: 'yaml' });
        await new Promise((r) => setTimeout(r, 500));
        const root = host.querySelector('.monaco-editor');
        const background = root
          ? getComputedStyle(root).getPropertyValue('--vscode-editor-background').trim()
          : '';
        editor.dispose();
        // A <style> tag without the nonce (here from markup) still never applies.
        host.innerHTML =
          '<style>.mrl-probe { color: rgb(1, 2, 3); }</style><p class="mrl-probe">x</p>';
        await new Promise((r) => setTimeout(r, 100));
        const probe = host.querySelector('p');
        const injected = probe ? getComputedStyle(probe).color : '';
        return {
          blocked: blocked.filter((b) => !b.startsWith('style-src-elem')),
          background,
          injected,
        };
      },
      `/assets/${chunk ?? ''}`,
    );
    expect(result.blocked).toEqual([]);
    // Set only by the theme <style> tag Monaco adds at runtime.
    expect(result.background).not.toBe('');
    expect(result.injected).not.toBe('rgb(1, 2, 3)');
  } finally {
    await app.close();
  }
});
