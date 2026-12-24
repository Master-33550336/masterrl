import { mkdir, readFile, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import * as z from 'zod/mini';
import type { DesktopSettings } from './ipc.registry';

const schema = z.object({
  closeToTray: z.catch(z.boolean(), true),
  checkForUpdates: z.catch(z.boolean(), true),
  dataDir: z.catch(z.optional(z.string()), undefined),
  oldDataDir: z.catch(z.optional(z.string()), undefined),
  defaultDataDir: z.catch(z.optional(z.string()), undefined),
});

/**
 * What is saved: the renderer's settings plus the data folder chosen by "Move data folder"
 * (absent: the core's default), the copy that move left behind until the person removes or
 * keeps it, and the core's default folder as seen when a move left it. The renderer never sets
 * these; only the data actions in Electron main do.
 */
export type StoredSettings = DesktopSettings & {
  dataDir?: string;
  oldDataDir?: string;
  defaultDataDir?: string;
};

/** The desktop app's own settings, kept in `<userData>/desktop-settings.json`. */
export class SettingsStore {
  private current: StoredSettings = { closeToTray: true, checkForUpdates: true };
  private writing: Promise<void> = Promise.resolve();

  constructor(private readonly file: string) {}

  /** Reads the file; a missing or damaged one means the defaults. */
  async load(): Promise<StoredSettings> {
    let raw: unknown = {};
    try {
      raw = JSON.parse(await readFile(this.file, 'utf8'));
    } catch {
      raw = {};
    }
    this.current = schema.parse(raw !== null && typeof raw === 'object' ? raw : {});
    return this.current;
  }

  get(): StoredSettings {
    return this.current;
  }

  /** Saves a change (writes one at a time, each fully or not at all). */
  async set(patch: Partial<StoredSettings>): Promise<StoredSettings> {
    const write = this.writing.then(async () => {
      const next = schema.parse({ ...this.current, ...patch });
      await mkdir(path.dirname(this.file), { recursive: true });
      const partial = `${this.file}.partial`;
      await writeFile(partial, JSON.stringify(next, null, 2), { mode: 0o600 });
      await rename(partial, this.file);
      this.current = next;
      return next;
    });
    this.writing = write.then(
      () => undefined,
      () => undefined,
    );
    return write;
  }
}
