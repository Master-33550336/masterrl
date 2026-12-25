import { useQuery } from '@tanstack/react-query';
import { StateChip } from '@mrl/ui';
import { useCurrentScope } from '../../app/scopes';
import { mrl } from '../../app/session';
import { Failure, linkClass, recordHref } from '../../app/shared';
import { TRAINING_RUNS } from './RunsPage';

const ended = new Set(['COMPLETED', 'FAILED', 'CANCELLED', 'REJECTED']);

/** Home card: how many runs are going and the latest few (Doc 10 §4.1). */
export default function RunsHomeCard() {
  const project = useCurrentScope().current.project?.id;
  const runs = useQuery({
    queryKey: ['home runs', project],
    enabled: !!project,
    queryFn: () =>
      mrl().GET('/api/v1/projects/{prj}/runs', {
        path: { prj: project ?? '' },
        query: { filter: TRAINING_RUNS },
      }),
  });
  const items = runs.data?.items ?? [];
  const active = items.filter((r) => !ended.has(r.state)).length;
  return (
    <section aria-labelledby="home-runs" className="rounded-md border border-border p-4">
      <h3 id="home-runs" className="font-semibold">
        Training runs
      </h3>
      <Failure error={runs.error} />
      {runs.isSuccess && (
        <>
          <p className="text-2xl font-semibold">{active}</p>
          <p className="text-sm text-fg-muted">running or waiting</p>
          {items.length === 0 ? (
            <p className="mt-2">No runs yet. Start one from Guided training.</p>
          ) : (
            <ul className="mt-2 grid gap-2">
              {items.slice(0, 3).map((r) => (
                <li key={r.id} className="flex items-center gap-2">
                  <a className={linkClass + ' flex-1'} href={recordHref('runs', r.id)}>
                    {r.name}
                  </a>
                  <StateChip machine="job" state={r.state} />
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      <a className={linkClass} href="#/runs">
        All training runs
      </a>
    </section>
  );
}
