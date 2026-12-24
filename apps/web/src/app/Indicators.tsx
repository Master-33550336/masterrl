import { useQuery } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { Icon } from '@mrl/ui';
import { useCurrentScope } from './scopes';
import { mrl } from './session';

const ended = new Set(['COMPLETED', 'FAILED', 'CANCELLED', 'REJECTED']);
const link = 'inline-flex items-center gap-1 rounded-md px-2 py-1 text-sm hover:bg-surface';

/** Top-bar "Jobs (n)" and "Alerts (n)" (Doc 10 §3). Hidden until the counts load. */
// ponytail: polls the first page every 15 s; switch to the jobs/alerts event topics if it lags.
export function Indicators() {
  const project = useCurrentScope().current.project?.id;
  const jobs = useQuery({
    queryKey: ['top bar jobs', project],
    enabled: !!project,
    refetchInterval: 15_000,
    queryFn: () => mrl().GET('/api/v1/jobs', { query: { project, limit: '200' } }),
  });
  const alerts = useQuery({
    queryKey: ['top bar alerts'],
    refetchInterval: 15_000,
    queryFn: () => mrl().GET('/api/v1/alerts', { query: { state: 'OPEN', limit: '50' } }),
  });
  const active = jobs.data?.items.filter((j) => !ended.has(j.state)).length;
  const open = alerts.data?.items.length;
  return (
    <>
      {active !== undefined && (
        <Link to="/queue" className={link} aria-label={`Jobs: ${String(active)} active`}>
          <Icon name="list" />
          Jobs ({active})
        </Link>
      )}
      {open !== undefined && (
        <Link
          to="/alerts"
          className={link + (open > 0 ? ' text-danger' : '')}
          aria-label={`Alerts: ${String(open)}${alerts.data?.next_cursor ? ' or more' : ''} open`}
        >
          <Icon name="alert" />
          Alerts ({open}
          {alerts.data?.next_cursor ? '+' : ''})
        </Link>
      )}
    </>
  );
}
