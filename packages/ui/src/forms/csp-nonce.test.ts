import { afterEach, expect, it, vi } from 'vitest';

afterEach(() => {
  Reflect.deleteProperty(document, 'createElement');
  document.head.innerHTML = '';
  vi.resetModules();
});

it("gives Monaco's runtime <style> tags the page's CSP nonce", async () => {
  document.head.innerHTML = '<meta property="csp-nonce" nonce="abc123">';
  await import('./csp-nonce');
  expect(document.createElement('style').nonce).toBe('abc123');
  expect(document.createElement('div').nonce).toBe('');
});

it('changes nothing on pages without a nonce', async () => {
  await import('./csp-nonce');
  expect(Object.hasOwn(document, 'createElement')).toBe(false);
});
