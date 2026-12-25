import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import {
  Button,
  MaturityBadge,
  SchemaForm,
  YamlEditor,
  type JsonSchema,
  type JsonObject,
  type Maturity,
} from '@mrl/ui';
import { mrl, type Schemas } from '../../app/session';
import { Failure } from '../../app/shared';
import { explicitStrategy, object, text } from './draft';
import { ProjectPicker } from './Pickers';
import { RunCheck, StartRun, useTrainingDraft } from './TrainingDraft';
import type { WizardStepProps } from './wizard-steps.registry';

export function ModelStep({
  draft,
  onChange,
  fullWeightsOnly,
}: WizardStepProps & { fullWeightsOnly?: boolean }) {
  const { project } = useTrainingDraft();
  const selected = text(draft.base_model_version_id);
  const parent = text(draft.model);
  const version = useQuery({
    queryKey: ['training model for version', selected],
    enabled: !!selected && !parent,
    queryFn: () => mrl().GET('/api/v1/model-versions/{mv}', { path: { mv: selected } }),
  });
  return (
    <ProjectPicker
      kind="model"
      fullWeightsOnly={fullWeightsOnly}
      project={project}
      parent={parent || version.data?.model_id || ''}
      value={selected}
      onChange={(model, version) => {
        onChange({ ...draft, model, base_model_version_id: version });
      }}
    />
  );
}

export function DatasetStep({ draft, onChange }: WizardStepProps) {
  const { project } = useTrainingDraft();
  return (
    <ProjectPicker
      kind="dataset"
      project={project}
      parent={text(draft.dataset)}
      value={text(
        Array.isArray(draft.dataset_version_ids) ? draft.dataset_version_ids[0] : undefined,
      )}
      onChange={(dataset, version) => {
        onChange({ ...draft, dataset, dataset_version_ids: version ? [version] : [] });
      }}
    />
  );
}

const families = [
  ['supervised', 'Supervised'],
  ['preference', 'Preference'],
  ['rl', 'Reinforcement learning'],
  ['distillation', 'Distillation'],
  ['pretraining', 'Pre-training'],
] as const;

const maturities = { stable: 1, beta: 1, experimental: 1 };
const yesNo = (need: string) => (need === 'none' ? '✘' : need === 'optional' ? 'optional' : '✔');

/** Method cards from `GET /capabilities`, grouped by family (Doc 10 §4.5). */
/** NoEngineForHardware, not probed yet, no machine: a missing machine is a note, not a block
 * (Doc 10 §4.5 disables a method only for an unsupported model or data combination). */
const hardwareCodes = new Set(['MRL-CAP-018', 'MRL-CAP-241', 'MRL-CAP-245']);
const hardwareOnly = (item: Schemas['CapabilityItem']) =>
  item.problems.every((p) => hardwareCodes.has(p.code));

export function MethodStep({ draft, onChange }: WizardStepProps) {
  const { strategy, schema, capabilities, experimental } = useTrainingDraft();
  const config = object(draft.config);
  const common = object(config.common);
  const engine = text(common.engine);
  const algorithm = text(draft.algorithm_id);
  const items = (capabilities.data?.items ?? []).filter(
    (i) => experimental || i.maturity !== 'experimental',
  );
  function pick(item: Schemas['CapabilityItem']) {
    const ref = item.engine + '@' + item.version;
    const next: JsonObject = { ...config, common: { ...common, engine: ref } };
    if (ref !== engine || item.algorithm !== algorithm) {
      delete next.engine;
      delete next.preset;
    }
    const chosen: JsonObject = { ...draft, algorithm_id: item.algorithm, config: next };
    if (item.requires.reward === 'none') {
      delete chosen.reward_version_id;
      chosen.guided = { ...object(draft.guided), signals: null };
    }
    onChange(chosen);
  }
  return (
    <div className="grid gap-3">
      <Failure error={capabilities.error} />
      {capabilities.isPending && <p role="status">Loading training methods…</p>}
      {capabilities.isSuccess && items.length === 0 && (
        <p>No training engine is installed. Add one in Engines.</p>
      )}
      {families.map(([family, title]) => {
        const methods = [
          ...new Set(items.filter((i) => i.family === family).map((i) => i.algorithm)),
        ];
        if (methods.length === 0) return null;
        return (
          <fieldset key={family} className="grid gap-2">
            <legend className="font-semibold">{title}</legend>
            <div className="grid gap-2 md:grid-cols-2">
              {methods.map((id) => {
                const offers = items.filter((i) => i.algorithm === id);
                const chosen = id === algorithm;
                const item =
                  offers.find((i) => chosen && i.engine + '@' + i.version === engine) ??
                  offers.find((i) => i.runnable) ??
                  offers[0];
                if (!item) return null;
                const needs = [
                  'data: ' + item.requires.dataset_schemas.join(' or '),
                  'reward ' + yesNo(item.requires.reward),
                  'reference model ' + yesNo(item.requires.reference),
                ];
                return (
                  <div
                    key={id}
                    className={
                      'grid gap-1 rounded-lg border p-3 ' +
                      (chosen ? 'border-accent' : 'border-border')
                    }
                  >
                    <label className="flex items-center gap-2 font-medium">
                      <input
                        type="radio"
                        name="method"
                        checked={chosen}
                        disabled={!item.runnable && !chosen && !hardwareOnly(item)}
                        onChange={() => {
                          pick(item);
                        }}
                      />
                      {item.display_name}
                      {item.maturity in maturities && (
                        <MaturityBadge level={item.maturity as Maturity} />
                      )}
                    </label>
                    <small className="text-fg-muted">
                      {id} · Needs {needs.join(' · ')}
                    </small>
                    {offers.length > 1 && chosen && (
                      <label className="text-sm">
                        Engine{' '}
                        <select
                          value={item.engine + '@' + item.version}
                          onChange={(e) => {
                            const other = offers.find(
                              (i) => i.engine + '@' + i.version === e.target.value,
                            );
                            if (other) pick(other);
                          }}
                        >
                          {offers.map((i) => (
                            <option
                              key={i.engine + '@' + i.version}
                              value={i.engine + '@' + i.version}
                              disabled={!i.runnable}
                            >
                              {i.engine} {i.version}
                              {i.maturity === 'experimental' && ' (experimental)'}
                            </option>
                          ))}
                        </select>
                      </label>
                    )}
                    {!item.runnable && (
                      <ul className="ml-5 list-disc text-sm">
                        {item.problems.map((p, i) => (
                          <li key={i}>
                            {p.message} {p.hint}
                          </li>
                        ))}
                      </ul>
                    )}
                  </div>
                );
              })}
            </div>
          </fieldset>
        );
      })}
      <label>
        How to update the model{' '}
        <select
          value={strategy || (schema.data ? 'full' : '')}
          onChange={(e) => {
            const strategy = e.target.value;
            onChange({
              ...draft,
              config: {
                ...config,
                common: {
                  ...common,
                  update_strategy: strategy,
                  update: { ...object(common.update), strategy },
                },
              },
            });
          }}
        >
          {!strategy && !schema.data && <option value="">Use method default</option>}
          <option value="full">Change all weights</option>
          <option value="lora">Train a small adapter (LoRA)</option>
          <option value="qlora">Train with less memory (QLoRA)</option>
        </select>
      </label>
    </div>
  );
}

export function MachineStep({ draft, onChange }: WizardStepProps) {
  // The method's own limit (else its engine's) from `GET /capabilities`; null: no limit.
  const maxGpus = useTrainingDraft().method?.max_gpus ?? undefined;
  const machines = useQuery({
    queryKey: ['training machines'],
    queryFn: () => mrl().GET('/api/v1/machines'),
  });
  const resources = object(draft.resources);
  const roles = Array.isArray(resources.roles) ? resources.roles : [];
  const trainer = roles.map(object).find((role) => role.role === 'trainer') ?? {
    role: 'trainer',
    replicas: 1,
    cpu_millis: 1000,
    mem_bytes: 2147483648,
  };
  const node = text(Array.isArray(trainer.node_ids) ? trainer.node_ids[0] : undefined);
  const set = (next: typeof trainer) => {
    const gpu = { ...object(next.gpu) };
    if (
      text(Array.isArray(next.node_ids) ? next.node_ids[0] : undefined) !== node ||
      !next.gpu_count ||
      !trainer.gpu_count
    ) {
      delete gpu.vendor;
      delete gpu.platform;
      delete gpu.min_vram_bytes;
    }
    onChange({
      ...draft,
      resources: {
        ...resources,
        roles: [...roles.filter((role) => object(role).role !== 'trainer'), { ...next, gpu }],
      },
    });
  };
  return (
    <div className="grid gap-3">
      <label>
        Machine{' '}
        <select
          value={node}
          onChange={(e) => {
            set({
              ...trainer,
              node_ids: e.target.value ? [e.target.value] : [],
              gpu_count: Number(trainer.gpu_count ?? 0),
            });
          }}
        >
          <option value="">Any compatible machine</option>
          {machines.data?.items.map((machine) => (
            <option key={machine.id} value={machine.id}>
              {machine.hostname} · {machine.status}
            </option>
          ))}
        </select>
      </label>
      <Failure error={machines.error} />
      <label>
        Number of graphics processors{' '}
        <input
          type="number"
          min={0}
          max={maxGpus}
          value={Number(trainer.gpu_count ?? 0)}
          onChange={(e) => {
            set({ ...trainer, gpu_count: e.target.valueAsNumber || 0 });
          }}
        />
      </label>
      <p>
        {maxGpus === undefined
          ? 'All the graphics processors you ask for are on one machine.'
          : `This method uses up to ${String(maxGpus)} on one machine.`}{' '}
        Use zero for training on the main processor.
      </p>
      {machines.data?.items.length === 0 && (
        <a href="#/machines" className="text-accent underline">
          Connect a machine
        </a>
      )}
      {!draft.resources && (
        <Button
          variant="secondary"
          onClick={() => {
            set({ ...trainer, gpu_count: 0 });
          }}
        >
          Use main processor
        </Button>
      )}
    </div>
  );
}

type SchemaHints = JsonSchema & {
  'x-mrl-ui'?: { tier?: 'beginner' | 'advanced'; group?: string; help?: string; unit?: string };
  anyOf?: JsonSchema[];
};

function withHints(schema: SchemaHints): JsonSchema {
  const hints = schema['x-mrl-ui'];
  const numeric = schema.anyOf?.find(
    (choice) => choice.type === 'number' || choice.type === 'integer',
  );
  return {
    ...schema,
    ...(!schema['x-mrl-level'] && hints?.tier && { 'x-mrl-level': hints.tier }),
    ...(!schema['x-mrl-group'] && hints?.group && { 'x-mrl-group': hints.group }),
    ...(!schema['x-mrl-help'] && hints?.help && { 'x-mrl-help': hints.help }),
    ...(!schema['x-mrl-unit'] && hints?.unit && { 'x-mrl-unit': hints.unit }),
    ...(!schema['x-mrl-widget'] && numeric && { 'x-mrl-widget': 'number' as const }),
    ...(schema.properties && {
      properties: Object.fromEntries(
        Object.entries(schema.properties).map(([key, value]) => [key, withHints(value)]),
      ),
    }),
    ...(schema.$defs && {
      $defs: Object.fromEntries(
        Object.entries(schema.$defs).map(([key, value]) => [key, withHints(value)]),
      ),
    }),
  };
}

export function SettingsStep({ draft, onChange, level }: WizardStepProps) {
  const config = object(draft.config);
  const common = object(config.common);
  const engine = text(common.engine);
  const { schema, strategy } = useTrainingDraft();
  const [yaml, setYaml] = useState(false);
  const [formLevel, setFormLevel] = useState(level);
  const raw = schema.data?.config_schema as JsonSchema | undefined;
  const shape = raw && withHints(raw);
  const fields = Object.keys(shape?.properties ?? {});
  const exposesCommon = fields.includes('common');
  const value = exposesCommon
    ? Object.fromEntries(Object.entries(config).filter(([key]) => fields.includes(key)))
    : object(config.engine);

  if (exposesCommon && strategy) {
    const fields: JsonObject = { ...common, update: { ...object(common.update), strategy } };
    // Only expose one editable spelling in YAML. Accept old drafts and pasted legacy YAML.
    delete fields.update_strategy;
    value.common = fields;
  }

  function saveSettings(settings: JsonObject) {
    if (!exposesCommon) {
      onChange({ ...draft, config: { ...config, engine: settings } });
      return;
    }
    const next = Object.fromEntries(
      Object.entries(config).filter(([key]) => !fields.includes(key)),
    );
    const updated = { ...object(settings.common) };
    const selected = explicitStrategy(updated);
    if (!explicitStrategy(common) && selected === strategy) {
      const update = { ...object(updated.update) };
      delete update.strategy;
      if (Object.keys(update).length) updated.update = update;
      else delete updated.update;
      delete updated.update_strategy;
    }
    onChange({
      ...draft,
      config: {
        ...next,
        ...settings,
        common: {
          ...updated,
          ...(engine ? { engine } : {}),
          ...(explicitStrategy(updated) ? { update_strategy: selected } : {}),
        },
      },
    });
  }
  return (
    <div className="grid gap-3">
      <Failure error={schema.error} />
      {schema.isPending && <p>Choose a method to load its settings.</p>}
      {schema.data && (
        <>
          <label>
            Preset{' '}
            <select
              value={text(config.preset)}
              onChange={(e) => {
                const next = { ...config };
                if (e.target.value) next.preset = e.target.value;
                else delete next.preset;
                onChange({ ...draft, config: next });
              }}
            >
              <option value="">Use default settings</option>
              {schema.data.presets.map((preset) => (
                <option key={String(preset.id)} value={String(preset.id)}>
                  {String(preset.title)}
                </option>
              ))}
            </select>
          </label>
          {shape ? (
            <>
              <div className="flex flex-wrap items-center gap-3">
                <label>
                  Settings level{' '}
                  <select
                    value={formLevel}
                    onChange={(e) => {
                      setFormLevel(e.target.value === 'advanced' ? 'advanced' : 'beginner');
                    }}
                  >
                    <option value="beginner">Beginner</option>
                    <option value="advanced">Advanced</option>
                  </select>
                </label>
                <Button
                  variant="secondary"
                  onClick={() => {
                    setYaml(!yaml);
                  }}
                >
                  {yaml ? 'Use the form' : 'Edit YAML'}
                </Button>
              </div>
              <div hidden={yaml}>
                <SchemaForm
                  label="Training settings"
                  schema={shape}
                  value={value}
                  level={formLevel}
                  onChange={saveSettings}
                />
              </div>
              <div hidden={!yaml} className="[&_.dimmed-line-number]:text-fg!">
                {yaml && (
                  <YamlEditor
                    label="Training settings YAML"
                    schema={shape}
                    value={value}
                    onChange={saveSettings}
                  />
                )}
              </div>
            </>
          ) : (
            <p>This method has no editable settings.</p>
          )}
        </>
      )}
    </div>
  );
}
export function PreflightStep() {
  return <RunCheck />;
}
export function ReviewStep({ draft, onChange }: WizardStepProps) {
  return (
    <div className="grid gap-4">
      <label>
        Run name{' '}
        <input
          maxLength={200}
          value={text(draft.name)}
          onChange={(e) => {
            onChange({ ...draft, name: e.target.value });
          }}
        />
      </label>
      <StartRun />
    </div>
  );
}
