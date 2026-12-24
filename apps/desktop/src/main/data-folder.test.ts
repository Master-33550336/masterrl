import { chmod, mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  dataFolderEnv,
  moveDataFolder,
  overlaps,
  pickedForTests,
  removeOldCopy,
  switchDataFolder,
  type MoveSteps,
} from './data-folder';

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
  // A running database: its lock file and a log it keeps writing.
  await writeFile(path.join(from, 'pgdata', 'postmaster.pid'), '4242\n');
  await writeFile(path.join(from, 'postgres.log'), 'started\n');
});

afterEach(async () => {
  await chmod(path.join(root, 'locked'), 0o700).catch(() => undefined);
  await rm(root, { recursive: true, force: true });
});

/** Steps of a core that starts on whatever folder was saved last. */
function core(overrides: Partial<MoveSteps> = {}) {
  let saved: string | undefined;
  const log: string[] = [];
  const steps: MoveSteps = {
    previous: undefined,
    // Like the real core: stopping removes the database's lock file and writes its log.
    stop: vi.fn(async () => {
      log.push('stop');
      await rm(path.join(from, 'pgdata', 'postmaster.pid'), { force: true });
      await writeFile(path.join(from, 'postgres.log'), 'started\nshut down cleanly\n');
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
  it('copies the stopped folder, switches, restarts on the copy and keeps the old one', async () => {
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
    expect(await readFile(path.join(to, 'postgres.log'), 'utf8')).toMatch(/shut down/);
    await expect(stat(path.join(to, 'pgdata', 'postmaster.pid'))).rejects.toThrow();
    // Kept: removed only when the person asks (removeOldCopy).
    expect(await readFile(path.join(from, 'data-id'), 'utf8')).toBe('0123456789abcdef');
    expect(dataFolderEnv(to)).toEqual({ MRL_PGBUNDLE__DATA_DIR: to });
  });

  it('copies nothing while the database is still running', async () => {
    const { steps, log } = core({
      stop: vi.fn(() => {
        log.push('stop');
        return Promise.resolve();
      }),
    });
    const result = await moveDataFolder(from, drive, steps);
    expect(result.status === 'failed' ? result.detail : result.status).toMatch(/did not stop/);
    expect(log).toEqual(['stop', 'start']);
    await expect(stat(path.join(drive, 'MasterRL'))).rejects.toThrow();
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

describe('switchDataFolder (a missing folder located, or the default)', () => {
  it('uses a located data folder, and refuses one the core never used', async () => {
    await rm(path.join(from, 'pgdata', 'postmaster.pid'));
    const { steps, log } = core();
    expect(await switchDataFolder(drive, steps)).toMatchObject({
      status: 'failed',
      code: 'MRL-ENV-996',
    });
    expect(log).toEqual([]);
    expect(await switchDataFolder(from, steps)).toEqual({ status: 'moved', folder: from });
    expect(log).toEqual(['stop', `save ${from}`, 'start']);
  });

  it('goes back to the default folder, and keeps the old choice if the core fails there', async () => {
    const { steps, log } = core({ previous: '/Volumes/Gone/MasterRL' });
    expect(await switchDataFolder(undefined, steps)).toEqual({ status: 'moved', folder: from });
    steps.start = vi.fn(() => {
      log.push('start');
      return Promise.resolve(null);
    });
    expect(await switchDataFolder(undefined, steps)).toMatchObject({ status: 'failed' });
    expect(log.slice(-3)).toEqual(['stop', 'save /Volumes/Gone/MasterRL', 'start']);
  });
});

describe('removeOldCopy', () => {
  it('compares real paths: a link to the folder in use is the folder in use', async () => {
    const link = path.join(root, 'link');
    await symlink(from, link);
    expect(await overlaps(link, from)).toBe(true);
    expect(await overlaps(path.join(link, 'pgdata'), from)).toBe(true);
    expect(await removeOldCopy(link, from)).toMatchObject({ status: 'failed' });
    expect(await removeOldCopy(from, link)).toMatchObject({ status: 'failed' });
    // A path that can't be resolved is never treated as safe to remove.
    expect(await overlaps(path.join(root, 'gone'), from)).toBeNull();
    expect(await removeOldCopy(path.join(root, 'gone'), from)).toMatchObject({ status: 'failed' });
    await expect(stat(path.join(from, 'data-id'))).resolves.toBeDefined();
  });

  it('never removes the folder in use, and removes the old copy when asked', async () => {
    expect(await removeOldCopy(from, from)).toMatchObject({ status: 'failed' });
    expect(await removeOldCopy(from, null)).toMatchObject({ status: 'failed' });
    await expect(stat(from)).resolves.toBeDefined();
    await mkdir(path.join(drive, 'MasterRL'), { recursive: true });
    expect(await removeOldCopy(from, path.join(drive, 'MasterRL'))).toEqual({
      status: 'removed',
    });
    await expect(stat(from)).rejects.toThrow();
  });

  it.skipIf(process.platform === 'win32' || process.getuid?.() === 0)(
    'says what is left when the removal is cut short',
    async () => {
      const locked = path.join(root, 'locked');
      await mkdir(path.join(locked, 'inner'), { recursive: true });
      await writeFile(path.join(locked, 'inner', 'x.bin'), 'abc');
      await chmod(path.join(locked, 'inner'), 0o500);
      const done = await removeOldCopy(locked, from);
      await chmod(path.join(locked, 'inner'), 0o700);
      expect(done.status === 'failed' ? done.detail : done.status).toMatch(/3 bytes are left/);
    },
  );
});

describe('pickedForTests', () => {
  it('is never used by an installed app', () => {
    expect(pickedForTests(true, { MRL_PICK_FOLDER: '/x' })).toBeUndefined();
    expect(pickedForTests(false, { MRL_PICK_FOLDER: '/x' })).toBe('/x');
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
