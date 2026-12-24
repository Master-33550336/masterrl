import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { Button, MaturityBadge } from '@mrl/ui';
import { getGoal, getRecipe } from '../../../../../guidance/build/index.js';
import { mrl } from '../../app/session';
import { GuidedData } from '../guided/GuidedData';
import { isExperimentalPlan } from '../settings/experimental';
import { Failure, linkClass } from '../../app/shared';
import { applyGuidedPlan, object, text } from '../training/draft';
import { ModelStep } from '../training/steps';
import { RunCheck, StartRun, TrainingDraft, useTrainingDraft } from '../training/TrainingDraft';

const goal = getGoal('checkable-answers');
const recipe = getRecipe('grpo-verifiable');

function Guided({ version }: { version: string }) {
  const { project, draft, onChange, capabilities, experimental } = useTrainingDraft();
  const [open, show] = useState(false);
  const [chosen, choose] = useState('');
  const model = text(draft.base_model_version_id);
  const dataset = text(
    Array.isArray(draft.dataset_version_ids) ? draft.dataset_version_ids[0] : undefined,
  );
  const plans = useQuery({
    queryKey: ['guided reward', project, model, dataset, version],
    enabled: open && !!model && !!dataset,
    queryFn: ({ signal }) =>
      mrl().POST('/api/v1/guided/plan', {
        signal,
        body: {
          project_id: project,
          goal_id: 'checkable-answers',
          data: { dataset_version_id: dataset },
          base_model_version_id: model,
          reward_version_id: version,
        },
      }),
  });
  if (!goal || !recipe) return null;
  if (!open)
    return (
      <div>
        <Button
          variant="primary"
          onClick={() => {
            if (object(draft.guided).goal !== goal.id)
              onChange({ ...draft, guided: { goal: goal.id, source: 'existing' } });
            show(true);
          }}
        >
          Get better at checkable answers
        </Button>
      </div>
    );
  return (
    <section className="grid gap-4 border-t border-border pt-4">
      <h3 className="font-semibold">Guided training · {recipe.name}</h3>
      <p>{recipe.summary}</p>
      {chosen ? (
        <>
          <p>Check {chosen} with this reward version. Training can start once the check passes.</p>
          <RunCheck />
          <StartRun guided />
          <div>
            <Button
              onClick={() => {
                choose('');
              }}
            >
              Change plan
            </Button>
          </div>
        </>
      ) : (
        <>
          <ModelStep fullWeightsOnly draft={draft} onChange={onChange} level="beginner" />
          <GuidedData goal={goal} />
          <Failure error={plans.error} />
          {plans.isLoading && <p role="status">Finding plans for your machines…</p>}
          {plans.data?.plans.map((plan, i) => {
            // Plans on an experimental engine offer stay hidden unless the workspace allows them.
            const flagged = isExperimentalPlan(capabilities.data?.items, plan);
            if (flagged && !experimental) return null;
            const candidate = plan.recipe_id === recipe.id ? plan.submission : null;
            return (
              <div key={i} className="grid justify-items-start gap-2">
                <strong>
                  {plan.machine} {flagged && <MaturityBadge level="experimental" />}
                </strong>
                {candidate ? (
                  <>
                    <p>
                      Applying this plan replaces the method, machine and reward in your training
                      draft.
                    </p>
                    <Button
                      disabled={plans.isFetching}
                      onClick={() => {
                        onChange(applyGuidedPlan(draft, candidate, false));
                        choose(plan.machine);
                      }}
                    >
                      Apply GRPO plan
                    </Button>
                  </>
                ) : (
                  <p>{plan.fix}</p>
                )}
              </div>
            );
          })}
          {plans.data?.plans.length === 0 && (
            <p>No training plans are available on your connected machines.</p>
          )}
          <a className={linkClass} href="#/runs/new">
            Use Advanced training
          </a>
        </>
      )}
    </section>
  );
}

export function GuidedLink({ project, version }: { project: string; version: string }) {
  return (
    <TrainingDraft project={project}>
      <Guided version={version} />
    </TrainingDraft>
  );
}
