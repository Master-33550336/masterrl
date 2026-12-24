import { useQuery } from '@tanstack/react-query';
import { useScopeTree } from '../../app/scopes';
import { mrl, type Schemas } from '../../app/session';

/** Query key of `GET /orgs/{org}/settings`, shared with the Settings switch. */
export const orgSettingsKey = (org: string | undefined) => ['org-settings', org];

export function useOrgSettings(org: string | undefined) {
  return useQuery({
    queryKey: orgSettingsKey(org),
    queryFn: () => mrl().GET('/api/v1/orgs/{org}/settings', { path: { org: org ?? '' } }),
    enabled: org !== undefined,
  });
}

/** Whether the org setting turns experimental methods on in `workspace` (as the core decides). */
export function experimentalOn(
  value: Schemas['ExperimentalMethods'] | undefined,
  workspace: string | undefined,
) {
  return value === true || (Array.isArray(value) && !!workspace && value.includes(workspace));
}

/** Whether `workspace` in `org` offers experimental methods; off until known or unreadable. */
export function useWorkspaceExperimental(org: string | undefined, workspace: string | undefined) {
  const settings = useOrgSettings(org);
  return experimentalOn(settings.data?.experimental_methods, workspace);
}

/**
 * Whether `project`'s workspace offers experimental methods (Doc 05 §18: hidden unless the
 * workspace enables them). Off until known, and off when the settings can't be read, since the
 * core refuses them then anyway (MRL-CAP-022).
 */
export function useExperimentalMethods(project: string) {
  const tree = useScopeTree();
  const orgs = tree.data?.orgs ?? [];
  const has = (w: (typeof orgs)[number]['workspaces'][number]) =>
    w.projects.some((p) => p.id === project);
  const org = orgs.find((o) => o.workspaces.some(has));
  return useWorkspaceExperimental(org?.id, org?.workspaces.find(has)?.id);
}

/** Whether a guided plan runs its method on an engine that offers it only as experimental. */
export function isExperimentalPlan(
  items: readonly Schemas['CapabilityItem'][] | undefined,
  plan: Pick<Schemas['GuidedPlan'], 'method' | 'engine'>,
) {
  return !!items?.some(
    (i) =>
      i.maturity === 'experimental' &&
      i.algorithm === plan.method &&
      i.engine + '@' + i.version === plan.engine,
  );
}
