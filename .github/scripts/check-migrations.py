#!/usr/bin/env python3
"""Migration rules for a pull request (README §3.2, Doc 09 §1 expand/contract).

- Applied migrations never change: no edit, delete or rename.
- A new migration sorts after every migration on the base branch, so fresh and
  upgraded databases apply the same order.
- New migrations only add. DROP TABLE/COLUMN, RENAME, a column TYPE change or
  SET NOT NULL needs a `-- contract: <reason>` line (a reviewed contract step).
- A migration that touches a shared table must run every DB suite: no DB workflow
  may skip a pull request by path (runtime SQL is checked only by those suites).

Usage: check-migrations.py BASE_REF  (run from the repository root)
"""

import re
import subprocess
import sys
from pathlib import Path

DIR = "crates/mrl-server/migrations"
NAME = re.compile(r"(\d{5})_[a-z0-9_]+\.sql")
SHARED = ("jobs", "job_attempts", "checkpoints", "compute_nodes", "runs", "outbox_events")
NOT_ADDITIVE = re.compile(
    r"\bDROP\s+(TABLE|COLUMN)\b|\bRENAME\b|\bALTER\s+COLUMN\s+\w+\s+(SET\s+DATA\s+)?TYPE\b"
    r"|\bSET\s+NOT\s+NULL\b",
    re.IGNORECASE,
)


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def sql_only(text: str) -> str:
    return re.sub(r"--[^\n]*", "", text)


def touches_shared(text: str) -> bool:
    return any(re.search(rf"\b{t}\b", sql_only(text), re.IGNORECASE) for t in SHARED)


def path_filtered(workflow: str) -> bool:
    """Whether a workflow's pull_request trigger has a paths filter."""
    on = workflow.split("\njobs:", 1)[0]
    return bool(re.search(r"^\s+(paths|paths-ignore):", on, re.MULTILINE))


def problems(base: list[str], changes: list[tuple[str, str]], read, workflows: dict) -> list[str]:
    """`changes`: (git status letter, path) for migration files; `read(path)` gives new text."""
    found = []
    top = max((int(m.group(1)) for n in base if (m := NAME.fullmatch(n))), default=0)
    shared = False
    for status, path in changes:
        name = Path(path).name
        if status != "A":
            found.append(f"{name}: applied migrations never change; add a new one instead")
            continue
        m = NAME.fullmatch(name)
        if not m:
            found.append(f"{name}: name it PPNNN_name.sql")
            continue
        if int(m.group(1)) <= top:
            found.append(f"{name}: number it after {top:05d}, the newest on the base branch")
        text = read(path)
        if NOT_ADDITIVE.search(sql_only(text)) and "-- contract:" not in text:
            found.append(f"{name}: not additive; add `-- contract: <reason>` if this is reviewed")
        shared = shared or touches_shared(text)
    if shared:
        found += [
            f"{w}: a shared-table migration must run every DB suite; remove its paths filter"
            for w, text in sorted(workflows.items())
            if "postgres" in text and path_filtered(text)
        ]
    return found


def main(base_ref: str) -> int:
    merge_base = git("merge-base", base_ref, "HEAD").strip()
    base = git("ls-tree", "--name-only", f"{merge_base}:{DIR}").split()
    changes = []
    for line in git(
        "diff", "--name-status", "--no-renames", merge_base, "HEAD", "--", DIR
    ).splitlines():
        status, path = line.split("\t", 1)
        changes.append((status[0], path))
    workflows = {
        p.name: p.read_text(encoding="utf-8") for p in Path(".github/workflows").glob("*.yml")
    }
    found = problems(base, changes, lambda p: Path(p).read_text(encoding="utf-8"), workflows)
    for p in found:
        print(f"::error::{p}")
    print(f"{len(changes)} migration change(s) checked, {len(found)} problem(s).")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
