import { Button, PageHeader, StateChip } from '@mrl/ui';
import { mrl } from '../../app/session';
import { Failure, linkClass, Project, recordHref, usePages } from '../../app/shared';

/** Only training runs: an evaluation is a run too (`kind` EVAL), shown in the Evaluation Lab. */
export const TRAINING_RUNS = 'kind = "TRAIN"';

export function useRuns(project: string) {
  return usePages(['project training runs', project], (cursor) =>
    mrl().GET('/api/v1/projects/{prj}/runs', {
      path: { prj: project },
      query: { cursor, filter: TRAINING_RUNS },
    }),
  );
}

function Runs({ project }: { project: string }) {
  const runs = useRuns(project);
  return (
    <>
      <PageHeader
        title="Training runs"
        actions={
          <div className="flex flex-wrap gap-4">
            <a className={linkClass} href="#/guided">
              Start Guided training
            </a>
            <a className={linkClass} href="#/runs/new">
              Start Advanced training
            </a>
            <a className={linkClass} href="#/runs/compare">
              Compare runs
            </a>
          </div>
        }
      />
      <Failure error={runs.error} />
      {runs.isPending && <p role="status">Loading training runs…</p>}
      {runs.data?.pages[0]?.items.length === 0 && <p>No training runs yet.</p>}
      <ul className="grid gap-2">
        {runs.data?.pages
          .flatMap((page) => page.items)
          .map((run) => (
            <li key={run.id}>
              <a className={linkClass} href={recordHref('runs', run.id)}>
                {run.name}
              </a>{' '}
              <StateChip machine="job" state={run.state} />
            </li>
          ))}
      </ul>
      {runs.hasNextPage && <Button onClick={() => void runs.fetchNextPage()}>More runs</Button>}
    </>
  );
}

export default function RunsPage() {
  return <Project>{(project) => <Runs key={project} project={project} />}</Project>;
}
