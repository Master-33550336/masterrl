"""The worker's GGUF layout check, on pinned llama.cpp b9000 headers (moved from the core)."""

import json
import struct
from pathlib import Path
from typing import Any

import pytest

from mrl_runtime.builtin.gguf import layout
from mrl_runtime.builtin.gguf_layout import facts

FIXTURES = Path(__file__).parent / "fixtures" / "gguf"


def load(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


def doc(name: str, skip: int = 0) -> dict[str, Any]:
    return json.loads(load(name)[skip:])


def tiny() -> tuple[dict[str, Any], dict[str, Any]]:
    return doc("config.json"), doc("source.header", 8)


def test_pinned_q4_uses_q8_for_tied_output_only():
    config, source = tiny()
    data = load("q4_0.header")
    assert facts(data, 28480, config, source) == ("q4_0", None)
    assert facts(data, 28479, config, source) is None


def test_pinned_llama3_layouts():
    # b9000 headers from a one-layer Llama with 256 hidden units and 64 per head.
    # Only the generated RoPE vector is absent from the source safetensors inventory.
    config, source = doc("llama3.json"), doc("tied.header")
    for fmt, size in (("f16", 1323840), ("q8_0", 709440), ("q4_0", 407104)):
        data = load(f"tied-{fmt}.header")
        assert facts(data, size, config, source) == (fmt, None), fmt
        assert facts(data, size - 1, config, source) is None
    data, source = load("untied-q4_0.header"), doc("untied.header")
    config["tie_word_embeddings"] = False
    config["rope_scaling"] = {"type": "llama3"}
    del config["rope_parameters"]
    assert facts(data, 462464, config, source) == ("q4_0", None)
    config["rope_scaling"] = None
    assert facts(data, 462464, config, source) is None


def test_loader_requires_tokenizer_and_normalization_metadata():
    config, source = tiny()
    for name, size in (("f16.header", 53248), ("q8_0.header", 33088), ("q4_0.header", 28480)):
        data = load(name).ljust(9856, b"\0")
        assert facts(data, size, config, source) is not None
        for key in ("tokenizer.ggml.model", "llama.attention.layer_norm_rms_epsilon"):
            start = data.index(key.encode())
            value = start + len(key) + (12 if key == "tokenizer.ggml.model" else 4)
            for pos in (start, start + len(key), value):
                damaged = bytearray(data)
                damaged[pos] ^= 1
                assert facts(bytes(damaged), size, config, source) is None, (key, pos)


def test_duplicate_token_rejected():
    config, source = doc("llama3.json"), doc("tied.header")
    data = bytearray(load("tied-q4_0.header"))
    assert data[864:870] == b"<0x01>"
    data[868] = ord("0")  # Duplicate the preceding <0x00>.
    assert facts(bytes(data), 407104, config, source) is None


@pytest.mark.parametrize(("pre", "valid"), [("default", True), ("llama-bpe", True), ("x", False)])
def test_unknown_bpe_pre_tokenizer_rejected(pre: str, valid: bool):
    def put_string(buf: bytearray, value: str) -> None:
        buf += struct.pack("<Q", len(value)) + value.encode()

    config, source = doc("llama3.json"), doc("tied.header")
    fixture = load("tied-q4_0.header")
    # Replace the model and pre-tokenizer fields, putting the model last.
    data = bytearray(fixture[:671])
    data[16] += 1  # One additional metadata field for merges.
    put_string(data, "tokenizer.ggml.pre")
    data += struct.pack("<I", 8)
    put_string(data, pre)
    put_string(data, "tokenizer.ggml.merges")
    data += struct.pack("<IIQ", 9, 8, 1)
    put_string(data, "a b")
    put_string(data, "tokenizer.ggml.model")
    data += struct.pack("<I", 8)
    put_string(data, "gpt2")
    data += fixture[761:]
    assert (facts(bytes(data), 407104 + 96, config, source) is not None) == valid


@pytest.mark.parametrize("damage", ["name", "shape", "dtype", "offset", "overlap", "truncated"])
def test_tensor_table_must_match_the_source(damage: str):
    config, source = tiny()
    data = bytearray(load("q8_0.header").ljust(33088, b"\0"))
    assert facts(bytes(data), 33088, config, source) == ("q8_0", None)
    name = b"blk.0.attn_q.weight"
    start = data.index(name)
    dims = start + len(name) + 4
    if damage == "name":
        data[start] = ord("x")
    elif damage == "shape":
        data[dims] = 64
    elif damage == "dtype":
        data[dims + 16] = 0
    elif damage == "offset":
        data[dims + 20 : dims + 28] = b"\xff" * 8
    elif damage == "overlap":
        data[dims + 20 : dims + 28] = bytes(8)
    else:
        del data[-256:]
    size = len(data) if damage == "truncated" else 33088
    assert facts(bytes(data), size, config, source) is None


def test_worker_reads_the_staged_source(tmp_path: Path):
    folder = tmp_path / "model"
    folder.mkdir()
    (folder / "config.json").write_bytes(load("config.json"))
    (folder / "model.safetensors").write_bytes(load("source.header").ljust(87512, b"\0"))
    gguf = tmp_path / "model.gguf"
    gguf.write_bytes(load("q8_0.header").ljust(33088, b"\0"))
    assert layout(gguf, folder) == ("q8_0", None)
    (folder / "model.safetensors").write_bytes(b"\xff" * 16)
    assert layout(gguf, folder) is None
