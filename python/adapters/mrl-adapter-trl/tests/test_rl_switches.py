"""DAPO's trainer switches (Doc 06 §2.2)."""

import pytest

from mrl_adapter_trl.rl.config import METHODS, trainer_switches


@pytest.mark.parametrize("method", sorted(METHODS))
def test_only_dapo_masks_truncated_completions(method):
    switches = trainer_switches(method)
    if method == "rloo":
        assert switches == {}
    else:
        assert switches["mask_truncated_completions"] is (method == "dapo")
        assert {k: switches[k] for k in METHODS[method]} == METHODS[method]
