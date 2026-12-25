import { Readable } from 'node:stream';
import type { ReadableStream as NodeReadableStream } from 'node:stream/web';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { msw } from 'msw/vite';
import type { Plugin } from 'vite';
import { defineConfig } from 'vitest/config';
import { proxyToCore } from '../desktop/src/main/core/proxy';

/**
 * `just demo` (tools/dev/demo.py): serves `/api/` on the page's own origin with the desktop
 * app's proxy, so the page holds only a renderer token (`VITE_MRL_API_TOKEN`) and the core's
 * launch secret stays in this process. Off unless the demo sets the core's port and secret.
 */
function coreProxy(): Plugin | null {
  const { MRL_DEV_CORE_PORT: port, MRL_DEV_LAUNCH_SECRET: secret } = process.env;
  const token = process.env.VITE_MRL_API_TOKEN;
  if (!port || !secret || !token) return null;
  return {
    name: 'mrl-core-proxy',
    apply: 'serve',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const host = req.headers.host ?? '';
        // The API client accepts only 127.0.0.1 (P02), so keep the page on that origin too.
        if (host.startsWith('localhost:')) {
          res.writeHead(302, { location: `http://127.0.0.1:${host.slice(10)}${req.url ?? '/'}` });
          res.end();
          return;
        }
        if (!req.url?.startsWith('/api/')) {
          next();
          return;
        }
        const abort = new AbortController();
        res.on('close', () => {
          abort.abort();
        });
        const method = req.method ?? 'GET';
        const init: RequestInit & { duplex?: 'half' } = {
          method,
          headers: Object.entries(req.headers).flatMap(([k, v]) =>
            v === undefined ? [] : [[k, String(v)] as [string, string]],
          ),
          signal: abort.signal,
        };
        if (!['GET', 'HEAD'].includes(method)) {
          init.body = Readable.toWeb(req) as ReadableStream<Uint8Array>;
          init.duplex = 'half'; // Node's fetch needs it to stream a request body.
        }
        void proxyToCore(new Request(`http://${host}${req.url}`, init), {
          token,
          target: () => ({ port: Number(port), secret }),
        }).then((answer) => {
          res.writeHead(answer.status, Object.fromEntries(answer.headers));
          if (!answer.body) {
            res.end();
            return;
          }
          Readable.fromWeb(answer.body as NodeReadableStream<Uint8Array>)
            .on('error', () => res.destroy())
            .pipe(res);
        });
      });
    },
  };
}

export default defineConfig({
  // Serves /mockServiceWorker.js in dev only (never copied into builds); src/mocks starts it.
  plugins: [
    react(),
    tailwindcss(),
    { ...msw({ mode: 'worker-only' }), apply: 'serve' },
    coreProxy(),
  ],
  server: { port: 5173, strictPort: true },
  worker: { format: 'es' },
  test: {
    environment: 'jsdom',
    globals: true,
    // lint-rules.test.ts starts typed ESLint on the whole app; its first call can pass 5 s on CI.
    testTimeout: 30_000,
    setupFiles: ['../../packages/ui/src/lib/test-env.ts', './src/mocks/test-setup.ts'],
  },
});
