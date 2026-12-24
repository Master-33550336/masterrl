import { randomBytes } from 'node:crypto';
import { existsSync } from 'node:fs';
import { appendFile } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import {
  app,
  BrowserWindow,
  clipboard,
  crashReporter,
  dialog,
  net,
  Notification,
  powerSaveBlocker,
  protocol,
  session,
  shell,
} from 'electron';
import { ActivityMonitor, describeChange } from './activity';
import { SignIn } from './auth';
import { agentConfigPath, linkLocalAgent } from './core/agent-config';
import { CoreClient } from './core/client';
import { proxyToCore } from './core/proxy';
import { GrpcPortMemory } from './core/ports';
import { CoreSupervisor, type CoreLaunch } from './core/supervisor';
import { NativeCrashes } from './crash/native';
import {
  dataFolderEnv,
  folderBytes,
  moveDataFolder,
  MOVE_FAILED,
  overlaps,
  pickedForTests,
  readDataId,
  removeOldCopy,
  switchDataFolder,
  type MoveSteps,
} from './data-folder';
import { agentCrashFolder, CrashReports } from './crash/reports';
import { deepLinkIn, routeDeepLink, SCHEME } from './deeplinks';
import { registerIpc } from './ipc';
import type { MoveResult } from './ipc.registry';
import { NavQueue } from './nav';
import { SleepGuard } from './power';
import { APP_URL, resolveAppFile } from './protocol';
import {
  browserLogFile,
  contentSecurityPolicy,
  DEV_CONTENT_SECURITY_POLICY,
  isAllowedExternal,
  pageNonce,
  windowOptions,
  withNonceMeta,
} from './security';
import { SettingsStore } from './settings';
import { AppTray } from './tray';
import { Updates } from './updates';

const devServerUrl = app.isPackaged ? undefined : process.env.MRL_DEV_SERVER_URL;
if (devServerUrl && !/^http:\/\/(localhost|127\.0\.0\.1):\d+\/?$/.test(devServerUrl)) {
  throw new Error('MRL_DEV_SERVER_URL must be a local address like http://localhost:5173.');
}
// Tests and side-by-side installs keep their own settings folder.
if (process.env.MRL_USER_DATA) app.setPath('userData', process.env.MRL_USER_DATA);
const rendererUrl = devServerUrl ?? APP_URL;
const rendererRoot = app.isPackaged
  ? path.join(process.resourcesPath, 'renderer')
  : path.join(app.getAppPath(), '../web/dist');

const originOf = (url: string) => {
  const parsed = new URL(url);
  return `${parsed.protocol}//${parsed.host}`;
};
const rendererOrigin = originOf(rendererUrl);

function isRendererPage(url: string): boolean {
  try {
    return originOf(url) === rendererOrigin;
  } catch {
    return false;
  }
}

/**
 * Opens the system browser. A dev build started with `MRL_BROWSER_LOG` (tests/e2e/desktop)
 * writes the address to that file instead, for the test to play the person in the browser.
 */
const browserLog = browserLogFile(app.isPackaged, process.env);
async function openInBrowser(url: string): Promise<void> {
  if (browserLog) await appendFile(browserLog, `${url}\n`, { mode: 0o600 });
  else await shell.openExternal(url);
}

function openExternal(url: string): void {
  if (isAllowedExternal(url)) void openInBrowser(url);
}

protocol.registerSchemesAsPrivileged([
  {
    scheme: 'app',
    privileges: {
      standard: true,
      secure: true,
      supportFetchAPI: true,
      corsEnabled: true,
      stream: true,
    },
  },
]);
app.enableSandbox();

app.on('web-contents-created', (_event, contents) => {
  contents.setWindowOpenHandler(({ url }) => {
    openExternal(url);
    return { action: 'deny' };
  });
  contents.on('will-navigate', (event) => {
    if (isRendererPage(event.url)) return;
    event.preventDefault();
    openExternal(event.url);
  });
  contents.on('will-attach-webview', (event) => {
    event.preventDefault();
  });
});

// ---- One app per account: a second start hands its deep link to the first and exits. ----
const primary = app.requestSingleInstanceLock();
if (!primary) app.quit();

const userData = app.getPath('userData');
const secret = randomBytes(32).toString('hex');
const rendererToken = randomBytes(32).toString('base64url');
const exe = (name: string) => (process.platform === 'win32' ? `${name}.exe` : name);
const agentConfig = agentConfigPath();
const linkAgent = app.isPackaged || process.env.MRL_AGENT_CONFIG !== undefined;
const settings = new SettingsStore(path.join(userData, 'desktop-settings.json'));
const reports = new CrashReports(
  [path.join(userData, 'crash-reports'), agentCrashFolder()].filter(
    (d, i, all): d is string => Boolean(d) && all.indexOf(d) === i,
  ),
);
// Native crashes of this process leave a local minidump (never uploaded), read on next start.
app.setPath('crashDumps', path.join(userData, 'Crashpad'));
const native = new NativeCrashes(app.getPath('crashDumps'), userData);
native.startReporter(crashReporter);
const nav = new NavQueue();
const sleep = new SleepGuard(powerSaveBlocker);

const grpcPorts = new GrpcPortMemory(path.join(userData, 'core', 'ports.json'));
const GRPC_ENV = 'MRL_SERVER__LISTENERS__GRPC';

async function coreLaunch(): Promise<CoreLaunch> {
  const program =
    process.env.MRL_CORE_BIN ??
    (app.isPackaged
      ? path.join(process.resourcesPath, 'bin', exe('mrl-server'))
      : path.join(app.getAppPath(), '../../target/debug', exe('mrl-server')));
  const config = process.env.MRL_CORE_CONFIG;
  // The folder chosen with "Move data folder" (Settings, Data); else the core's default.
  const data = dataFolderEnv(settings.get().dataDir);
  return {
    program,
    args: ['--mode', 'solo', '--stop-on-stdin-close', ...(config ? ['--config', config] : [])],
    env: {
      ...process.env,
      MRL_LAUNCH_SECRET: secret,
      MRL_CRASH_DIR: reports.folder,
      ...(process.env.MRL_AGENT_CONFIG ? { MRL_DESKTOP__AGENT_CONFIG: agentConfig } : {}),
      // The same gRPC port as last time, so running agents keep reaching the gateway.
      [GRPC_ENV]: process.env[GRPC_ENV] ?? `127.0.0.1:${String(await grpcPorts.choose())}`,
      ...data,
    },
  };
}

let activity: ActivityMonitor | null = null;
const supervisor: CoreSupervisor = new CoreSupervisor({
  secret,
  launch: coreLaunch,
  log: (m) => {
    console.warn(`MasterRL core: ${m}`);
  },
  onReady: (ep) => {
    activity?.start();
    if (ep.grpcPort) {
      void grpcPorts.remember(ep.grpcPort).catch((e: unknown) => {
        console.warn(`MasterRL: the core's gRPC port was not remembered: ${String(e)}`);
      });
    }
    if (linkAgent) {
      void linkLocalAgent(agentConfig, secret, {
        serverUrl: `http://127.0.0.1:${String(ep.port)}`,
        secretFile: path.join(userData, 'core', 'launch-secret'),
        gateway: ep.grpcPort ? `127.0.0.1:${String(ep.grpcPort)}` : undefined,
      }).catch((e: unknown) => {
        console.warn(`MasterRL: the local agent's settings were not updated: ${String(e)}`);
      });
    }
  },
  onLost: () => activity?.stop({ reconnecting: true }),
});
const core = new CoreClient(() => supervisor.endpoint(), secret);
const signIn = new SignIn({
  core,
  // Linux desktops may not hand `masterrl://` links to the app; a loopback page always works.
  loopback: process.platform === 'linux' || process.env.MRL_SIGNIN_LOOPBACK === '1',
  openBrowser: openInBrowser,
});
const updates = new Updates({
  core,
  updater: async () => {
    const { autoUpdater } = await import('electron-updater');
    const feed = process.env.MRL_UPDATE_FEED_URL;
    if (feed && /^(https:\/\/|http:\/\/127\.0\.0\.1:\d+\/)/.test(feed)) {
      autoUpdater.setFeedURL({ provider: 'generic', url: feed });
      autoUpdater.forceDevUpdateConfig = !app.isPackaged;
    }
    return autoUpdater;
  },
});

// ---- The window, which closes to the tray. ----
let win: BrowserWindow | null = null;
let tray: AppTray | null = null;
let quitting = false;
let initialized = false;
const coldLinks: string[] = [];

function showWindow(route?: string): void {
  if (!initialized || quitting) return;
  if (win) {
    if (win.isMinimized()) win.restore();
    win.show();
    win.focus();
    if (route) nav.push(route);
    return;
  }
  const window = new BrowserWindow(windowOptions(path.join(__dirname, '../preload/index.cjs')));
  win = window;
  window.once('ready-to-show', () => {
    window.show();
  });
  window.on('closed', () => {
    if (win === window) win = null;
  });
  window.webContents.on('render-process-gone', (_e, details) => {
    if (details.reason === 'clean-exit') return;
    void reports
      .write('desktop', {
        version: app.getVersion(),
        message: `The window stopped: ${details.reason}`,
      })
      .then((id) => {
        if (!window.isDestroyed() && !quitting) {
          void window.loadURL(`${rendererUrl}#/settings/crash/${id}`);
        }
      });
  });
  void window.loadURL(route ? `${rendererUrl}#${route}` : rendererUrl);
}

function handleDeepLink(raw: string): void {
  if (!initialized) {
    if (coldLinks.length < 16) coldLinks.push(raw);
    return;
  }
  routeDeepLink(raw, {
    completeSignIn: (flow, code) => signIn.complete(flow, code),
    navigate: (route) => {
      showWindow(route);
    },
  });
}

process.on('uncaughtException', () => {
  console.error('MasterRL: the desktop app stopped unexpectedly.');
  void reports
    .write('desktop', {
      version: app.getVersion(),
      message: 'The desktop app stopped unexpectedly.',
    })
    .then((id) => {
      showWindow(`/settings/crash/${id}`);
    });
});

app.on('second-instance', (_event, argv) => {
  const link = deepLinkIn(argv);
  if (link) handleDeepLink(link);
  else showWindow();
});
app.on('open-url', (event, url) => {
  event.preventDefault();
  handleDeepLink(url);
});
app.on('child-process-gone', (_event, details) => {
  if (details.reason === 'clean-exit' || details.reason === 'killed') return;
  void reports.write('desktop', {
    version: app.getVersion(),
    message: `A helper process (${details.type}) stopped: ${details.reason}`,
  });
});

async function stopCore(): Promise<void> {
  activity?.stop();
  sleep.set('manual', false);
  await supervisor.stop();
}

/** The data folder the core reports, or null (it runs a database the person runs). */
async function coreDataDir(): Promise<string | null> {
  const s = await core.call<{ data_dir?: string | null }>('GET', '/api/v1/desktop/state');
  return s.ok ? (s.value.data_dir ?? null) : null;
}

/** Starts the core; its data folder once it is ready, or null when it does not start. */
async function startCore(): Promise<string | null> {
  supervisor.start();
  let s = supervisor.status();
  const end = Date.now() + 180_000;
  while (s.phase === 'starting' && Date.now() < end) s = await supervisor.watch(s.version);
  return s.phase === 'ready' ? coreDataDir() : null;
}

/** Asks for a folder (an unpackaged build under test reads `MRL_PICK_FOLDER`). */
async function pickFolder(options: Electron.OpenDialogOptions): Promise<string | undefined> {
  const preset = pickedForTests(app.isPackaged, process.env);
  if (preset) return preset;
  const pick = await (win ? dialog.showOpenDialog(win, options) : dialog.showOpenDialog(options));
  return pick.canceled ? undefined : pick.filePaths[0];
}

const dataSteps = (): MoveSteps => ({
  previous: settings.get().dataDir,
  stop: stopCore,
  save: async (dataDir) => {
    await settings.set({ dataDir });
  },
  start: startCore,
});

/** One data-folder action at a time; each stops and starts the core. */
let dataBusy = false;
async function dataAction(run: () => Promise<MoveResult>): Promise<MoveResult> {
  if (dataBusy)
    return { status: 'failed', code: MOVE_FAILED, detail: 'Another data action is running.' };
  dataBusy = true;
  try {
    return await run();
  } finally {
    dataBusy = false;
  }
}

const moveData = () =>
  dataAction(async () => {
    if (supervisor.status().phase !== 'ready') {
      return {
        status: 'failed',
        code: MOVE_FAILED,
        detail:
          'The core is not running. Wait until it has started (or fix what it shows), then try again.',
      };
    }
    const left = await oldCopy();
    if (left) {
      return {
        status: 'failed',
        code: MOVE_FAILED,
        detail: `The copy from the last move is still in ${left}. Remove it or keep it (Settings, Data), then move again.`,
      };
    }
    const from = await coreDataDir();
    if (!from) {
      return {
        status: 'failed',
        code: MOVE_FAILED,
        detail: 'This core uses a database you run yourself, so the app does not keep its data.',
      };
    }
    const chosen = await pickFolder({
      title: 'Choose where to keep the MasterRL data',
      buttonLabel: 'Move here',
      properties: ['openDirectory', 'createDirectory'],
    });
    if (!chosen) return { status: 'cancelled' };
    const result = await moveDataFolder(from, chosen, dataSteps());
    if (result.status === 'moved') {
      const wasDefault = settings.get().dataDir === undefined;
      await settings.set({ oldDataDir: from, ...(wasDefault ? { defaultDataDir: from } : {}) });
    }
    return result;
  });

/** Switches folders; a folder back in use is no longer a copy left behind. */
const switchData = (folder: string | undefined) => switchDataFolder(folder, dataSteps());

/**
 * The copy the last move left behind, while it exists and is not the folder in use (after
 * "Use the default folder" the default may be that copy).
 */
async function oldCopy(): Promise<string | null> {
  const { dataDir, oldDataDir, defaultDataDir } = settings.get();
  if (!oldDataDir || !existsSync(oldDataDir)) return null;
  const inUse = dataDir ?? defaultDataDir;
  return inUse && (await overlaps(oldDataDir, inUse)) !== false ? null : oldDataDir;
}

const locateData = () =>
  dataAction(async () => {
    const chosen = await pickFolder({
      title: 'Where is the MasterRL data folder now?',
      buttonLabel: 'Use this folder',
      properties: ['openDirectory'],
    });
    return chosen ? switchData(chosen) : { status: 'cancelled' };
  });

void app.whenReady().then(async () => {
  if (!primary) return;
  await native.collect(reports, app.getVersion()).catch(() => null);
  if (process.env.MRL_NO_PROTOCOL_REGISTER !== '1') {
    if (process.defaultApp && process.argv[1]) {
      app.setAsDefaultProtocolClient(SCHEME, process.execPath, [path.resolve(process.argv[1])]);
    } else {
      app.setAsDefaultProtocolClient(SCHEME);
    }
  }
  session.defaultSession.setPermissionRequestHandler((_contents, _permission, callback) => {
    callback(false);
  });
  session.defaultSession.setPermissionCheckHandler(() => false);

  protocol.handle('app', async (request) => {
    if (new URL(request.url).pathname.startsWith('/api/')) {
      return proxyToCore(request, {
        token: rendererToken,
        target: () => {
          const ep = supervisor.endpoint();
          return ep ? { port: ep.port, secret } : null;
        },
        allowOrigin: devServerUrl ? rendererOrigin : undefined,
      });
    }
    const file = resolveAppFile(rendererRoot, request.url);
    if (!file) return new Response('Not found', { status: 404 });
    try {
      const response = await net.fetch(pathToFileURL(file).toString());
      const headers = new Headers(response.headers);
      const nonce = pageNonce();
      headers.set('Content-Security-Policy', contentSecurityPolicy(nonce));
      headers.set('X-Content-Type-Options', 'nosniff');
      if (!file.endsWith('.html')) {
        return new Response(response.body, { status: response.status, headers });
      }
      headers.delete('Content-Length');
      const html = withNonceMeta(await response.text(), nonce);
      return new Response(html, { status: response.status, headers });
    } catch {
      return new Response('Not found', { status: 404 });
    }
  });

  if (devServerUrl) {
    session.defaultSession.webRequest.onHeadersReceived((details, callback) => {
      callback({
        responseHeaders: {
          ...details.responseHeaders,
          'Content-Security-Policy': [DEV_CONTENT_SECURITY_POLICY],
        },
      });
    });
  }

  await settings.load();
  activity = new ActivityMonitor({
    core,
    onRunning: (jobs) => tray?.setJobs(jobs),
    onTraining: (active) => sleep.set('training', active),
    onChange: (c) => {
      if (!Notification.isSupported()) return;
      const n = new Notification(describeChange(c));
      n.on('click', () => {
        showWindow('/');
      });
      n.show();
    },
  });

  registerIpc(isRendererPage, {
    'app:getVersion': () => app.getVersion(),
    'app:getInfo': () => ({
      version: app.getVersion(),
      platform: process.platform,
      packaged: app.isPackaged,
    }),
    'app:showFolder': async (which) => {
      let dir: string | null | undefined = reports.folder;
      if (which === 'data') {
        const s = await core.call<{ data_dir?: string | null }>('GET', '/api/v1/desktop/state');
        dir = s.ok ? s.value.data_dir : null;
      } else if (which === 'backups') {
        const b = await core.call<{ folder?: string | null }>('GET', '/api/v1/desktop/backups');
        dir = b.ok ? b.value.folder : null;
      }
      return dir ? (await shell.openPath(dir)) === '' : false;
    },
    'core:connection': () => ({ proxyOrigin: 'app://app', token: rendererToken }),
    'core:status': () => supervisor.status(),
    'core:watch': (seen) => supervisor.watch(seen),
    'core:restart': () => supervisor.restart(),
    'auth:signIn': (provider) => signIn.start(provider),
    'auth:cancelSignIn': () => signIn.cancel(),
    'desktop:blockSleep': (on) => sleep.set('manual', on),
    'desktop:sleepState': () => sleep.state(),
    'nav:next': () => nav.next(),
    'crash:list': () => reports.list(),
    'crash:read': (id) => reports.read(id),
    'crash:copy': async (id) => {
      await clipboard.writeText(await reports.read(id));
      return true;
    },
    'crash:delete': (id) => reports.delete(id),
    'crash:openIssue': async (id) => {
      await openInBrowser(await reports.issueUrl(id));
      return true;
    },
    'workspace:open': async (address) => {
      const profile = await core.call<{ team_memberships?: { address: string }[] }>(
        'GET',
        '/api/v1/sync/profile',
      );
      if (!profile.ok || !profile.value.team_memberships?.some((t) => t.address === address)) {
        return false;
      }
      try {
        const url = new URL(address);
        const loopback =
          url.protocol === 'http:' && ['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname);
        if ((url.protocol !== 'https:' && !loopback) || url.username || url.password) return false;
        await openInBrowser(url.href);
        return true;
      } catch {
        return false;
      }
    },
    'update:status': () => updates.status(),
    'update:check': () => updates.check(),
    'update:install': () => updates.install(),
    'data:move': moveData,
    'data:status': async () => {
      const { dataDir, oldDataDir, defaultDataDir } = settings.get();
      const left = await oldCopy();
      return {
        folder: dataDir ?? null,
        missing: dataDir !== undefined && readDataId(dataDir) === null,
        oldCopy: left ? { folder: left, bytes: await folderBytes(left) } : null,
        defaultIsOldCopy:
          !!oldDataDir && !!defaultDataDir && (await overlaps(oldDataDir, defaultDataDir)) === true,
      };
    },
    'data:locate': locateData,
    'data:useDefault': () => dataAction(() => switchData(undefined)),
    'data:removeOldCopy': async () => {
      const old = await oldCopy();
      if (!old) return { status: 'failed', detail: 'There is no old copy that is not in use.' };
      const current = supervisor.status().phase === 'ready' ? await coreDataDir() : null;
      const done = await removeOldCopy(old, current);
      if (done.status === 'removed') await settings.set({ oldDataDir: undefined });
      return done;
    },
    'data:keepOldCopy': async () => {
      await settings.set({ oldDataDir: undefined });
      return true;
    },
    'settings:get': () => settings.get(),
    'settings:set': (patch) => settings.set(patch),
  });

  tray = new AppTray({
    open: () => {
      showWindow();
    },
    quit: () => {
      app.quit();
    },
  });
  supervisor.start();
  initialized = true;
  const link = deepLinkIn(process.argv);
  showWindow();
  if (link) handleDeepLink(link);
  for (const url of coldLinks.splice(0)) handleDeepLink(url);
  if (settings.get().checkForUpdates && app.isPackaged) {
    setTimeout(() => void updates.check(), 10_000);
  }

  app.on('activate', () => {
    showWindow();
  });
});

// Closing the window frees it; the app, the core and training go on in the tray.
app.on('window-all-closed', () => {
  if (!settings.get().closeToTray || !tray) app.quit();
});

// Quit order: the core stops taking work and drains, then its PostgreSQL stops. Agents and
// training are user services and keep running.
app.on('before-quit', (event) => {
  if (quitting) return;
  event.preventDefault();
  quitting = true;
  void stopCore().finally(() => {
    tray?.destroy();
    native.quitNormally();
    app.quit();
  });
});
