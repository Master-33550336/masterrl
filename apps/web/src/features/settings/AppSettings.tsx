import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { describeError } from '@mrl/api-client';
import { KeyValueList, PlainError } from '@mrl/ui';
import { useCurrentScope } from '../../app/scopes';
import { getSession, mrl, type Schemas } from '../../app/session';
import { DesktopOnly } from './DesktopOnly';
import { useDesktopSettings } from './desktop-settings';

const SLEEP_KEY = ['desktop', 'sleep'] as const;

/** The desktop app itself: closing to the tray, keeping the computer awake, version. */
export default function AppSettings() {
  const bridge = getSession().desktop;
  const settings = useDesktopSettings();
  const queryClient = useQueryClient();
  // Electron main keeps the blocker across reloads; read it rather than assume "off".
  const sleep = useQuery({
    queryKey: SLEEP_KEY,
    queryFn: () => bridge?.desktop.sleepState() ?? Promise.reject(new Error('No desktop app.')),
    enabled: bridge !== null,
  });
  const keepAwake = useMutation({
    mutationFn: (on: boolean) =>
      bridge?.desktop.blockSleep(on) ?? Promise.reject(new Error('No desktop app.')),
    onSettled: () => queryClient.invalidateQueries({ queryKey: SLEEP_KEY }),
  });
  const info = useQuery({
    queryKey: ['desktop', 'info'],
    queryFn: () => bridge?.app.getInfo() ?? Promise.reject(new Error('No desktop app.')),
    enabled: bridge !== null,
  });
  if (!bridge) return <DesktopOnly what="The app's own settings" />;
  return (
    <div className="flex flex-col gap-3">
      {settings.failed && <p role="alert">Settings could not be saved. Try again.</p>}
      {settings.data && (
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            checked={settings.data.closeToTray}
            onChange={(e) => {
              settings.save({ closeToTray: e.target.checked });
            }}
          />
          Closing the window keeps MasterRL running in the tray
        </label>
      )}
      {sleep.data && (
        <label className="flex items-center gap-2">
          <input
            type="checkbox"
            checked={sleep.data.manual}
            disabled={keepAwake.isPending}
            onChange={(e) => {
              keepAwake.mutate(e.target.checked);
            }}
          />
          Keep this computer awake until the app closes
        </label>
      )}
      <p className="max-w-prose text-sm text-fg-muted">
        {sleep.data?.training
          ? 'Training is running on this computer, so the app keeps it awake now.'
          : 'While training runs on this computer, the app keeps it awake on its own.'}
      </p>
      {info.data && (
        <KeyValueList
          items={[
            { key: 'App version', value: info.data.version },
            { key: 'System', value: info.data.platform },
          ]}
        />
      )}
    </div>
  );
}

/**
 * Org setting: the workspaces where experimental methods may be picked (Doc 05 §18 row 21).
 * Only the org owner can change it; the core refuses others.
 */
export function ExperimentalMethods() {
  const { current } = useCurrentScope();
  const { org, workspace } = current;
  const queries = useQueryClient();
  const key = ['org-settings', org?.id];
  const settings = useQuery({
    queryKey: key,
    queryFn: () => mrl().GET('/api/v1/orgs/{org}/settings', { path: { org: org?.id ?? '' } }),
    enabled: org !== undefined,
  });
  const save = useMutation({
    // If-Match: a change another owner made since this read answers 412 instead of being lost.
    mutationFn: ({ etag, body }: { etag: string; body: Schemas['OrgSettingsPatch'] }) =>
      mrl().PATCH('/api/v1/orgs/{org}/settings', {
        path: { org: org?.id ?? '' },
        headers: { 'If-Match': etag },
        body,
      }),
    onSuccess: (data) => queries.setQueryData(key, data),
    onError: () => queries.invalidateQueries({ queryKey: key }),
  });
  if (!org || !workspace) return <p>Choose a workspace first.</p>;
  if (settings.isError) return <PlainError {...describeError(settings.error)} />;
  if (!settings.data) return null;
  const { etag, experimental_methods: value } = settings.data;
  const on = value === true || (Array.isArray(value) && value.includes(workspace.id));
  const listed = value === true ? org.workspaces.map((w) => w.id) : value === false ? [] : value;
  return (
    <div className="flex flex-col gap-3">
      <label className="flex items-center gap-2">
        <input
          type="checkbox"
          checked={on}
          disabled={save.isPending}
          onChange={(e) => {
            const next = e.target.checked
              ? [...listed, workspace.id]
              : listed.filter((id) => id !== workspace.id);
            save.mutate({ etag, body: { experimental_methods: next } });
          }}
        />
        Offer experimental methods in {workspace.name}
      </label>
      <p className="max-w-prose text-sm text-fg-muted">
        Experimental methods, like ORPO, CPO, SimPO and online DPO, come from parts of the training
        libraries that can change or disappear in any update. Runs with them may fail or give
        different results after an update. Only the org owner can change this.
      </p>
      {save.isError && <PlainError {...describeError(save.error)} />}
    </div>
  );
}
