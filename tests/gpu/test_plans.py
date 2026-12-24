"""The owner-run GPU suites import and plan without a GPU or a server, with real presets."""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TRL = ROOT / "crates/mrl-server/engines/first_party/trl.json"


def plan(script: str, *args: str) -> dict:
    out = subprocess.run(
        [sys.executable, str(ROOT / script), *args, "--plan"],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(out.stdout)


def test_s13_and_distillation_plans_use_presets_the_trl_engine_offers():
    doc = json.loads(TRL.read_text(encoding="utf-8"))["manifest"]
    offered = {
        (a["id"], p["id"])
        for a in doc["spec"]["algorithms"]
        for p in a["config"].get("presets", [])
    }
    for gb in ("4", "6"):
        s13 = plan("tests/gpu/s13/readiness.py", "--gb", gb)
        for method in ("dpo", "reward_model"):
            body = s13[method]
            assert (method, body["config"]["preset"]) in offered
            assert body["resources"]["roles"][0]["gpu"]["min_vram_bytes"] == int(gb) << 30
        assert len(s13["reward_model"]["dataset_version_ids"]) == 2  # train, held-out
        assert s13["suite"]["spec"]["tasks"][0]["output"] == "multiple_choice"
    distill = plan("tests/gpu/advanced/distillation.py")
    assert (distill["algorithm_id"], distill["config"]["preset"]) in offered
