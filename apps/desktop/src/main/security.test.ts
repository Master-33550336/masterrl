import { describe, expect, it } from 'vitest';
import {
  browserLogFile,
  contentSecurityPolicy,
  DEV_CONTENT_SECURITY_POLICY,
  isAllowedExternal,
  pageNonce,
  withNonceMeta,
} from './security';

describe('the CSP nonce (Monaco adds <style> tags at runtime)', () => {
  it('allows style sheets only from the app or with this response nonce', () => {
    const nonce = pageNonce();
    expect(pageNonce()).not.toBe(nonce);
    const csp = contentSecurityPolicy(nonce).split('; ');
    expect(csp).toContain(`style-src 'self' 'nonce-${nonce}'`);
    expect(csp.filter((d) => d.includes('unsafe-inline'))).toEqual([
      "style-src-attr 'unsafe-inline'",
    ]);
    expect(DEV_CONTENT_SECURITY_POLICY).not.toContain('nonce-');
  });

  it('puts the same nonce in the page for the scripts that add styles', () => {
    expect(withNonceMeta('<!doctype html><html><head><title>x</title></head></html>', 'n1')).toBe(
      '<!doctype html><html><head><meta property="csp-nonce" nonce="n1"><title>x</title></head></html>',
    );
  });
});

describe('isAllowedExternal', () => {
  it('allows listed https origins', () => {
    expect(isAllowedExternal('https://github.com/masterrl')).toBe(true);
  });

  it.each([
    'http://github.com/',
    'https://github.com.evil.example/',
    'https://evil.example/',
    'file:///etc/passwd',
    'javascript:alert(1)',
    'not a url',
  ])('blocks %s', (url) => {
    expect(isAllowedExternal(url)).toBe(false);
  });
});

describe('browserLogFile', () => {
  it('is never used by an installed app', () => {
    expect(browserLogFile(true, { MRL_BROWSER_LOG: '/tmp/browser.log' })).toBeUndefined();
  });

  it('is used by an unpackaged build only when set', () => {
    expect(browserLogFile(false, { MRL_BROWSER_LOG: '/tmp/browser.log' })).toBe('/tmp/browser.log');
    expect(browserLogFile(false, {})).toBeUndefined();
    expect(browserLogFile(false, { MRL_BROWSER_LOG: ' ' })).toBeUndefined();
  });
});
