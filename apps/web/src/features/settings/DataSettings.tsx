import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { describeError } from '@mrl/api-client';
import {
  AsyncView,
  Button,
  ConfirmDialog,
  formatBytes,
  formatDateTime,
  KeyValueList,
  PlainError,
} from '@mrl/ui';
import {
  DESKTOP_STATE_KEY,
  getSession,
  mrl,
  useDesktopState,
  type Schemas,
} from '../../app/session';
import { DesktopOnly } from './DesktopOnly';
import { pendingOperation } from './pending-operation';

/** Query key of `GET /api/v1/desktop/backups`. */
export const BACKUPS_KEY = ['desktop', 'backups'] as const;

const reasons: Record<string, string> = {
  daily: 'Daily',
  manual: 'Made by you',
  'before-update': 'Before an app update',
  'before-restore': 'Before a restore',
};

function reasonText(reason: string): string {
  return reasons[reason] ?? (reason.startsWith('pre-') ? 'Before a database change' : reason);
}

function Backups() {
  const bridge = getSession().desktop;
  const queryClient = useQueryClient();
  const [chosen, setChosen] = useState<Schemas['DesktopBackup'] | null>(null);
  const [said, setSaid] = useState('');
  const list = useQuery({
    queryKey: BACKUPS_KEY,
    queryFn: () => mrl().GET('/api/v1/desktop/backups'),
  });
  const create = useMutation({
    mutationFn: () =>
      // Every "Back up now" makes the same thing: a retry after a lost reply is one backup.
      pendingOperation('backup', '', (id) =>
        mrl().POST('/api/v1/desktop/backups', { headers: { 'idempotency-key': id } }),
      ),

    onSuccess: async (made) => {
      setSaid(`Backup made: ${formatDateTime(new Date(made.created_at ?? Date.now()))}.`);
      await queryClient.invalidateQueries({ queryKey: BACKUPS_KEY });
    },
  });
  const restore = useMutation({
    mutationFn: (name: string) =>
      mrl().POST('/api/v1/desktop/backups/{name}/restore', { path: { name } }),
    onSuccess: async (done) => {
      setSaid(
        `Restored. The data from just before is kept as a backup too (${done.safety_backup}). The core restarts now.`,
      );
      // The core reads the restored database when it starts again.
      if (done.restart_required) await bridge?.core.restart();
      await queryClient.invalidateQueries();
    },
  });
  const failure = create.error ?? restore.error;
  const error = failure ? describeError(failure) : null;

  return (
    <AsyncView
      noun="backups"
      status={list.status}
      data={list.data}
      error={describeError(list.error)}
      onRetry={() => void list.refetch()}
      empty={{ title: '', description: '' }}
    >
      {(data) =>
        !data.available ? (
          <p className="text-fg-muted">
            This core uses a database you run yourself, so the app does not back it up.
          </p>
        ) : (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap gap-2">
              <Button
                variant="primary"
                disabled={create.isPending || restore.isPending}
                onClick={() => {
                  setSaid('');
                  create.mutate();
                }}
              >
                {create.isPending ? 'Backing up…' : 'Back up now'}
              </Button>
              {bridge && (
                <Button onClick={() => void bridge.app.showFolder('backups')}>
                  Show the backup folder
                </Button>
              )}
            </div>
            <p role="status" className="min-h-6">
              {restore.isPending ? 'Restoring… this can take a minute.' : said}
            </p>
            {error && (
              <PlainError
                headingLevel={3}
                code={error.code}
                detail={error.detail}
                traceId={error.traceId}
              />
            )}
            {data.items.length === 0 ? (
              <p className="text-fg-muted">No backups yet. The app makes one every day.</p>
            ) : (
              <ul aria-label="Backups" className="flex flex-col divide-y divide-border">
                {data.items.map((b) => (
                  <li key={b.name} className="flex flex-wrap items-center gap-3 py-2">
                    <span className="flex-1">
                      {b.created_at ? formatDateTime(new Date(b.created_at)) : b.name}
                      <span className="ml-2 text-fg-muted">
                        {reasonText(b.reason)} · {formatBytes(b.size_bytes)}
                      </span>
                    </span>
                    <Button
                      size="sm"
                      disabled={restore.isPending || create.isPending}
                      onClick={() => {
                        setChosen(b);
                      }}
                    >
                      Restore
                    </Button>
                  </li>
                ))}
              </ul>
            )}
            <ConfirmDialog
              open={chosen !== null}
              title="Restore this backup?"
              description={
                <>
                  Everything the app keeps (projects, runs, settings) goes back to how it was on{' '}
                  {chosen?.created_at ? formatDateTime(new Date(chosen.created_at)) : chosen?.name}.
                  The data from just before is backed up first, so you can undo this. Training on
                  your machines keeps running.
                </>
              }
              actionLabel="Restore"
              onCancel={() => {
                setChosen(null);
              }}
              onConfirm={() => {
                if (chosen) restore.mutate(chosen.name);
                setChosen(null);
                setSaid('');
              }}
            />
          </div>
        )
      }
    </AsyncView>
  );
}

/**
 * "Move data folder": the person picks a folder (a bigger drive), the app copies its data
 * there and starts again on the copy. Also offered at first run (onboarding Welcome).
 */
export function MoveDataFolder({ label = 'Move data folder' }: { label?: string }) {
  const bridge = getSession().desktop;
  const queryClient = useQueryClient();
  const [asking, setAsking] = useState(false);
  const move = useMutation({
    mutationFn: async () => {
      if (!bridge) throw new Error('Moving the data folder needs the desktop app.');
      return bridge.data.move();
    },
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: DESKTOP_STATE_KEY });
      await queryClient.invalidateQueries({ queryKey: DATA_FOLDER_KEY });
    },
  });
  const done = move.data;
  return (
    <div className="flex flex-col gap-2">
      <div>
        <Button
          size="sm"
          disabled={move.isPending}
          onClick={() => {
            setAsking(true);
          }}
        >
          {move.isPending ? 'Moving the data…' : label}
        </Button>
      </div>
      <p role="status" className="text-sm">
        {move.isPending
          ? 'Copying the data. The app is paused until the copy is checked; this can take a while.'
          : done?.status === 'moved'
            ? `Moved. The app now keeps its data in ${done.folder}.`
            : ''}
      </p>
      {done?.status === 'failed' && (
        <PlainError headingLevel={3} code={done.code} detail={done.detail} />
      )}
      {move.error && <PlainError headingLevel={3} detail={move.error.message} />}
      <ConfirmDialog
        open={asking}
        title="Move the data folder?"
        description={
          <>
            Choose a folder, for example on a bigger drive. The app stops its core, copies
            everything it keeps (database, models, checkpoints, backups) into a MasterRL folder
            there, checks the copy and starts again from it. The old folder is kept until you remove
            it here. If anything fails, the app keeps using the old folder. Training on your
            machines keeps running.
          </>
        }
        actionLabel="Choose a folder"
        onCancel={() => {
          setAsking(false);
        }}
        onConfirm={() => {
          setAsking(false);
          move.mutate();
        }}
      />
    </div>
  );
}

/** Query key of the desktop app's data-folder status (`window.mrl.data.status`). */
const DATA_FOLDER_KEY = ['desktop', 'data-folder'] as const;

/**
 * A chosen data folder that went missing (its drive is disconnected): locate it, or go back
 * to the default folder. And the copy a move left behind, removed only when asked.
 */
function DataFolderActions() {
  const bridge = getSession().desktop;
  const queryClient = useQueryClient();
  const [asking, setAsking] = useState<'default' | 'remove' | null>(null);
  const status = useQuery({
    queryKey: DATA_FOLDER_KEY,
    queryFn: () => bridge?.data.status() ?? null,
    enabled: bridge !== null,
  });
  const refresh = async () => {
    await queryClient.invalidateQueries({ queryKey: DATA_FOLDER_KEY });
    await queryClient.invalidateQueries({ queryKey: DESKTOP_STATE_KEY });
  };
  const change = useMutation({
    mutationFn: async (how: 'locate' | 'default') => {
      if (!bridge) throw new Error('This needs the desktop app.');
      return how === 'locate' ? bridge.data.locate() : bridge.data.useDefault();
    },
    onSuccess: refresh,
  });
  const remove = useMutation({
    mutationFn: async () => {
      if (!bridge) throw new Error('This needs the desktop app.');
      return bridge.data.removeOldCopy();
    },
    onSuccess: refresh,
  });
  const keep = useMutation({
    mutationFn: async () => {
      if (!bridge) throw new Error('This needs the desktop app.');
      return bridge.data.keepOldCopy();
    },
    onSuccess: refresh,
  });
  const data = status.data;
  if (!data) return null;
  const changed = change.data;
  const removed = remove.data;
  return (
    <div className="flex flex-col gap-2">
      {data.missing && (
        <PlainError
          headingLevel={3}
          code="MRL-ENV-996"
          detail={`The data folder ${data.folder ?? ''} can't be found.`}
        />
      )}
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          disabled={change.isPending}
          onClick={() => {
            change.mutate('locate');
          }}
        >
          {data.missing ? 'Locate the folder' : 'Use another data folder'}
        </Button>
        {data.missing && (
          <Button
            size="sm"
            disabled={change.isPending}
            onClick={() => {
              setAsking('default');
            }}
          >
            Use the default folder
          </Button>
        )}
      </div>
      <p role="status" className="text-sm">
        {change.isPending
          ? 'Starting the app on that folder…'
          : changed?.status === 'moved'
            ? `The app now keeps its data in ${changed.folder}.`
            : removed?.status === 'removed'
              ? 'The old copy was removed.'
              : ''}
      </p>
      {changed?.status === 'failed' && (
        <PlainError headingLevel={3} code={changed.code} detail={changed.detail} />
      )}
      {data.oldCopy && (
        <div className="flex flex-col gap-2">
          <p className="max-w-prose text-sm">
            The data from before the move is still in {data.oldCopy.folder} (
            {formatBytes(data.oldCopy.bytes)}). The app no longer uses it.
          </p>
          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              disabled={remove.isPending || keep.isPending}
              onClick={() => {
                setAsking('remove');
              }}
            >
              {remove.isPending ? 'Removing…' : 'Remove the old copy'}
            </Button>
            <Button
              size="sm"
              disabled={remove.isPending || keep.isPending}
              onClick={() => {
                keep.mutate();
              }}
            >
              Keep it
            </Button>
          </div>
        </div>
      )}
      {removed?.status === 'failed' && <PlainError headingLevel={3} detail={removed.detail} />}
      {(change.error ?? remove.error ?? keep.error) && (
        <PlainError
          headingLevel={3}
          detail={(change.error ?? remove.error ?? keep.error)?.message}
        />
      )}
      <ConfirmDialog
        open={asking === 'default'}
        title="Use the default folder?"
        description={
          <>
            {data.defaultIsOldCopy
              ? 'The default folder holds the copy from before the move. Anything done since the move (runs, models, settings) is only in the missing folder and is not shown until you locate it again.'
              : 'The app starts on its default data folder. If nothing is kept there, it starts with no projects, runs or models.'}{' '}
            The data in the missing folder is not changed; you can locate it later with Use another
            data folder.
          </>
        }
        actionLabel="Use the default folder"
        onCancel={() => {
          setAsking(null);
        }}
        onConfirm={() => {
          setAsking(null);
          change.mutate('default');
        }}
      />
      <ConfirmDialog
        open={asking === 'remove'}
        title="Remove the old copy?"
        description={
          <>
            This permanently deletes {data.oldCopy?.folder} ({formatBytes(data.oldCopy?.bytes ?? 0)}
            ). It can't be undone. The data the app uses now is not touched.
          </>
        }
        actionLabel="Remove the old copy"
        onCancel={() => {
          setAsking(null);
        }}
        onConfirm={() => {
          setAsking(null);
          remove.mutate();
        }}
      />
    </div>
  );
}

/** Where the app keeps its data, and its database backups. */
export default function DataSettings() {
  const bridge = getSession().desktop;
  const state = useDesktopState();
  if (!bridge) return <DesktopOnly what="Data and backups" />;
  return (
    <div className="flex flex-col gap-4">
      <AsyncView
        noun="the data folder"
        status={state.status}
        data={state.data}
        error={describeError(state.error)}
        onRetry={() => void state.refetch()}
        empty={{ title: '', description: '' }}
      >
        {(data) => (
          <div className="flex flex-col gap-2">
            <KeyValueList
              items={[
                { key: 'Data folder', value: data.data_dir ?? 'Kept by your own database' },
                { key: 'Core version', value: data.version },
              ]}
            />
            <div>
              <Button size="sm" onClick={() => void bridge.app.showFolder('data')}>
                Show the data folder
              </Button>
            </div>
          </div>
        )}
      </AsyncView>
      {/* Outside the state view: the core is stopped (or can't start) during these. */}
      <DataFolderActions />
      <MoveDataFolder />
      <section aria-labelledby="backups-title">
        <h3 id="backups-title" className="mb-2 font-semibold">
          Backups
        </h3>
        <Backups />
      </section>
    </div>
  );
}
