"""Owner-run S13 on a 4 or 6 GB laptop, through MasterRL (ADR-033): DPO and a reward model.

`tools/gpu-session/run.mjs` runs it on the laptop: `--project <test project> --model <staged
decoder folder> --gb 4|6 --output s13.json`, with MRL_SERVER and MRL_LAUNCH_SECRET (or
MRL_TOKEN). The folder is imported as a model, the tickets are uploaded as datasets, and both
methods train for 100 steps on this laptop's GPU with the matching QLoRA preset. DPO must win
more held-out tickets than the base (a product evaluation that compares answer likelihoods,
paired 95% bootstrap interval above zero); the reward model's held-out accuracy (its own
evaluation split) must beat the majority answer. A failed run keeps its failure, worker
traceback and log tail in the report. `--plan` prints the requests without a server.
"""

# pyright: reportMissingImports=false

import argparse
import json
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from through_product import (
    evaluate,
    final_checkpoint,
    import_model,
    suffix,
    this_machine,
    train,
    trainer,
    upload,
)

from mrl_sdk import Client

SEED = 42
STEPS = 100
PRESETS = {"dpo": "dpo-qlora-{gb}gb", "reward_model": "reward-model-qlora-{gb}gb"}


def examples(start: int, count: int) -> list[dict[str, str]]:
    """A balanced, deterministic codebook with ticket IDs disjoint across splits."""
    records = []
    for i in range(start, start + count):
        color = "red" if i % 2 else "green"
        records.append(
            {
                "prompt": f"Ticket {i:06}: status {color}. Output letter A or B. Letter:",
                "chosen": " A" if color == "red" else " B",
                "rejected": " B" if color == "red" else " A",
            }
        )
    random.Random(SEED).shuffle(records)
    return records


def choices(held: list[dict[str, str]]) -> list[dict]:
    """eval.v1 items: the evaluation picks the likelier of A and B after the prompt."""
    return [
        {
            "input": r["prompt"],
            "reference": r["chosen"].strip(),
            "meta": {"id": f"s13-{i}", "choices": ["A", "B"]},
        }
        for i, r in enumerate(held)
    ]


def submission(method: str, gb: int, model: str, datasets: list[str], node: str) -> dict:
    return {
        "name": f"s13-{method}-{gb}gb",
        "algorithm_id": method,
        "base_model_version_id": model,
        "dataset_version_ids": datasets,
        "seeds": {"global": SEED},
        "config": {
            "preset": PRESETS[method].format(gb=gb),
            "common": {"engine": "trl", "seed": SEED},
            # Save (and evaluate the reward model) at the last step.
            "engine": {"max_steps": STEPS, "learning_rate": 0.0002, "save_steps": STEPS},
        },
        "resources": {"roles": [trainer(node, gb)]},
        "max_runtime_seconds": 5400,
    }


def suite(dataset: str) -> dict:
    task = {
        "id": "held-out",
        "provider": "lmeval",
        "output": "multiple_choice",
        "dataset_version_id": dataset,
        "metrics": [{"name": "acc"}],
        "primary_metric": "acc",
    }
    return {"name": f"s13-held-out-{suffix()}", "spec": {"tasks": [task]}}


def plan(gb: int) -> dict:
    """The requests a session sends, with placeholder IDs."""
    return {
        "dpo": submission("dpo", gb, "<model>", ["<train>"], "<node>"),
        "reward_model": submission("reward_model", gb, "<model>", ["<train>", "<held>"], "<node>"),
        "suite": suite("<held-eval>"),
        "train_rows": len(examples(0, 512)),
        "held_out": len(choices(examples(10000, 256))),
    }


def score(client: Client, project: str, report: dict, held_eval: str, held: list) -> None:
    """DPO vs the base on the held-out choices; the reward model's own held-out accuracy."""
    model = report["model_version"]
    made = client.call("create_eval_suite", path={"prj": project}, body=suite(held_eval))
    version = made["versions"][-1]["id"] if made.get("versions") else made["version"]["id"]
    base = evaluate(client, project, version, {"model_version_id": model})
    tuned = evaluate(client, project, version, {"checkpoint_id": report["dpo"]["checkpoint"]})
    body = {"baseline_evaluation_id": base["id"], "candidate_evaluation_id": tuned["id"]}
    rows = client.call("compare_evaluations", body=body)["rows"]
    acc = next(r for r in rows if r["metric"] == "acc")
    report["dpo"].update(
        before=acc["baseline"],
        after=acc["candidate"],
        win_rate_change=acc["delta"],
        ci95=[acc["delta_ci_lo"], acc["delta_ci_hi"]],
        evaluations=[base["id"], tuned["id"]],
    )
    rm_run = {"run": report["reward_model"]["run"]}
    series = client.call("query_run_metrics", path=rm_run, query={"series": "eval/accuracy"})
    points = {p["x"]: p["value"] for s in series["series"] for p in s["points"]}
    majority = max(sum(r["chosen"] == x for r in held) for x in (" A", " B")) / len(held)
    report["reward_model"].update(accuracy=points.get(STEPS), majority=majority)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project")
    parser.add_argument("--model", type=Path)
    parser.add_argument("--gb", type=int, choices=(4, 6), required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--plan", action="store_true", help="print the requests and exit")
    args = parser.parse_args()
    if args.plan:
        print(json.dumps(plan(args.gb), indent=2))
        return
    if not (args.project and args.model and args.output):
        parser.error("--project, --model and --output are required.")
    client = Client.from_env()
    machine = this_machine(client)
    node, tag, held = machine["id"], suffix(), examples(10000, 256)
    report: dict = {
        "device": (machine.get("gpu_models") or [None])[0],
        "node": node,
        "profile_gb": args.gb,
        "model": args.model.name,
        "seed": SEED,
        "held_out": len(held),
    }

    def save() -> None:
        text = json.dumps(report, indent=2, allow_nan=False) + "\n"
        args.output.write_text(text, encoding="utf-8")

    def dataset(name: str, schema: str, rows: list[dict]) -> str:
        return upload(client, args.project, f"s13-{name}-{tag}", schema, rows)

    model = import_model(client, args.project, args.model, node, f"s13-base-{tag}")
    train_set = dataset("train", "pref.pairwise.v1", examples(0, 512))
    held_pref = dataset("held", "pref.pairwise.v1", held)
    held_eval = dataset("held-eval", "eval.v1", choices(held))
    report["model_version"] = model
    for method, datasets in (("dpo", [train_set]), ("reward_model", [train_set, held_pref])):
        run = train(client, args.project, submission(method, args.gb, model, datasets, node), 5400)
        report[method] = {"run": run["id"]}
        if "failure" in run:
            # GC-4: keep the cause. The agent's copy of the traceback is deleted later.
            report[method]["failure"] = run["failure"]
            for a in run["failure"]["attempts"]:
                if a["traceback"]:
                    path = args.output.with_name(f"{args.output.stem}-{method}-{a['id']}.txt")
                    path.write_text(a["traceback"], encoding="utf-8")
            save()
            raise SystemExit(f"S13 {method} ended {run['state']}; see {args.output}.")
        report[method]["checkpoint"] = final_checkpoint(client, run, STEPS)["id"]
        save()

    score(client, args.project, report, held_eval, held)
    save()
    print(json.dumps(report, indent=2))
    accuracy, majority = report["reward_model"]["accuracy"], report["reward_model"]["majority"]
    if report["dpo"]["ci95"][0] <= 0 or accuracy is None or accuracy <= majority:
        raise SystemExit("S13 did not clear both held-out thresholds.")


if __name__ == "__main__":
    main()
