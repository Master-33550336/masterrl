import { describe, expect, it } from 'vitest';
import { freshnessOf } from './live';

describe('run freshness', () => {
  it('uses the data timestamp even on a connected stream', () => {
    const now = 120_000;
    expect(freshnessOf(true, now, 0)).toEqual({ freshness: 'delayed' });
    expect(freshnessOf(true, now, 60_000)).toEqual({
      freshness: 'delayed',
      asOf: new Date(60_000),
    });
    expect(freshnessOf(true, now, 118_000)).toEqual({ freshness: 'live' });
    expect(freshnessOf(false, now, 118_000).freshness).toBe('stale');
  });
});
