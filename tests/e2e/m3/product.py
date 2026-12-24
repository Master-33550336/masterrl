"""M3 through MasterRL (ADR-033): human pairwise feedback → DPO and a reward model → GRPO and
RLOO with the learned reward model → an evaluation that is not the training reward →
promotion → lineage. Every step goes through the public API, so the CPU stack run
(`stack_run.py`) and the laptop run (`tests/gpu/m3/run_laptop.py`) share it.

`api(method, path, body=None, key=None)` calls `/api/v1{path}` and returns the decoded JSON
(None for 204). Standard library only.
"""

from __future__ import annotations

import hashlib
import json
import random
import time
import uuid
from collections.abc import Callable
from typing import Any

Api = Callable[..., Any]


def poll(check: Callable[[], Any], seconds: float, what: str, every: float = 2.0) -> Any:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if found := check():
            return found
        time.sleep(every)
    raise TimeoutError(f"timed out after {seconds:.0f} s waiting for {what}")


def codebook(start: int, count: int) -> list[dict[str, str]]:
    """Deterministic A/B tickets (as in tests/gpu/s13/readiness.py): red → A, green → B."""
    rows = []
    for i in range(start, start + count):
        red = i % 2 == 1
        rows.append(
            {
                "prompt": f"Ticket {i:06}: status {'red' if red else 'green'}. "
                "Output letter A or B. Letter:",
                "chosen": " A" if red else " B",
                "rejected": " B" if red else " A",
            }
        )
    random.Random(42).shuffle(rows)
    return rows


def ready_version(api: Api, version: str, seconds: float = 600) -> dict:
    def ready():
        row = api("GET", f"/dataset-versions/{version}")
        if row["state"] == "INVALID":
            raise RuntimeError(f"dataset version {version} is INVALID: {row}")
        return row if row["state"] == "READY" else None

    return poll(ready, seconds, f"dataset version {version}")


def upload(
    api: Api, put: Callable[[str, bytes], None], project: str, schema: str, data: bytes
) -> str:
    """A new dataset `m3-<schema>` with one READY version of `data`; `put(url, data)` sends
    the bytes to the upload ticket."""
    name = f"m3-{schema}"
    dataset = api("POST", f"/projects/{project}/datasets", {"name": name})["id"]
    body = {
        "project_id": project,
        "filename": f"{name}.jsonl",
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
    upload_id = api("POST", "/uploads", body)["id"]
    put(api("POST", f"/uploads/{upload_id}:presign")["tickets"][0]["ticket"]["url"], data)
    api("POST", f"/uploads/{upload_id}:complete")
    version = api(
        "POST",
        f"/datasets/{dataset}/versions",
        {"source": "upload", "schema_id": schema, "uploads": [upload_id]},
    )["id"]
    return ready_version(api, version)["id"]


def jsonl(rows: list[dict]) -> bytes:
    return b"".join(json.dumps(r).encode() + b"\n" for r in rows)


def held_out() -> bytes:
    """128 tickets no run trains on, as `eval.v1` rows (enough for the gate's paired test)."""
    rows = [{"input": r["prompt"], "reference": r["chosen"].strip()} for r in codebook(5000, 128)]
    return jsonl(rows)


def label_pairs(api: Api, project: str, pairs: list[dict[str, str]], name: str) -> tuple[str, str]:
    """A pairwise task labelled by the caller (the human), exported as a dataset version."""
    rng = random.Random(7)
    items = []
    for p in pairs:
        swap = rng.random() < 0.5
        a, b = (p["rejected"], p["chosen"]) if swap else (p["chosen"], p["rejected"])
        items.append({"prompt": p["prompt"], "response_a": a, "response_b": b})
    task = api(
        "POST",
        f"/projects/{project}/feedback/tasks",
        {"name": name, "kind": "pairwise", "guidelines": "Pick the right letter.", "items": items},
    )["id"]
    me = api("GET", "/auth/me")
    user = (me.get("user") or {}).get("id") or "local-owner"
    api("PUT", f"/feedback/tasks/{task}/members/{user}", {"member": True})
    want = {p["prompt"]: p["chosen"] for p in pairs}
    while item := api("POST", f"/feedback/tasks/{task}/next-item"):
        choice = "left" if item["left"] == want[item["prompt"]] else "right"
        body = {"lease_id": item["lease_id"], "value": {"choice": choice}, "time_ms": 1500}
        api("POST", f"/feedback/items/{item['id']}/records", body)
        time.sleep(0.5)  # a labeller's pace; a tight loop trips the per-user rate limit
    dataset = api("POST", f"/projects/{project}/datasets", {"name": f"{name}-pairs"})["id"]
    export = api(
        "POST", f"/feedback/tasks/{task}:export", {"dataset_id": dataset, "source": "human"}
    )
    if export["rows"] != len(pairs):
        raise RuntimeError(f"the export kept {export['rows']} of {len(pairs)} pairs: {export}")
    return task, ready_version(api, export["dataset_version_id"])["id"]


def train(api: Api, project: str, body: dict, seconds: float) -> dict:
    """Validate, submit and wait for COMPLETED with a committed final checkpoint."""
    checked = api("POST", f"/projects/{project}/runs:validate", body)
    if not checked["ok"]:
        raise RuntimeError(f"{body['name']} does not validate: {checked['issues']}")
    run = api("POST", f"/projects/{project}/runs", body, key=f"m3-{uuid.uuid4()}")["id"]

    last: dict = {}

    def ended():
        row = last["row"] = api("GET", f"/runs/{run}")
        if row["state"] in ("FAILED", "REJECTED", "CANCELLED", "PAUSED"):
            raise RuntimeError(f"{body['name']} ended {row['state']}: {row.get('state_reason')}")
        return row if row["state"] == "COMPLETED" else None

    try:
        row = poll(ended, seconds, f"run {body['name']}", every=3)
    except TimeoutError as e:
        row = last.get("row") or {}
        raise TimeoutError(f"{e} ({run} is {row.get('state')}: {row.get('state_reason')})") from e
    checkpoint = api("GET", f"/checkpoints/{row['final_checkpoint_id']}")
    if checkpoint["state"] != "COMMITTED":
        raise RuntimeError(f"{body['name']} has no committed final checkpoint: {checkpoint}")
    return row


def promote(api: Api, checkpoint: str, seconds: float = 900) -> dict:
    """A run's checkpoint becomes a READY model version, its license acknowledged."""
    version = api("POST", f"/checkpoints/{checkpoint}:promote")["id"]

    def ready():
        row = api("GET", f"/model-versions/{version}")
        if row["state"] in ("FAILED", "INVALID"):
            raise RuntimeError(f"model version {version} is {row['state']}: {row}")
        return row if row["state"] == "READY" else None

    row = poll(ready, seconds, f"model version {version}")
    lic = row.get("license") or {}
    if lic.get("sha256") and not lic.get("acknowledged"):
        api(
            "POST",
            f"/model-versions/{version}:acknowledge-license",
            {"license_sha256": lic["sha256"]},
        )
    return api("GET", f"/model-versions/{version}")


def manifest_sha256(version: dict) -> str:
    """The P26 file-list hash a learned-RM reward pins (as the web reward editor computes it)."""
    lines = sorted(f"{f['path']}\0{f['sha256']}\n".encode() for f in version["files"])
    return hashlib.sha256(b"".join(lines)).hexdigest()


def learned_reward(api: Api, project: str, rm: dict, cases: list[dict]) -> str:
    """A reward whose only component is the learned reward model; tested, then published."""
    policy = {
        "apiVersion": "mrl.dev/reward/v1",
        "kind": "RewardPolicy",
        "metadata": {"name": "m3-learned-rm", "signal": "scalar.sequence"},
        "spec": {
            "components": [
                {
                    "id": "rm",
                    "use": "builtin/learned_rm@1",
                    "weight": 1.0,
                    "params": {
                        "model_version_id": rm["id"],
                        "manifest_sha256": manifest_sha256(rm),
                    },
                }
            ],
            "aggregation": {"method": "weighted_sum", "where": "platform"},
            "failure": {
                # TRL trains on a fixed batch: a failed score becomes 0, never a gap.
                "on_timeout": {"action": "fallback", "fallback_value": 0.0},
                "on_error": {"action": "fallback", "fallback_value": 0.0},
                "max_failure_rate": 0.2,
            },
            "tests": "tests.yaml",
        },
    }
    test_cases = [
        {
            "name": f"case-{i}",
            "sample": {"prompt": c["prompt"], "completion": c["chosen"]},
            "expect": {"resolution": "SCORED"},
        }
        for i, c in enumerate(cases)
    ]
    made = api(
        "POST",
        f"/projects/{project}/rewards",
        {"name": "m3-learned-rm", "version": {"policy": policy, "test_cases": test_cases}},
    )
    version = made["versions"][0]["id"]
    report = api("POST", f"/reward-versions/{version}:test")

    def settled():
        row = api("GET", f"/reward-versions/{version}")
        if row["state"] == "FAILED_TESTS":
            raise RuntimeError(f"the learned reward failed its tests: {row}")
        return row if row["publishable"]["ok"] else None

    poll(settled, 900, f"reward test report {report.get('job_id')}", every=3)
    published = api("POST", f"/reward-versions/{version}:publish")
    if published["state"] != "PUBLISHED":
        raise RuntimeError(f"the learned reward did not publish: {published}")
    return version


def evaluate(
    api: Api, project: str, suite_version: str, model: str, base: str | None = None
) -> dict:
    """`model` (against `base`, if given) on a suite that is not the training reward."""
    body = {"suite_version_id": suite_version, "model_version_id": model, "use_gpu": False}
    if base:
        body["baseline_model_version_id"] = base
    evaluation = api("POST", f"/projects/{project}/evaluations", body, key=f"m3-{uuid.uuid4()}")

    def done():
        row = api("GET", f"/evaluations/{evaluation['id']}")
        if row["state"] == "FAILED":
            raise RuntimeError(f"evaluation {evaluation['id']} failed: {row.get('state_reason')}")
        return row if row["state"] == "READY" else None

    return poll(done, 1800, f"evaluation {evaluation['id']}", every=3)


def lineage(api: Api, model: str) -> set[str]:
    """Typed ids upstream of `model`."""
    graph = api("GET", f"/lineage/{model}?direction=up&depth=10")
    return {n["id"] for n in graph["nodes"]}


def gate_and_request(
    api: Api, project: str, evals: str, candidate: str, base: str
) -> tuple[dict, dict]:
    """A held-out suite, the base's evaluation pinned as the gate's baseline (no drop allowed
    in exact match), the candidate's evaluation, then the promotion request."""
    task = {
        "id": "held-out",
        "provider": "custom",
        "dataset_version_id": evals,
        "metrics": [{"name": "exact_match"}, {"name": "loss"}],
        "primary_metric": "exact_match",
    }
    body = {"name": "m3-held-out", "spec": {"tasks": [task]}}
    suite = api("POST", f"/projects/{project}/eval-suites", body)
    version = suite["versions"][-1]["id"] if suite.get("versions") else suite["version"]["id"]
    baseline = evaluate(api, project, version, base)
    rule = {"max_drop": 0.0, "baseline_evaluation_id": baseline["id"]}
    gate = {"suite_id": suite["id"], "task": "held-out", "vs_baseline": rule}
    api("PUT", f"/projects/{project}/promotion-policy", {"gates": [gate], "approvals": 1})
    evaluation = evaluate(api, project, version, candidate, base)
    promotion = api("POST", f"/model-versions/{candidate}:request-promotion", {"note": "M3"})
    if promotion["state"] != "REQUESTED":
        raise RuntimeError(f"the promotion gate did not pass: {promotion}")
    return evaluation, promotion
