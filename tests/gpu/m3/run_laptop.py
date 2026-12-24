"""M3 on a CUDA laptop through MasterRL (ADR-033; Doc 14 §5.3, Doc 28 §3).

`tools/gpu-session/run.mjs` runs it on the laptop itself: `--model <staged decoder folder>
--gb 4|6 --output m3.json`, with `MRL_SERVER` and `MRL_LAUNCH_SECRET` (or `MRL_TOKEN`) for an
isolated Solo setup whose machine is this laptop, and `MRL_PROJECT` naming its test project.
Everything goes through the API (shared with the CPU stack run, tests/e2e/m3/product.py):
the folder imported as a model → human pairwise labels → export → DPO and reward-model runs
on the GPU → the reward model as a published reward → GRPO and RLOO with it → evaluation on
held-out tickets against the base → promotion request → lineage. It fails unless each RL
reward rises, the promotion gate passes (no drop against the base) and the lineage is
complete. Standard library only, so the TRL dev environment can run it.
"""

# pyright: reportMissingImports=false

import argparse
import json
import os
import socket
import sys
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "e2e" / "m3"))
from product import (
    codebook,
    gate_and_request,
    held_out,
    jsonl,
    label_pairs,
    learned_reward,
    lineage,
    poll,
    promote,
    train,
    upload,
)

SERVER = os.environ.get("MRL_SERVER", "").rstrip("/")


def auth() -> dict[str, str]:
    if token := os.environ.get("MRL_TOKEN"):
        return {"authorization": f"Bearer {token}"}
    return {"x-mrl-launch-secret": os.environ["MRL_LAUNCH_SECRET"]}


def api(method: str, path: str, body: object | None = None, key: str | None = None) -> Any:
    headers = {"accept": "application/json", **auth()}
    data = None
    if body is not None or method == "POST":
        data = json.dumps(body if body is not None else {}).encode()
        headers["content-type"] = "application/json"
    if key:
        headers["idempotency-key"] = key
    request = urllib.request.Request(f"{SERVER}/api/v1{path}", data, headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            raw = response.read()
    except urllib.error.HTTPError as e:
        raise RuntimeError(f"{method} {path} answered {e.code}: {e.read()[:2000]!r}") from None
    return json.loads(raw) if raw else None


def put(url: str, data: bytes) -> None:
    """PUT to an upload ticket: the core's own (relative) or a presigned storage URL."""
    own = url.startswith("/")
    request = urllib.request.Request(
        SERVER + url if own else url, data, auth() if own else {}, method="PUT"
    )
    with urllib.request.urlopen(request, timeout=300) as response:
        assert 200 <= response.status < 300


def reward_trend(run: str) -> tuple[float, float]:
    """Mean `rl/reward/mean` over the first and the last ten points."""
    result = api("GET", f"/runs/{run}/metrics/query?series=rl/reward/mean")
    values = [p["value"] for p in result["series"][0]["points"]]
    return sum(values[:10]) / len(values[:10]), sum(values[-10:]) / len(values[-10:])


def import_model(project: str, folder: Path, node: str) -> str:
    """The staged folder as a READY model version on this laptop, its license acknowledged."""
    source = {"kind": "node_path", "path": str(folder.resolve()), "node_id": node}
    version = api(
        "POST", f"/projects/{project}/models:import", {"name": "m3-base", "source": source}
    )["id"]

    def ready():
        row = api("GET", f"/model-versions/{version}")
        if row["state"] == "INVALID":
            raise RuntimeError(f"the model import is INVALID: {row.get('state_reason')}")
        return row if row["state"] == "READY" else None

    lic = poll(ready, 1800, "the model import").get("license") or {}
    if lic.get("sha256") and not lic.get("acknowledged"):
        body = {"license_sha256": lic["sha256"]}
        api("POST", f"/model-versions/{version}:acknowledge-license", body)
    return version


def this_laptop() -> str:
    here = socket.gethostname()
    machines = api("GET", "/machines")["items"]
    node = next((m["id"] for m in machines if m["hostname"] == here), None)
    if node is None:
        raise SystemExit(f"Connect this laptop ({here}) to the setup first.")
    return node


def tickets(project: str) -> tuple[str, str]:
    """RL prompts and held-out evaluation tickets (not the training reward), as datasets."""
    prompts = jsonl([{"prompt": r["prompt"]} for r in codebook(1000, 512)])
    return (
        upload(api, put, project, "rl.prompt.v1", prompts),
        upload(api, put, project, "eval.v1", held_out()),
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--gb", type=int, choices=(4, 6), required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    project = os.environ.get("MRL_PROJECT")
    if not SERVER or not project:
        raise SystemExit("Set MRL_SERVER and MRL_PROJECT (and MRL_LAUNCH_SECRET or MRL_TOKEN).")
    node = this_laptop()
    model = import_model(project, args.model, node)
    report: dict = {"node": node, "gb": args.gb, "model": model, "folder": str(args.model)}

    def save():
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    def submission(name: str, algorithm: str, dataset: str, config: dict) -> dict:
        trainer = {
            "role": "trainer",
            "node_ids": [node],
            "replicas": 1,
            "gpu_count": 1,
            "gpu": {"vendor": "nvidia", "min_vram_bytes": args.gb << 30},
            "cpu_millis": 2000,
            "mem_bytes": 8 << 30,
        }
        return {
            "name": name,
            "algorithm_id": algorithm,
            "base_model_version_id": model,
            "dataset_version_ids": [dataset],
            "seeds": {"global": 17},
            "config": config,
            "resources": {"roles": [trainer]},
            "max_runtime_seconds": 3600,
        }

    pairs = codebook(0, 512)
    task, gold = label_pairs(api, project, pairs, "m3-laptop-codebook")
    report.update(feedback_task=task, pairs=gold)
    prompts, evals = tickets(project)
    lora = {"common": {"engine": "trl", "seed": 17, "update": {"strategy": "lora"}}}
    dpo_config = {**lora, "engine": {"max_steps": 100, "precompute_ref_log_probs": True}}
    dpo = train(api, project, submission("m3-dpo", "dpo", gold, dpo_config), 3600)
    # A learned reward needs full weights, not an adapter (builtin/learned_rm@1).
    full = {"common": {"engine": "trl", "seed": 17, "update": {"strategy": "full"}}}
    rm_config = {**full, "engine": {"max_steps": 100}}
    rm_run = train(api, project, submission("m3-rm", "reward_model", gold, rm_config), 3600)
    report.update(dpo=dpo["id"], rm_run=rm_run["id"])
    save()
    rm = promote(api, rm_run["final_checkpoint_id"])
    reward = learned_reward(api, project, rm, pairs[:4])
    report.update(rm=rm["id"], reward=reward)
    runs = {}
    for algorithm in ("grpo", "rloo"):
        config = {
            "preset": f"{algorithm}-learned-rm",
            "common": {"engine": "trl", "seed": 17},
            "engine": {"max_steps": 100, "max_completion_length": 4},
            "rollout": {"mode": "hf"},  # vLLM rollouts wait on DG-20
        }
        body = submission(f"m3-{algorithm}", algorithm, prompts, config)
        runs[algorithm] = train(api, project, {**body, "reward_version_id": reward}, 3600)
        first, last = reward_trend(runs[algorithm]["id"])
        report[algorithm] = {
            "run": runs[algorithm]["id"],
            "reward_first10": first,
            "reward_last10": last,
        }
        save()
    candidate = promote(api, runs["grpo"]["final_checkpoint_id"])
    evaluation, promotion = gate_and_request(api, project, evals, candidate["id"], model)
    report.update(candidate=candidate["id"], evaluation=evaluation["id"], promotion=promotion)
    chain = {task, gold, rm_run["id"], reward, runs["grpo"]["id"]}
    report["lineage_missing"] = sorted(chain - lineage(api, candidate["id"]))
    save()
    print(json.dumps(report, indent=2))
    if report["lineage_missing"] or any(
        report[a]["reward_last10"] <= report[a]["reward_first10"] for a in runs
    ):
        raise SystemExit("M3 quality gates failed.")


if __name__ == "__main__":
    main()
