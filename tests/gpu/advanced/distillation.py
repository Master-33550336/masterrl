"""Laptop L1 for logit distillation, through MasterRL (ADR-033; P48 Done-when).

`tools/gpu-session/run.mjs` runs it on the CUDA laptop: `<student folder> <teacher folder>
<rl.prompt.v1 JSONL> --project <test project>`, with MRL_SERVER and MRL_LAUNCH_SECRET (or
MRL_TOKEN). Both folders are imported as models on this laptop, the prompts are uploaded as a
dataset, and `runs:validate` checks a `distill_logit` run pinned to this laptop's GPU (L0 and
L1). `--plan` prints the request without a server.
"""

# pyright: reportMissingImports=false

import argparse
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from through_product import import_model, suffix, this_machine, trainer, upload

from mrl_sdk import Client


def submission(model: str, teacher: str, dataset: str, node: str) -> dict:
    return {
        "name": "distillation-l1",
        "algorithm_id": "distill_logit",
        "base_model_version_id": model,
        "dataset_version_ids": [dataset],
        "seeds": {"global": 7},
        "config": {
            "preset": "distill-logit-small",
            "common": {"engine": "trl", "teacher_model_version_id": teacher},
            "engine": {"max_length": 128},
        },
        "resources": {"roles": [trainer(node, 4)]},
        "max_runtime_seconds": 3600,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ("model", "teacher", "train"):
        parser.add_argument(role, type=Path, nargs="?")
    parser.add_argument("--project")
    parser.add_argument("--plan", action="store_true", help="print the request and exit")
    args = parser.parse_args()
    if args.plan:
        print(json.dumps(submission("<model>", "<teacher>", "<prompts>", "<node>"), indent=2))
        return
    if not (args.project and args.model and args.teacher and args.train):
        parser.error("Give the student, teacher and prompts, and --project.")
    client = Client.from_env()
    machine = this_machine(client)
    node, tag = machine["id"], suffix()
    model = import_model(client, args.project, args.model, node, f"l1-student-{tag}")
    teacher = import_model(client, args.project, args.teacher, node, f"l1-teacher-{tag}")
    lines = args.train.read_text(encoding="utf-8").splitlines()
    rows = [json.loads(line) for line in lines if line.strip()]
    prompts = upload(client, args.project, f"l1-prompts-{tag}", "rl.prompt.v1", rows)
    start = time.monotonic()
    body = submission(model, teacher, prompts, node)
    checked = client.call("validate_run", path={"prj": args.project}, body=body)
    if not checked["ok"]:
        raise SystemExit(json.dumps(checked["issues"], indent=2))
    print(
        (machine.get("gpu_models") or ["GPU"])[0],
        f"L1 passed in {time.monotonic() - start:.2f}s",
        json.dumps(checked.get("estimate")),
    )


if __name__ == "__main__":
    main()
