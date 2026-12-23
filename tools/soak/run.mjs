import { openSync, closeSync, writeSync, fsyncSync } from 'node:fs';
import { setTimeout as wait } from 'node:timers/promises';
import { performance } from 'node:perf_hooks';
import { solo } from '../backup/core.mjs';

/** One Solo sample: the desktop core and its bundled database answer. */
export async function soloProbe(call, requireJob) {
  const state = await call('desktop/state');
  const activity = await call('desktop/activity');
  if (!state.bundled_database || !Array.isArray(activity.running)) throw Error();
  const running = activity.running.filter((job) => job.state === 'RUNNING').length;
  if (requireJob && !running) throw Error();
  return { running, version: state.version };
}

/** One team-core sample, as a member sees it: the overview answers with a machine online. */
export function teamProbe(org) {
  return async (call) => {
    const o = await call('team/' + encodeURIComponent(org) + '/overview');
    if (!Array.isArray(o?.members) || !Array.isArray(o.machines) || !Array.isArray(o.queue))
      throw Error();
    const online = o.machines.filter((m) => m.status === 'ONLINE').length;
    if (!online) throw Error();
    return { online, waiting: o.queue.length, revision: o.revision };
  };
}

/** A team core over HTTPS with a member's access token. Never follows redirects. */
export function team({ MRL_SERVER: origin, MRL_TOKEN: token } = process.env) {
  if (!/^https:\/\/[^/?#@]+$/.test(origin ?? '') || !token || /\s/.test(token))
    throw Error('Set MRL_SERVER to the team core https origin and MRL_TOKEN to a member token.');
  return async (path) => {
    const response = await fetch(origin + '/api/v1/' + path, {
      headers: { authorization: 'Bearer ' + token },
      redirect: 'error',
      signal: AbortSignal.timeout(15000),
    });
    if (!response.ok) throw Error('Team request failed (HTTP ' + response.status + ').');
    return response.json();
  };
}

export async function soak(
  call,
  output,
  seconds = 604800,
  interval = 60,
  requireJob = false,
  probe = soloProbe,
) {
  if (!output || ![seconds, interval].every((n) => Number.isSafeInteger(n) && n > 0 && n <= 604800))
    throw Error(
      'Use a new evidence file, duration and interval in whole seconds (up to seven days).',
    );
  const fd = openSync(output, 'wx', 0o600);
  let failed = 0,
    count = 0;
  const start = performance.now();
  const slots = Math.ceil(seconds / interval);
  const record = (sample) => {
    writeSync(fd, JSON.stringify(sample) + '\n');
    fsyncSync(fd);
    count++;
  };
  try {
    while (count < slots) {
      const t = performance.now();
      if (t >= start + Math.min(seconds, (count + 1) * interval) * 1000) {
        failed++;
        record({ at: new Date().toISOString(), failed: true, missed: true, slot: count });
        continue;
      }
      const sample = { at: new Date().toISOString() };
      try {
        Object.assign(sample, await probe(call, requireJob));
      } catch {
        sample.failed = true;
        failed++;
      }
      sample.ms = Math.round(performance.now() - t);
      record(sample);
      await wait(
        Math.max(
          0,
          Math.min(start + seconds * 1000, start + count * interval * 1000) - performance.now(),
        ),
      );
    }
  } finally {
    closeSync(fd);
  }
  if (failed) throw Error('Missing or failed samples. Inspect the evidence file.');
  return count;
}
// Solo: FILE [SECONDS [INTERVAL]] [--require-job]. Team core: add --team ORG, with
// MRL_SERVER (https origin) and MRL_TOKEN (a member's access token).
if (import.meta.main) {
  const values = process.argv.slice(2);
  const at = values.indexOf('--team');
  const org = at >= 0 ? values.splice(at, 2)[1] : undefined;
  if (at >= 0 && !org) throw Error('Use --team ORG.');
  const [file, ...rest] = values;
  const requireJob = rest.at(-1) === '--require-job';
  if (requireJob) rest.pop();
  if (org && requireJob) throw Error('A team soak checks the core and an online machine only.');
  if (rest.length > 2) throw Error('Use FILE [SECONDS [INTERVAL]] [--require-job] [--team ORG].');
  const [duration, interval] = rest.map(Number);
  const [call, probe] = org ? [team(), teamProbe(org)] : [solo(), soloProbe];
  console.log(await soak(call, file, duration, interval, requireJob, probe), 'successful samples');
}
