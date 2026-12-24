import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { dataFolderEnv, moveDataFolder, type MoveSteps } from './data-folder';

let root: string;
let from: string;
let drive: string;

beforeEach(async () => {
  root = await mkdtemp(path.join(tmpdir(), 'mrl-move-'));
  from = path.join(root, 'app', 'postgres');
  drive = path.join(root, 'drive');
  await mkdir(path.join(from, 'pgdata'), { recursive: true, mode: 0o700 });
  await mkdir(path.join(from, 'objects', 'blobs'), { recursive: true });
  await mkdir(drive);
  await writeFile(path.join(from, 'data-id'), '0123456789abcdef');
  await writeFile(path.join(from, 'pgdata', 'PG_VERSION'), '17\n');
  await writeFile(path.join(from, 'objects', 'blobs', 'w.bin'), 'weights');
});

afterEach(async () => {
  await rm(root, { recursive: true, force: true });
});

/** Steps of a core that starts on whatever folder was saved last. */
function core(overrides: Partial<MoveSteps> = {}) {
  let saved: string | undefined;
  const log: string[] = [];
  const steps: MoveSteps = {
    previous: undefined,
    stop: vi.fn(() => {
      log.push('stop');
      return Promise.resolve();
    }),
    save: vi.fn((folder: string | undefined) => {
      saved = folder;
      log.push(`save ${folder ?? 'default'}`);
      return Promise.resolve();
    }),
    start: vi.fn(() => {
      log.push('start');
      return Promise.resolve(saved ?? from);
    }),
    ...overrides,
  };
  return { steps, log };
}

describe('moveDataFolder', () => {
  it('copies, switches, restarts on the copy and removes the old folder', async () => {
    const { steps, log } = core();
    const to = path.join(drive, 'MasterRL');
    await expect(moveDataFolder(from, drive, steps)).resolves.toEqual({
      status: 'moved',
      folder: to,
    });
    expect(log).toEqual(['stop', `save ${to}`, 'start']);
    // The id (the database password's key) moved with the data, and the cluster stays private.
    expect(await readFile(path.join(to, 'data-id'), 'utf8')).toBe('0123456789abcdef');
    expect(await readFile(path.join(to, 'objects', 'blobs', 'w.bin'), 'utf8')).toBe('weights');
    if (process.platform !== 'win32') {
      expect((await stat(path.join(to, 'pgdata'))).mode & 0o777).toBe(0o700);
    }
    await expect(stat(from)).rejects.toThrow();
    expect(dataFolderEnv(to)).toEqual({ MRL_PGBUNDLE__DATA_DIR: to });
  });

  it('keeps the old folder in use when the core does not start on the copy', async () => {
    const { steps, log } = core({ previous: '/old/choice' });
    let starts = 0;
    steps.start = vi.fn(() => {
      starts += 1;
      log.push('start');
      return Promise.resolve(starts === 1 ? null : from);
    });
    const result = await moveDataFolder(from, drive, steps);
    expect(result).toMatchObject({ status: 'failed', code: 'MRL-ENV-997' });
    const to = path.join(drive, 'MasterRL');
    expect(log).toEqual(['stop', `save ${to}`, 'start', 'stop', 'save /old/choice', 'start']);
    await expect(stat(to)).rejects.toThrow();
    expect(await readFile(path.join(from, 'pgdata', 'PG_VERSION'), 'utf8')).toBe('17\n');
  });

  it('refuses places it cannot use, before stopping the core', async () => {
    const { steps } = core();
    await mkdir(path.join(drive, 'MasterRL'));
    for (const chosen of [from, path.join(from, 'objects')]) {
      expect(await moveDataFolder(from, chosen, steps)).toMatchObject({ status: 'failed' });
    }
    expect(await moveDataFolder(from, drive, steps)).toMatchObject({ status: 'failed' });
    expect(steps.stop).not.toHaveBeenCalled();
  });
});

describe('dataFolderEnv', () => {
  it('uses the default folder unless one was chosen', () => {
    expect(dataFolderEnv(undefined)).toEqual({});
  });

  it('never starts the core on a chosen folder that is gone (a new empty database)', () => {
    expect(() => dataFolderEnv(path.join(root, 'unplugged', 'MasterRL'))).toThrow(/MRL-ENV-996/);
  });
});
