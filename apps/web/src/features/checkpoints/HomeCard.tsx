import { useQuery } from '@tanstack/react-query';
import { StateChip } from '@mrl/ui';
import { useCurrentScope } from '../../app/scopes';
import { mrl } from '../../app/session';
import { Failure, linkClass, recordHref } from '../../app/shared';

/** Home card: the newest saved checkpoints (Doc 10 §4.1). */
export default function CheckpointsHomeCard() {
  const project = useCurrentScope().current.project?.id;
  const list = useQuery({
    queryKey: ['home checkpoints', project],
    enabled: !!project,
    queryFn: () =>
      mrl().GET('/api/v1/projects/{prj}/checkpoints', {
        path: { prj: project ?? '' },
        query: { limit: '3' },
      }),
  });
  const items = list.data?.items ?? [];
  return (
    <section aria-labelledby="home-checkpoints" className="rounded-md border border-border p-4">
      <h3 id="home-checkpoints" className="font-semibold">
        Recent checkpoints
      </h3>
      <Failure error={list.error} />
      {list.isSuccess &&
        (items.length === 0 ? (
          <p className="mt-2">Checkpoints appear here as training saves its progress.</p>
        ) : (
          <ul className="mt-2 grid gap-2">
            {items.map((c) => (
              <li key={c.id} className="flex items-center gap-2">
                <a className={linkClass + ' flex-1'} href={recordHref('runs', c.run_id)}>
                  Step {c.step.toLocaleString()}
                </a>
                <StateChip machine="checkpoint" state={c.state} />
              </li>
            ))}
          </ul>
        ))}
      <a className={linkClass} href="#/checkpoints">
        All checkpoints
      </a>
    </section>
  );
}
