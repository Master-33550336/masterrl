import { createContext, useContext, useState, type ReactNode } from 'react';
import { hashKey, useMutation, useQuery } from '@tanstack/react-query';
import { Button, ReasonError, type JsonObject } from '@mrl/ui';
import { mrl, type Schemas } from '../../app/session';
import { Failure, recordHref } from '../../app/shared';
import { submitOnce, useRegistrySubmission } from '../models/submission';
import { useExperimentalMethods } from '../settings/experimental';
import { object, readDraft, submission, text, updateStrategy, writeDraft } from './draft';

function useDraftState(project: string) {
  const [draft, setDraft] = useState(() => readDraft(localStorage, project));
  const config = object(draft.config);
  const engine = text(object(config.common).engine);
  const algo = text(draft.algorithm_id);
  const schema = useQuery({
    queryKey: ['training schema', algo, engine],
    enabled: !!algo,
    queryFn: () =>
      mrl().GET('/api/v1/algorithms/{algo}/schema', {
        path: { algo },
        query: { engine_version: engine || undefined },
      }),
  });
  const model = text(draft.base_model_version_id);
  // What each method needs and whether it can run with this model (Doc 10 §1.2, §4.5).
  const capabilities = useQuery({
    queryKey: ['training capabilities', project, model],
    queryFn: () =>
      mrl().GET('/api/v1/capabilities', {
        query: { project, model_version: model || undefined },
      }),
  });
  // Experimental offers are hidden unless the project's workspace turns them on (Doc 05 §18).
  const experimental = useExperimentalMethods(project);
  const method = capabilities.data?.items.find(
    (item) => item.algorithm === algo && (!engine || engine === item.engine + '@' + item.version),
  );
  const strategy = updateStrategy(config, schema.data);
  const body = !strategy && !schema.isSuccess ? null : submission(draft, strategy, method);
  // Keep one observer across steps. Starting another check drops the previous result.
  const validation = useMutation({
    mutationFn: (settings: Schemas['RunSubmission']) =>
      mrl().POST('/api/v1/projects/{prj}/runs:validate', {
        path: { prj: project },
        body: settings,
      }),
    retry: false,
  });
  const key = (settings: Schemas['RunSubmission'] | null | undefined) =>
    hashKey([settings && { ...settings, name: undefined }]);
  const checked =
    validation.isSuccess && key(validation.variables) === key(body) ? validation.data : undefined;
  function onChange(next: JsonObject) {
    if (key(submission(next, undefined, method)) !== key(submission(draft, undefined, method)))
      validation.reset();
    setDraft(next);
    try {
      writeDraft(localStorage, project, next);
    } catch {
      // Keep editing in this tab if the browser has no storage available.
    }
  }
  return {
    project,
    draft,
    onChange,
    schema,
    strategy,
    body,
    validation,
    checked,
    capabilities,
    experimental,
    method,
  };
}

const DraftContext = createContext<ReturnType<typeof useDraftState> | null>(null);

export function TrainingDraft({ project, children }: { project: string; children: ReactNode }) {
  const state = useDraftState(project);
  return <DraftContext.Provider value={state}>{children}</DraftContext.Provider>;
}

export function useTrainingDraft() {
  const context = useContext(DraftContext);
  if (!context) throw new Error('Open a project to edit training settings.');
  return context;
}

export function RunCheck() {
  const { body, schema, validation, checked: result } = useTrainingDraft();
  const estimate = result?.estimate;
  const errors = result?.issues.filter((i) => i.severity === 'error') ?? [];
  const notes = result?.issues.filter((i) => i.severity !== 'error') ?? [];
  return (
    <div className="grid gap-3">
      <div>
        <Button
          disabled={!body || validation.isPending}
          onClick={() => {
            if (body) validation.mutate(body);
          }}
        >
          Check settings
        </Button>
      </div>
      {validation.isPending && <p role="status">Checking training on your machine…</p>}
      {!body && schema.isError && (
        <div>
          <Failure error={schema.error} />
          <Button
            onClick={() => {
              void schema.refetch();
            }}
          >
            Retry loading settings
          </Button>
        </div>
      )}
      <Failure error={validation.error} />
      {result && (
        <>
          <p role="status">
            {result.ok ? 'These settings can start.' : 'Fix these settings before starting.'}
          </p>
          {result.preflight && <p>{result.preflight.message}</p>}
          {errors.length > 0 && (
            <ReasonError reason={{ code: errors[0]?.code, problems: errors }} />
          )}
          {notes.length > 0 && (
            <ul className="list-disc pl-5">
              {notes.map((issue, i) => (
                <li key={i}>
                  {issue.message} {issue.hint}{' '}
                  <code className="text-xs text-fg-muted">{issue.code}</code>
                </li>
              ))}
            </ul>
          )}
          {estimate?.wall_seconds && (
            <p>
              About {Math.ceil(estimate.wall_seconds.lo / 60)}–
              {Math.ceil(estimate.wall_seconds.hi / 60)} minutes
            </p>
          )}
          {estimate?.per_gpu_memory_gib && (
            <p>
              Estimated memory per device: {estimate.per_gpu_memory_gib.lo.toFixed(1)}–
              {estimate.per_gpu_memory_gib.hi.toFixed(1)} GiB (most likely{' '}
              {estimate.per_gpu_memory_gib.expected.toFixed(1)} GiB)
            </p>
          )}
        </>
      )}
    </div>
  );
}

export function StartRun({ guided = false }: { guided?: boolean }) {
  const { project, body, checked } = useTrainingDraft();
  const start = useRegistrySubmission(
    (run: Schemas['RunSubmission']) =>
      submitOnce('training:' + project, run, (headers) =>
        mrl().POST('/api/v1/projects/{prj}/runs', { path: { prj: project }, body: run, headers }),
      ),
    (run) => recordHref('runs', run.id) + (guided ? '?guided=1' : ''),
  );
  return (
    <div className="grid gap-3">
      {body && (
        <dl>
          <dt className="font-medium">Run name</dt>
          <dd>{body.name}</dd>
          <dt className="font-medium">Training method</dt>
          <dd>{body.algorithm_id}</dd>
          {!guided && (
            <>
              <dt className="font-medium">Model version</dt>
              <dd>{body.base_model_version_id}</dd>
            </>
          )}
        </dl>
      )}
      <Failure error={start.error} />
      <div>
        <Button
          disabled={!checked?.ok || start.isPending}
          onClick={() => {
            if (body && checked?.ok) start.mutate({ ...body, config: checked.resolved_config });
          }}
        >
          {start.isPending ? 'Starting…' : 'Start training'}
        </Button>
      </div>
      {!checked?.ok && <p>Check these settings before starting.</p>}
    </div>
  );
}
