"""Run the shared worker suite for each advertised method."""

# pyright: reportMissingImports=false
import asyncio

import pytest
from mrl_adapter_rl_reference.config import SWITCH
from mrl_adapter_rl_reference.conformance import profile

from mrl_runtime.testkit.conformance import run_suite


@pytest.mark.parametrize("method", SWITCH)
def test_shared_cpu_suite(method):
    results = asyncio.run(run_suite(profile(method)))
    assert len(results) == 7
    assert not [r for r in results if r.status != "pass"], results
