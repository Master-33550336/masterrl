import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { expect, it } from 'vitest';
import { SettingsStore } from './settings';

it('keeps the committed settings and recovers after a failed write', async () => {
  const dir = await mkdtemp(path.join(tmpdir(), 'mrl-settings-'));
  const file = path.join(dir, 'settings.json');
  try {
    const store = new SettingsStore(file);
    await mkdir(file);
    await expect(store.set({ closeToTray: false })).rejects.toThrow();
    expect(store.get().closeToTray).toBe(true);
    await rm(file, { recursive: true });
    await expect(store.set({ checkForUpdates: false })).resolves.toEqual({
      closeToTray: true,
      checkForUpdates: false,
    });
    expect(await new SettingsStore(file).load()).toEqual(store.get());
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

it('keeps the chosen data folder across starts, and forgets it when set back', async () => {
  const dir = await mkdtemp(path.join(tmpdir(), 'mrl-settings-'));
  const file = path.join(dir, 'settings.json');
  try {
    const store = new SettingsStore(file);
    await store.set({ dataDir: '/Volumes/Big/MasterRL' });
    expect((await new SettingsStore(file).load()).dataDir).toBe('/Volumes/Big/MasterRL');
    await store.set({ dataDir: undefined });
    expect((await new SettingsStore(file).load()).dataDir).toBeUndefined();
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
