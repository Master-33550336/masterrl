"""Evals load bf16 weights only on GPUs with native bf16."""

from types import SimpleNamespace

from mrl_adapter_lmeval.engine import _dtype  # pyright: ignore[reportPrivateUsage]


def test_a_gpu_with_only_emulated_bf16_loads_fp32() -> None:
    def torch(native: bool) -> SimpleNamespace:
        # torch's default check counts emulation, so it says yes on a T4 (sm_75).
        check = lambda including_emulation=True: including_emulation or native  # noqa: E731
        cuda = SimpleNamespace(is_bf16_supported=check)
        return SimpleNamespace(cuda=cuda, bfloat16="bf16", float32="fp32")

    assert _dtype(torch(native=False), "cuda") == "fp32"
    assert _dtype(torch(native=True), "cuda") == "bf16"
    assert _dtype(torch(native=True), "cpu") == "fp32"
