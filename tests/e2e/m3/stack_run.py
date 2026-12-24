"""M3 on the real CPU stack (core, storage, agent, installed TRL worker; ADR-033): see product.py.

The tiny random model learns nothing here; this run proves the product path and its records.
Quality on real models is the laptop run's job (tests/gpu/m3/run_laptop.py).
"""

import hashlib
import json
import shutil
import subprocess
import sys
import urllib.request
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "m1"))
sys.path.insert(0, str(HERE))
from e2e1 import Run, submission  # pyright: ignore[reportMissingImports]  # noqa: E402
from product import (  # noqa: E402
    codebook,
    gate_and_request,
    held_out,
    jsonl,
    label_pairs,
    learned_reward,
    lineage,
    promote,
    train,
    upload,
)
from stack import PG, ROOT, Stack, StackError, fresh_work, log, public_id  # pyright: ignore[reportMissingImports]  # noqa: E402

PROMPTS = jsonl([{"prompt": r["prompt"]} for r in codebook(1000, 8)])


def put_of(stack: Stack):
    """PUT to an upload ticket: the core's own (relative) or a presigned storage URL."""

    def put(url: str, data: bytes) -> None:
        own = url.startswith("/")
        headers = {"x-mrl-launch-secret": stack.secret} if own else {}
        request = urllib.request.Request(
            stack.url + url if own else url, method="PUT", data=data, headers=headers
        )
        with urllib.request.urlopen(request, timeout=30) as response:
            assert 200 <= response.status < 300

    return put


def api_of(stack: Stack):
    def api(method: str, path: str, body: object | None = None, key: str | None = None):
        return stack.api(method, path, body, key) or None

    return api


def run_body(model: str, dataset: str, name: str, algorithm: str, config: dict) -> dict:
    body = submission(model, dataset)
    body.update(name=name, algorithm_id=algorithm, config=config)
    return body


def report(stack: Stack) -> None:
    """On failure: what each run, its attempts and the logs say (CI keeps no other trace)."""
    try:
        print("failed jobs and attempts:", json.dumps(stack.failures(), indent=2))
        ids = stack.sql("SELECT id FROM runs WHERE status_summary <> 'COMPLETED'").split()
        for run in (stack.run_state(public_id("run", i)) for i in ids):
            print(f"run {run['id']} {run.get('name')} {run['state']}: {run.get('state_reason')}")
            print(json.dumps(stack.api("GET", f"/runs/{run['id']}/attempts")["items"], indent=2))
            timeline = stack.api("GET", f"/runs/{run['id']}/timeline?limit=200")["items"]
            for event in timeline[-40:]:
                print(" ", event.get("at"), event["type"], json.dumps(event.get("payload"))[:300])
    except Exception as e:  # the report must not hide the failure
        print(f"report: {e!r}")
    for path in sorted(stack.work.rglob("*.log")):
        lines = path.read_text(errors="replace").splitlines()[-60:]
        print(f"==> {path.relative_to(stack.work)} (last {len(lines)} lines)")
        print("\n".join(lines))


def clean_up(stack: Stack, evidence: dict) -> None:
    stack.down()
    subprocess.run(
        ["dropdb", "--if-exists", "--force", "--maintenance-db", f"{PG}/masterrl", stack.db_name],
        check=False,
    )
    print(json.dumps(evidence, indent=2))
    # A failed run keeps its folder (logs, agent state) for CI to upload.
    if evidence.get("passed") and "--keep" not in sys.argv:
        shutil.rmtree(stack.work, ignore_errors=True)


def main() -> None:
    stack = Stack(
        work=fresh_work("m3"),
        db_name=f"mrl_m3_{uuid.uuid4().hex[:8]}",
        own_storage=True,
        extra_env={"MRL_SUBMISSION__PROBE_TIMEOUT_SECONDS": "300"},
    )
    api = api_of(stack)
    evidence: dict = {}
    try:
        stack.up({"trl"})
        # The evaluation engine's runtime, as stack.py links TRL's (an installed adapter).
        lmeval = ROOT / "python/adapters/mrl-adapter-lmeval"
        lock = hashlib.sha256((lmeval / "uv.lock").read_bytes()).hexdigest()
        (stack.work / "agent-state/runtimes" / f"uv-sha256-{lock}").symlink_to(lmeval)
        project, base, _ = Run(stack).seed()
        pairs = codebook(0, 16)
        task, gold = label_pairs(api, project, pairs, "m3-codebook")
        evidence.update(feedback_task=task, pairs=gold)
        log(f"feedback {task} exported {gold}")
        preference = {"common": {"engine": "trl", "update": {"strategy": "lora"}}}
        dpo = train(
            api,
            project,
            run_body(
                base,
                gold,
                "m3-dpo",
                "dpo",
                {
                    **preference,
                    "engine": {"max_steps": 2, "max_length": 128, "precompute_ref_log_probs": True},
                },
            ),
            900,
        )
        rm_run = train(
            api,
            project,
            # A learned reward needs full weights, not an adapter (builtin/learned_rm@1).
            run_body(
                base,
                gold,
                "m3-rm",
                "reward_model",
                {
                    "common": {"engine": "trl", "update": {"strategy": "full"}},
                    "engine": {"max_steps": 2, "max_length": 128},
                },
            ),
            900,
        )
        rm = promote(api, rm_run["final_checkpoint_id"])
        evidence.update(dpo=dpo["id"], rm_run=rm_run["id"], rm=rm["id"])
        log(f"DPO {dpo['id']}; reward model {rm['id']} from {rm_run['id']}")
        reward = learned_reward(api, project, rm, pairs[:2])
        evidence["reward"] = reward
        prompts = upload(api, put_of(stack), project, "rl.prompt.v1", PROMPTS)
        policies = {}
        for algorithm in ("grpo", "rloo"):
            config = {
                "preset": f"{algorithm}-learned-rm",
                "common": {"engine": "trl", "seed": 3},
                "engine": {"max_steps": 2, "max_completion_length": 4, "save_steps": 2},
                "rollout": {"mode": "hf"},
            }
            body = run_body(base, prompts, f"m3-{algorithm}", algorithm, config)
            body["reward_version_id"] = reward
            # The managed scorer adds a 1-core Reward role. The agent counts physical cores, and
            # a 4-vCPU CI runner has 2: 2 trainer cores + 1 would never be placed.
            body["resources"]["roles"][0]["cpu_millis"] = 1000
            policies[algorithm] = train(api, project, body, 1200)
            log(f"{algorithm} {policies[algorithm]['id']} completed with {reward}")
        evidence.update({k: v["id"] for k, v in policies.items()})
        candidate = promote(api, policies["grpo"]["final_checkpoint_id"])
        evals = upload(api, put_of(stack), project, "eval.v1", held_out())
        evaluation, promotion = gate_and_request(api, project, evals, candidate["id"], base)
        approved = stack.api("POST", f"/promotions/{promotion['id']}:approve", {})
        evidence.update(candidate=candidate["id"], evaluation=evaluation["id"], promotion=approved)
        if broken := stack.invariants():
            raise StackError(f"invariants: {broken}")
        ids = lineage(api, candidate["id"])
        chain = {
            "feedback task": task,
            "dataset version": gold,
            "reward-model run": rm_run["id"],
            "reward version": reward,
            "RL run": policies["grpo"]["id"],
            "checkpoint": policies["grpo"]["final_checkpoint_id"],
        }
        missing = {k: v for k, v in chain.items() if v not in ids}
        if missing:
            raise StackError(f"lineage of {candidate['id']} misses {missing}: {sorted(ids)}")
        log("M3 PASS " + json.dumps(evidence))
        evidence["passed"] = True
    except BaseException:
        report(stack)
        raise
    finally:
        clean_up(stack, evidence)


if __name__ == "__main__":
    main()
