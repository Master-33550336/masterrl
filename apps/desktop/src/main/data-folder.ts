import { existsSync, readFileSync } from 'node:fs';
import { cp, lstat, readdir, realpath, rm, statfs } from 'node:fs/promises';
import path from 'node:path';
import type { MoveResult } from './ipc.registry';

/** The chosen data folder can't be found (its drive is disconnected). */
export const DATA_FOLDER_MISSING = 'MRL-ENV-996';
/** The data folder could not be moved; the current one stays in use. */
export const MOVE_FAILED = 'MRL-ENV-997';
/** The file the core keeps in every data folder it used (`pgbundle::data_id`). */
const ID_FILE = 'data-id';

export interface MoveSteps {
  /** The folder chosen earlier, kept again if the move fails (undefined: the default). */
  previous: string | undefined;
  /** Stops the core and its database. */
  stop: () => Promise<void>;
  /** Saves the folder the core uses from its next start. */
  save: (folder: string | undefined) => Promise<void>;
  /** Starts the core; the data folder it reports once ready, or null. */
  start: () => Promise<string | null>;
}

/** The folder's id (`<folder>/data-id`), or null when it is not a data folder the core used. */
export function readDataId(folder: string): string | null {
  try {
    const id = readFileSync(path.join(folder, ID_FILE), 'utf8').trim();
    return /^[A-Za-z0-9-]{1,64}$/.test(id) ? id : null;
  } catch {
    return null;
  }
}

/**
 * The core's environment for the chosen data folder. A chosen folder that is gone is never
 * replaced by a new, empty database: the core does not start until the folder is back, or
 * the person locates it or goes back to the default (Settings, Data).
 */
export function dataFolderEnv(folder: string | undefined): Record<string, string> {
  if (!folder) return {};
  if (readDataId(folder) === null) {
    throw new Error(
      `${DATA_FOLDER_MISSING}: the data folder ${folder} is missing. Connect the drive it is ` +
        'on, or open Settings, then Data, to locate it.',
    );
  }
  return { MRL_PGBUNDLE__DATA_DIR: folder };
}

/**
 * An unpackaged build under test answers the folder picker with `MRL_PICK_FOLDER`
 * (tests/e2e/desktop). Always undefined in an installed app.
 */
export function pickedForTests(packaged: boolean, env: NodeJS.ProcessEnv): string | undefined {
  return packaged ? undefined : env.MRL_PICK_FOLDER?.trim() || undefined;
}

/** Sizes of every file under `dir`, by path inside it (sockets and folders left out). */
async function files(dir: string): Promise<Map<string, number>> {
  const sizes = new Map<string, number>();
  for (const entry of await readdir(dir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const file = path.join(entry.parentPath, entry.name);
    sizes.set(path.relative(dir, file), (await lstat(file)).size);
  }
  return sizes;
}

/** Bytes of every file under `dir` (0 when it is gone). */
export async function folderBytes(dir: string): Promise<number> {
  if (!existsSync(dir)) return 0;
  return [...(await files(dir)).values()].reduce((a, b) => a + b, 0);
}

const inside = (parent: string, child: string) => {
  const rel = path.relative(parent, child);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
};

/**
 * Whether two folders are the same or one holds the other, by their real paths (symlinks,
 * `/var` and `/private/var`; letter case on macOS and Windows disks). null when either real
 * path can't be read: callers then treat them as the same.
 */
export async function overlaps(a: string, b: string): Promise<boolean | null> {
  const fold = (p: string) =>
    process.platform === 'win32' || process.platform === 'darwin' ? p.toLowerCase() : p;
  try {
    const [x, y] = (await Promise.all([realpath(a), realpath(b)])).map(fold) as [string, string];
    return inside(x, y) || inside(y, x);
  } catch {
    return null;
  }
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));
const failed = (detail: string, code = MOVE_FAILED): MoveResult => ({
  status: 'failed',
  code,
  detail,
});

/**
 * Moves the core's data folder `from` into `<chosen>/MasterRL`: stop the core, make sure its
 * database stopped, copy, check the copy against the stopped folder, switch, and start the
 * core on the copy. The database password is keyed by the folder's `data-id`, which moves
 * with it. Any failure before the new core is ready removes the copy and starts the core on
 * the old folder again. The old folder is kept; Settings offers to remove it
 * ([`removeOldCopy`]).
 */
export async function moveDataFolder(
  from: string,
  chosen: string,
  steps: MoveSteps,
): Promise<MoveResult> {
  const to = path.join(path.resolve(chosen), 'MasterRL');
  if (inside(from, to) || inside(to, from)) {
    return failed('Choose a folder outside the current data folder.');
  }
  if (existsSync(to)) return failed(`${to} already exists. Choose another folder.`);
  if (readDataId(from) === null) {
    return failed('The current data folder has no id yet. Restart the app, then try again.');
  }

  await steps.stop();
  const restart = async (why: string): Promise<MoveResult> => {
    await steps.start();
    return failed(why);
  };
  // A database still running would keep changing the files under the copy.
  if (existsSync(path.join(from, 'pgdata', 'postmaster.pid'))) {
    return restart('The database did not stop, so its data could not be copied safely.');
  }
  // Listed after the stop: stopping removes and changes files (lock, logs, statistics).
  const before = await files(from);
  const need = [...before.values()].reduce((a, b) => a + b, 0);
  const disk = await statfs(path.resolve(chosen));
  // ponytail: 5% headroom for the database's own growth while it starts on the copy.
  if (disk.bavail * disk.bsize < need * 1.05) {
    return restart(`The chosen drive has too little free space (the data needs ${need} bytes).`);
  }
  const restore = async (why: string): Promise<MoveResult> => {
    await rm(to, { recursive: true, force: true });
    await steps.save(steps.previous);
    return restart(why);
  };
  try {
    await cp(from, to, {
      recursive: true,
      errorOnExist: true,
      force: false,
      preserveTimestamps: true,
      // The database's socket goes when it stops; never copy one left behind.
      filter: async (src) => !(await lstat(src)).isSocket(),
    });
    // ponytail: sizes, not hashes: the copy is the OS's own; object hashes are checked on use.
    const after = await files(to);
    const same =
      after.size === before.size && [...before].every(([f, size]) => after.get(f) === size);
    if (!same) return await restore('The copy does not match the data folder.');
  } catch (e) {
    return await restore(`The copy failed: ${message(e)}`);
  }

  await steps.save(to);
  const reported = await steps.start();
  if (reported === null || path.resolve(reported) !== to) {
    await steps.stop();
    return restore('The app could not start with the copied data.');
  }
  return { status: 'moved', folder: to };
}

/**
 * Uses `folder` as the data folder (undefined: the core's default), for a chosen folder that
 * went missing: located again, or given up for the default. Must be a folder the core used
 * (`data-id`). If the core does not start on it, the previous choice is kept.
 */
export async function switchDataFolder(
  folder: string | undefined,
  steps: MoveSteps,
): Promise<MoveResult> {
  if (folder !== undefined && readDataId(folder) === null) {
    return failed(
      `${folder} is not a MasterRL data folder (it has no data-id file).`,
      DATA_FOLDER_MISSING,
    );
  }
  await steps.stop();
  await steps.save(folder);
  const reported = await steps.start();
  if (reported !== null && (!folder || path.resolve(reported) === path.resolve(folder))) {
    return { status: 'moved', folder: reported };
  }
  await steps.stop();
  await steps.save(steps.previous);
  await steps.start();
  return failed('The app could not start with that folder, so it keeps the one it had.');
}

/**
 * Removes the copy a move left behind, only when asked and never the folder in use. A
 * removal cut short reports what is left.
 */
export async function removeOldCopy(
  old: string,
  current: string | null,
): Promise<{ status: 'removed' } | { status: 'failed'; detail: string }> {
  if (!current) {
    return {
      status: 'failed',
      detail: 'The core is not running, so the folder in use is unknown.',
    };
  }
  const overlap = await overlaps(old, current);
  if (overlap !== false) {
    return {
      status: 'failed',
      detail:
        overlap === null
          ? `${old} could not be checked against the folder in use, so it is kept.`
          : `${old} is the data folder in use; it is kept.`,
    };
  }
  try {
    await rm(old, { recursive: true, force: true });
    return { status: 'removed' };
  } catch (e) {
    const left = await folderBytes(old).catch(() => 0);
    return {
      status: 'failed',
      detail: `Only part of ${old} was removed (${left} bytes are left): ${message(e)}`,
    };
  }
}
