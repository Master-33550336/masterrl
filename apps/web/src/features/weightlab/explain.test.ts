import { describe, expect, it } from 'vitest';
import { explain } from './explain';

const t = (name: string, change?: number) => ({
  name,
  change,
  count: 1,
  samples: 1,
  sampled: false,
  norm: 1,
  mean: 0,
  std: 1,
  sparsity: 0,
  bins: [],
  min: 0,
  max: 0,
});

describe('explain', () => {
  it('names the module kind and layer range that changed most', () => {
    const rows = [
      t('model.layers.18.self_attn.q_proj.weight', 9),
      t('model.layers.22.self_attn.v_proj.weight', 8),
      t('model.layers.20.self_attn.o_proj.weight', 7),
      t('model.layers.3.mlp.up_proj.weight', 1),
      t('model.embed_tokens.weight', 0),
    ];
    expect(explain(rows)).toBe(
      'Attention layers 18–22 changed most. The top 3 tensors hold 96% of the measured change.',
    );
  });
  it('says nothing without a measured change', () => {
    expect(explain([t('model.layers.1.mlp.up_proj.weight')])).toBeUndefined();
  });
});
