import { existsSync } from 'node:fs';
import { cp, lstat, readdir, rm, statfs } from 'node:fs/promises';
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

/**
 * The core's environment for the chosen data folder. A chosen folder that is gone is never
 * replaced by a new, empty database: the core does not start until the folder is back.
 */
export function dataFolderEnv(folder: string | undefined): Record<string, string> {
  if (!folder) return {};
  if (!existsSync(path.join(folder, ID_FILE))) {
    throw new Error(
      `${DATA_FOLDER_MISSING}: the data folder ${folder} is missing. Connect the drive it is on.`,
    );
  }
  return { MRL_PGBUNDLE__DATA_DIR: folder };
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

const inside = (parent: string, child: string) => {
  const rel = path.relative(parent, child);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
};

const failed = (detail: string): MoveResult => ({ status: 'failed', code: MOVE_FAILED, detail });

/**
 * Moves the core's data folder `from` into `<chosen>/MasterRL`: stop the core, copy, check
 * the copy, switch, start the core on the copy, then remove the old folder. The database
 * password is keyed by the folder's `data-id`, which moves with it. Any failure before the
 * new core is ready removes the copy and starts the core on the old folder again.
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
  if (!existsSync(path.join(from, ID_FILE))) {
    return failed('The current data folder has no id yet. Restart the app, then try again.');
  }
  const before = await files(from);
  const need = [...before.values()].reduce((a, b) => a + b, 0);
  const disk = await statfs(path.resolve(chosen));
  // ponytail: 5% headroom for the database's own growth while it starts on the copy.
  if (disk.bavail * disk.bsize < need * 1.05) {
    return failed(`The chosen drive has too little free space (the data needs ${need} bytes).`);
  }

  await steps.stop();
  const restore = async (why: string): Promise<MoveResult> => {
    await rm(to, { recursive: true, force: true });
    await steps.save(steps.previous);
    await steps.start();
    return failed(why);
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
    return await restore(`The copy failed: ${e instanceof Error ? e.message : String(e)}`);
  }

  await steps.save(to);
  const reported = await steps.start();
  if (reported === null || path.resolve(reported) !== to) {
    await steps.stop();
    return restore('The app could not start with the copied data.');
  }
  // The core runs on the copy; the old folder is no longer used.
  await rm(from, { recursive: true, force: true }).catch(() => undefined);
  return { status: 'moved', folder: to };
}
