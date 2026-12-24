"""M4 on laptop day: TRL multi-machine training (P44) on both laptops' GPUs, through MasterRL.

M4 for 1.0 is TRL across two machines, run through the product (API), never by calling TRL
directly. The reference RL trainer is CPU-only and is not part of M4. This runs the P44
two-laptop test (single vs DDP vs FSDP loss parity, then unplug-and-branch recovery) with the
engine pinned to TRL and one NVIDIA GPU per machine. Same setup and arguments as
tests/gpu/distributed/laptops.py (--project --model --dataset --a --b [--mode]).
"""

import importlib.util
from pathlib import Path

_spec = importlib.util.spec_from_file_location(
    "p44_laptops", Path(__file__).resolve().parents[1] / "distributed" / "laptops.py"
)
assert _spec
assert _spec.loader
p44 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(p44)
_p44_submission = p44.submission


def submission(args, strategy, interrupt=False):
    body = _p44_submission(args, strategy, interrupt)
    body["name"] = f"M4 {body['name']}"
    body["config"]["common"]["engine"] = "trl"
    for role in body["resources"]["roles"]:
        assert role["gpu_count"] == 1, role
        assert role["gpu"]["vendor"] == "nvidia", role
    return body


vars(p44)["submission"] = submission  # main() calls the module-level name

if __name__ == "__main__":
    p44.main()
