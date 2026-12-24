"""A dry run checks and estimates for the machine the run will get, not the probe's CPU."""

# pyright: reportMissingImports=false

import sys
from types import SimpleNamespace

import pytest

from mrl_adapter_trl.common import Device, detect_device
from mrl_adapter_trl.config import CommonBlock
from mrl_adapter_trl.preference.training import precision
from mrl_adapter_trl.sft import _device_for
from mrl_runtime.adapter import HardwareProfile, TargetDevice


def test_the_target_device_replaces_the_local_one() -> None:
    target = TargetDevice.from_spec({"kind": "cuda", "name": "A10", "memory_gib": 24, "bf16": True})
    assert _device_for(HardwareProfile(target=target)) == Device("cuda", "A10", True, 24.0)
    assert _device_for(HardwareProfile()) == detect_device()
    assert TargetDevice.from_spec({"kind": "tpu"}) is None
    assert TargetDevice.from_spec(None) is None


def test_a_gpu_with_only_emulated_bf16_trains_in_fp16(monkeypatch: pytest.MonkeyPatch) -> None:
    # A T4 (sm_75): torch's default bf16 check counts emulation and says yes.
    cuda = SimpleNamespace(
        is_available=lambda: True,
        get_device_properties=lambda _: SimpleNamespace(name="Tesla T4", total_memory=16 << 30),
        is_bf16_supported=lambda including_emulation=True: including_emulation,
    )
    monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(cuda=cuda))
    device = detect_device()
    assert device == Device("cuda", "Tesla T4", False, 16.0)
    assert precision(CommonBlock(), device) == "fp16"
