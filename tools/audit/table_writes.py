#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Fail when a server module writes a table another module writes (Doc 13 R2).

Read-only joins across modules are allowed (ADR draft A-4). Writes are owner-only: a
table may be written (INSERT INTO, UPDATE, DELETE FROM) by one module under
crates/mrl-server/src/modules. SHARED freezes the tables several modules wrote before
this check existed; a new writer fails until it goes through the owner's function.
Test files and `#[cfg(test)] mod tests` blocks are skipped.

Usage: table_writes.py [REPO_ROOT]
"""

import re
import sys
from collections import defaultdict
from pathlib import Path

MODULES = Path("crates/mrl-server/src/modules")
WRITE = re.compile(
    r"(?<!FOR )(?<!DO )(?<!KEY )\b(?:INSERT\s+INTO|UPDATE|DELETE\s+FROM)\s+([a-z_][a-z0-9_]*)\b"
)
TEST_BLOCK = re.compile(r"#\[cfg\(test\)\]\s*mod tests\b")

# Every module allowed to write each shared table, frozen on 2026-12-23. `jobs` also moves
# rows between orgs (jobs/projects.rs rehome); `scheduler` co-owns job placement (Doc 00
# §6.1). `rewards` -> `jobs` (rewards/checks.rs) is a known offender to route through jobs.
SHARED: dict[str, set[str]] = {
    "agent_commands": {"nodes", "scheduler", "serving"},
    "ai_providers": {"jobs", "providers"},
    "alerts": {"alerts", "jobs"},
    "annotation_guidelines": {"feedback", "jobs"},
    "artifacts": {"artifacts", "uploads"},
    "attempt_placements": {"jobs", "scheduler"},
    "benchmark_contamination": {"evals", "jobs"},
    "benchmark_previews": {"evals", "jobs"},
    "benchmark_versions": {"evals", "jobs"},
    "benchmarks": {"evals", "jobs"},
    "checkpoints": {"checkpoints", "safety"},
    "compute_pools": {"nodes", "team"},
    "dataset_versions": {"datasets", "feedback"},
    "eval_suite_versions": {"evals", "jobs"},
    "eval_suites": {"evals", "jobs", "promotion"},
    "evaluation_results": {"evals", "jobs"},
    "evaluation_samples": {"evals", "jobs"},
    "evaluations": {"evals", "jobs"},
    "experiment_journal": {"experimenter", "tools_api"},
    "experiments": {"jobs", "runs", "team"},
    "feedback_assignments": {"feedback", "jobs"},
    "feedback_exports": {"feedback", "jobs"},
    "feedback_items": {"feedback", "jobs"},
    "feedback_labelings": {"feedback", "jobs"},
    "feedback_records": {"feedback", "jobs"},
    "feedback_resolutions": {"feedback", "jobs"},
    "feedback_tasks": {"feedback", "jobs"},
    "job_attempts": {"jobs", "scheduler"},
    "jobs": {"jobs", "rewards", "scheduler"},
    "license_acknowledgements": {"jobs", "models"},
    "machine_environment_requests": {"doctor", "engines"},
    "mirror_deliveries": {"jobs", "mirror"},
    "model_files": {"jobs", "models"},
    "model_submission_keys": {"jobs", "models"},
    "model_versions": {"jobs", "models", "promotion"},
    "models": {"jobs", "models"},
    "node_control_inbox": {"nodes", "rl"},
    "organizations": {"team", "tenancy"},
    "outbox_events": {"events", "jobs"},
    "playground_keys": {"playground", "serving"},
    "playground_sessions": {"playground", "serving"},
    "projects": {"team", "tenancy"},
    "promotion_approvals": {"jobs", "promotion"},
    "promotion_policies": {"jobs", "promotion"},
    "promotions": {"jobs", "promotion"},
    "provider_notice_acks": {"jobs", "providers"},
    "provider_uses": {"jobs", "providers"},
    "resource_estimates": {"jobs", "scheduler", "submission"},
    "resource_reservations": {"scheduler", "serving"},
    "role_bindings": {"team", "tenancy"},
    "run_configs": {"feedback", "jobs", "runs"},
    "runs": {"checkpoints", "feedback", "jobs", "runs"},
    "setup_profiles": {"desktop", "sync", "team"},
    "storage_intents": {"artifacts", "uploads"},
    "team_limits": {"quotas", "team"},
    "users": {"auth", "sync", "tenancy"},
    "workspaces": {"team", "tenancy"},
}


def strip_tests(text: str) -> str:
    m = TEST_BLOCK.search(text)
    return text[: m.start()] if m else text


def writes(root: Path) -> dict[str, dict[str, list[str]]]:
    """table -> module -> ["file:line", ...]."""
    found: dict[str, dict[str, list[str]]] = defaultdict(lambda: defaultdict(list))
    base = root / MODULES
    for path in sorted(base.rglob("*.rs")):
        if "test" in path.name:
            continue
        module = path.relative_to(base).parts[0].removesuffix(".rs")
        for no, line in enumerate(strip_tests(path.read_text()).splitlines(), 1):
            if line.lstrip().startswith("//"):
                continue
            for table in WRITE.findall(line):
                found[table][module].append(f"{path.relative_to(root)}:{no}")
    return found


def problems(found: dict[str, dict[str, list[str]]]) -> list[str]:
    out = []
    for table, by_module in sorted(found.items()):
        if len(by_module) < 2:
            continue
        allowed = SHARED.get(table)
        if allowed is None:
            out.append(f"{table}: written by {', '.join(sorted(by_module))}")
            continue
        for module in sorted(set(by_module) - allowed):
            for where in by_module[module]:
                out.append(
                    f"{where}: {module} writes {table}, owned by {', '.join(sorted(allowed))}"
                )
    return out


def main() -> int:
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2]
    found = problems(writes(root))
    for p in found:
        print(p)
    if found:
        print("Write through the owning module's function instead (Doc 13 R2).")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
