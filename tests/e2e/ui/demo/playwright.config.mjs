import { readFileSync } from 'node:fs';
import { defineConfig } from '../../../../apps/desktop/node_modules/@playwright/test/index.mjs';

// Runs against `just demo` (tools/dev/demo.py), which writes target/demo/demo.json.
const demo = JSON.parse(
  readFileSync(new URL('../../../../target/demo/demo.json', import.meta.url), 'utf8'),
);

export default defineConfig({
  testDir: '.',
  outputDir: '../../../../target/demo/playwright',
  testMatch: '*.spec.mjs',
  workers: 1,
  timeout: 600_000,
  use: {
    baseURL: new URL(demo.url).origin,
    serviceWorkers: 'block',
    actionTimeout: 20_000,
    trace: 'retain-on-failure',
  },
});
