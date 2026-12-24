"""Check a converted GGUF against its Llama source, for the pinned llama.cpp b9000 layout.

Runs in the conversion worker: model files are parsed only in workers (Doc 21 §8), so the
core reads just the hash-bound `inference.json` summary. `facts` returns the GGUF's format and
chat-template hash when the GGUF v3 header has exactly the tensors, shapes, types, offsets and
metadata b9000 writes for this source, else None. The quantizer may put general.file_type
after the tokenizer arrays.
"""

import hashlib
import math
import struct
from typing import Any

from mrl_runtime.model._json import arr, obj

# b9000 llama-vocab.cpp accepts these BPE names and treats an empty name as default.
BPE_PRE_TOKENIZERS = frozenset(
    {
        "a.x-4.0",
        "afmoe",
        "bailingmoe",
        "bailingmoe2",
        "bloom",
        "chameleon",
        "chatglm-bpe",
        "codeshell",
        "command-r",
        "dbrx",
        "deepseek-coder",
        "deepseek-llm",
        "deepseek-r1-qwen",
        "deepseek-v3",
        "default",
        "exaone",
        "exaone-moe",
        "exaone4",
        "f2llmv2",
        "falcon",
        "falcon-h1",
        "falcon3",
        "gemma4",
        "gigachat",
        "glm4",
        "gpt-2",
        "gpt-4o",
        "gpt3-finnish",
        "granite-docling",
        "grok-2",
        "hunyuan",
        "hunyuan-dense",
        "jais",
        "jais-2",
        "jina-de",
        "jina-es",
        "jina-v1-en",
        "jina-v2-code",
        "jina-v2-de",
        "jina-v2-es",
        "jina-v5-nano",
        "joyai-llm",
        "kanana2",
        "kimi-k2",
        "kormo",
        "lfm2",
        "llada-moe",
        "llama-bpe",
        "llama-v3",
        "llama3",
        "llama4",
        "megrez",
        "mellum",
        "midm-2.0",
        "minerva-7b",
        "minimax-m2",
        "modern-bert",
        "mpt",
        "olmo",
        "phi-2",
        "pixtral",
        "poro-chat",
        "qwen2",
        "qwen35",
        "refact",
        "roberta-bpe",
        "seed-coder",
        "smaug-bpe",
        "smollm",
        "solar-open",
        "stablelm2",
        "starcoder",
        "superbpe",
        "tekken",
        "tiny_aya",
        "trillion",
        "viking",
        "youtu",
        "",
    }
)
FILE_TYPES = {1: "f16", 2: "q4_0", 7: "q8_0"}


class _BadError(Exception):
    """The header does not match the source."""


class _Bytes:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.pos = 0

    def take(self, n: int) -> bytes:
        if n < 0 or self.pos + n > len(self.data):
            raise _BadError
        out = self.data[self.pos : self.pos + n]
        self.pos += n
        return out

    def u32(self) -> int:
        return int(struct.unpack("<I", self.take(4))[0])

    def u64(self) -> int:
        return int(struct.unpack("<Q", self.take(8))[0])

    def string(self) -> bytes:
        return self.take(self.u64())

    def text(self) -> str:
        try:
            return self.string().decode()
        except UnicodeDecodeError as exc:
            raise _BadError from exc


def _int(value: object) -> int | None:
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def _dim(config: dict[str, Any], name: str) -> int | None:
    value = _int(config.get(name))
    return value if value is not None and value > 0 else None


def _shape(source: dict[str, Any], key: str) -> list[int] | None:
    shape = arr((obj(source.get(key)) or {}).get("shape"))
    dims = [_int(d) for d in shape or []]
    return None if shape is None or None in dims else [d for d in dims if d is not None]


def inventory(config: dict[str, Any], source: dict[str, Any]) -> dict[str, list[int]]:
    """The tensors b9000 writes: source shapes (HF rows first) reversed (GGML columns first)."""
    h = _dim_of(config, "hidden_size")
    heads = _dim_of(config, "num_attention_heads")
    head = _dim(config, "head_dim") or h // heads
    q, kv = head * heads, head * (_dim(config, "num_key_value_heads") or heads)
    ff = _dim_of(config, "intermediate_size")
    vocab = _dim_of(config, "vocab_size")
    layers = _dim_of(config, "num_hidden_layers")
    if config.get("model_type") != "llama" or layers > len(source) // 9 or head == 0:
        raise _BadError
    shapes: dict[str, list[int]] = {}

    def add(hf: str, gg: str, rows: int, cols: int | None, bias: bool) -> None:
        shape = [rows] if cols is None else [rows, cols]
        if _shape(source, f"{hf}.weight") != shape:
            raise _BadError
        shapes[f"{gg}.weight"] = shape[::-1]
        if bias:
            if _shape(source, f"{hf}.bias") != [rows]:
                raise _BadError
            shapes[f"{gg}.bias"] = [rows]

    add("model.embed_tokens", "token_embd", vocab, h, False)
    add("model.norm", "output_norm", h, None, False)
    if config.get("tie_word_embeddings") is not True or "lm_head.weight" in source:
        add("lm_head", "output", vocab, h, False)
    attn, mlp = config.get("attention_bias") is True, config.get("mlp_bias") is True
    for i in range(layers):
        for hf, gg, rows, cols, bias in (
            ("input_layernorm", "attn_norm", h, None, False),
            ("post_attention_layernorm", "ffn_norm", h, None, False),
            ("self_attn.q_proj", "attn_q", q, h, attn),
            ("self_attn.k_proj", "attn_k", kv, h, attn),
            ("self_attn.v_proj", "attn_v", kv, h, attn),
            ("self_attn.o_proj", "attn_output", h, q, attn),
            ("mlp.gate_proj", "ffn_gate", ff, h, mlp),
            ("mlp.up_proj", "ffn_up", ff, h, mlp),
            ("mlp.down_proj", "ffn_down", h, ff, mlp),
        ):
            add(f"model.layers.{i}.{hf}", f"blk.{i}.{gg}", rows, cols, bias)
    if len(source) != len(shapes) + ("__metadata__" in source):
        raise _BadError
    # b9000 generates this vector after reading the source weights.
    rope = obj(
        config["rope_parameters"] if "rope_parameters" in config else config.get("rope_scaling")
    )
    if rope is not None and "full_attention" in rope:
        rope = obj(rope["full_attention"])
    if rope is not None:
        kind: object = rope["rope_type"] if "rope_type" in rope else rope.get("type")
        if isinstance(kind, str) and kind.lower() == "llama3":
            shapes["rope_freqs.weight"] = [-(-head // 2)]
    return shapes


def _tensor_bytes(name: str, shape: list[int], kind: int, fmt: str, tied: bool) -> int:
    n = math.prod(shape)
    # Q4 output uses Q6_K (210 bytes per 256 weights), falling back to Q8 on narrow rows.
    if len(shape) == 1 and kind == 0:
        return n * 4
    if len(shape) == 2 and fmt == "f16" and kind == 1:
        return n * 2
    if len(shape) == 2 and fmt == "q8_0" and kind == 8 and shape[0] % 32 == 0:
        return n // 32 * 34
    if len(shape) == 2 and fmt == "q4_0" and shape[0] % 32 == 0:
        output = name == "output.weight" or (tied and name == "token_embd.weight")
        if output and kind == 14 and shape[0] % 256 == 0:
            return n // 256 * 210
        if output and kind == 8 and shape[0] % 256 != 0:
            return n // 32 * 34
        if not output and kind == 2:
            return n // 32 * 18
    raise _BadError


def facts(
    data: bytes, size: int, config: dict[str, Any], source: dict[str, Any]
) -> tuple[str, str | None] | None:
    """`(format, chat template sha256)` of a GGUF whose first bytes are `data` (file `size`)."""
    try:
        return _facts(_Bytes(data), size, config, source)
    except (_BadError, OverflowError, struct.error):
        return None


def _need(ok: bool) -> None:
    if not ok:
        raise _BadError


def _facts(
    r: _Bytes, size: int, config: dict[str, Any], source: dict[str, Any]
) -> tuple[str, str | None]:
    shapes = inventory(config, source)
    _need(r.take(4) == b"GGUF" and r.u32() == 3 and r.u64() == len(shapes))
    fmt, template = _metadata(r, config)
    tied = "output.weight" not in shapes
    ranges: list[tuple[int, int]] = []
    for _ in range(len(shapes)):
        name = r.text()
        shape = shapes.pop(name, [])
        _need(bool(shape) and r.u32() == len(shape) and all(r.u64() == d for d in shape))
        length = _tensor_bytes(name, shape, r.u32(), fmt, tied)
        start = r.u64()
        _need(start % 32 == 0)
        ranges.append((start, start + length))
    end = 0
    for start, stop in sorted(ranges):
        _need(start >= end)
        end = stop
    _need(-(-r.pos // 32) * 32 + end <= size)
    return fmt, template


def _metadata(r: _Bytes, config: dict[str, Any]) -> tuple[str, str | None]:
    heads = _dim_of(config, "num_attention_heads")
    fields = {
        "llama.embedding_length": _dim_of(config, "hidden_size"),
        "llama.block_count": _dim_of(config, "num_hidden_layers"),
        "llama.context_length": _dim_of(config, "max_position_embeddings"),
        "llama.feed_forward_length": _dim_of(config, "intermediate_size"),
        "llama.attention.head_count": heads,
        "llama.attention.head_count_kv": _dim(config, "num_key_value_heads") or heads,
    }
    seen: set[str] = set()
    fmt: str | None = None
    template: str | None = None
    bpe, pre = False, ""
    for _ in range(r.u64()):
        key = r.text()
        _need(len(key.encode()) <= 256 and key not in seen and len(seen) < 65536)
        seen.add(key)
        kind = r.u32()
        if key in fields:
            _need(kind == 4 and r.u32() == fields.pop(key))
        elif key == "general.architecture":
            _need(kind == 8 and r.string() == b"llama")
        elif key == "llama.attention.layer_norm_rms_epsilon":
            _need(kind == 6 and r.u32() == _eps_bits(config))
        elif key == "tokenizer.ggml.model":
            _need(kind == 8)
            model = r.string()
            _need(model in (b"llama", b"gpt2"))
            bpe = model == b"gpt2"
        elif key == "tokenizer.ggml.pre":
            _need(kind == 8)
            pre = r.text()
        elif key == "general.alignment":
            _need(kind == 4 and r.u32() == 32)
        elif key == "general.file_type":
            _need(kind == 4)
            fmt = FILE_TYPES.get(r.u32())
            _need(fmt is not None)
        elif key == "tokenizer.chat_template":
            _need(kind == 8 and template is None)
            template = hashlib.sha256(r.string()).hexdigest()
        else:
            _skip(r, key, kind, config)
    required = {
        "general.architecture",
        "llama.attention.layer_norm_rms_epsilon",
        "tokenizer.ggml.model",
        "tokenizer.ggml.tokens",
    }
    _need(not fields and required <= seen and fmt is not None)
    _need(not bpe or ("tokenizer.ggml.merges" in seen and pre in BPE_PRE_TOKENIZERS))
    return str(fmt), template


def _dim_of(config: dict[str, Any], name: str) -> int:
    value = _dim(config, name)
    if value is None:
        raise _BadError
    return value


def _eps_bits(config: dict[str, Any]) -> int:
    """The float32 bits b9000 writes for the RMS norm epsilon."""
    eps = config["rms_norm_eps"] if "rms_norm_eps" in config else config.get("norm_eps")
    _need(isinstance(eps, int | float) and not isinstance(eps, bool))
    single = struct.unpack("<f", struct.pack("<f", float(eps)))[0]  # pyright: ignore[reportArgumentType]
    _need(math.isfinite(single) and single > 0)
    return int(struct.unpack("<I", struct.pack("<f", single))[0])


_WIDTH = {0: 1, 1: 1, 7: 1, 2: 2, 3: 2, 4: 4, 5: 4, 6: 4, 10: 8, 11: 8, 12: 8}
_ARRAYS = {"tokenizer.ggml.tokens": 8, "tokenizer.ggml.scores": 6, "tokenizer.ggml.token_type": 5}


def _skip(r: _Bytes, key: str, kind: int, config: dict[str, Any]) -> None:
    """Reads past any other field; the vocabulary arrays must match the source."""
    element, n = (r.u32(), r.u64()) if kind == 9 else (kind, 1)
    if key == "tokenizer.ggml.merges":
        _need(kind == 9 and element == 8 and n > 0)
    if key in _ARRAYS:
        _need(kind == 9 and element == _ARRAYS[key] and n == _dim_of(config, "vocab_size"))
    if element == 8:
        tokens: set[bytes] = set()
        for _ in range(n):
            value = r.string()
            if key == "tokenizer.ggml.tokens":
                _need(value not in tokens)
                tokens.add(value)
    else:
        _need(element in _WIDTH)
        r.take(n * _WIDTH[element])
