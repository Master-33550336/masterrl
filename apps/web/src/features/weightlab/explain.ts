import type { Schemas } from '../../app/session';

type Tensor = Schemas['TensorStats'];

const kinds: [RegExp, string][] = [
  [/attn|attention|q_proj|k_proj|v_proj|o_proj|qkv/, 'Attention'],
  [/mlp|ffn|feed_forward|gate_proj|up_proj|down_proj|fc\d/, 'Feed-forward'],
  [/embed|wte|wpe|lm_head/, 'Embedding'],
  [/norm|ln_/, 'Normalization'],
];

/** One plain sentence about where a version changed most (Doc 27 §3). */
// ponytail: name patterns cover Llama/GPT-style layouts; unknown names count as "Other".
export function explain(rows: Tensor[]): string | undefined {
  const changed = rows
    .filter((t) => typeof t.change === 'number' && t.change > 0)
    .sort((a, b) => (b.change ?? 0) - (a.change ?? 0));
  if (changed.length === 0) return undefined;
  const top = changed.slice(0, Math.min(20, Math.max(3, Math.ceil(changed.length / 10))));
  const kind = (name: string) => kinds.find(([re]) => re.test(name))?.[1] ?? 'Other';
  const counts = new Map<string, number>();
  for (const t of top) counts.set(kind(t.name), (counts.get(kind(t.name)) ?? 0) + 1);
  const [main] = [...counts].sort((a, b) => b[1] - a[1])[0] ?? ['Other'];
  const layers = top
    .filter((t) => kind(t.name) === main)
    .map((t) => /(?:layers|blocks|h)\.(\d+)\./.exec(t.name)?.[1])
    .filter((v): v is string => v !== undefined)
    .map(Number);
  const total = changed.reduce((sum, t) => sum + (t.change ?? 0), 0);
  const share = top.reduce((sum, t) => sum + (t.change ?? 0), 0) / total;
  const where =
    layers.length === 0
      ? main === 'Other'
        ? 'Weights outside the layers'
        : main + ' weights'
      : Math.min(...layers) === Math.max(...layers)
        ? main + ' weights in layer ' + String(layers[0])
        : main + ' layers ' + String(Math.min(...layers)) + '–' + String(Math.max(...layers));
  return (
    where +
    ' changed most. The top ' +
    String(top.length) +
    ' tensors hold ' +
    String(Math.round(share * 100)) +
    '% of the measured change.'
  );
}
