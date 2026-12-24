#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Fail when mrl-server uses the mrl-agent crate outside the ADR-041 list.

ADR-041 allows the core to link mrl-agent only for the files in ALLOWED. A new use needs
an ADR. Test files and `#[cfg(test)] mod tests` blocks are skipped. CI also checks that
mrl-agent never depends on mrl-server (ci-rust.yml).

Usage: agent_uses.py [REPO_ROOT]
"""

import re
import sys
from pathlib import Path

from table_writes import strip_tests

SERVER = Path("crates/mrl-server/src")
USE = re.compile(r"\bmrl_agent\b")
ALLOWED = {
    "modules/providers/command.rs",  # 1. sandboxed custom-command providers (Solo)
    "modules/desktop/doctor.rs",  # 2. the hardware doctor
    "modules/providers/mod.rs",  # 3. the local agent's config
    "modules/rl/archive.rs",  # 4. the rollout-archive janitor constant
    # 5. the serving wire types (schemas/serving/*.v1, ADR draft A-1)
    "modules/serving/lifecycle.rs",
    "modules/serving/mod.rs",
    "modules/serving/openai.rs",
    "modules/serving/source.rs",
    # Known offenders outside ADR-041, frozen 2026-12-23: the engines area must move them
    # through the agent (P47 install probes) or record them in an ADR.
    "modules/engines/install/mod.rs",
    "modules/engines/install/probes.rs",
}


def uses(root: Path) -> list[str]:
    base = root / SERVER
    found = []
    for path in sorted(base.rglob("*.rs")):
        rel = path.relative_to(base).as_posix()
        if "test" in path.name or rel in ALLOWED:
            continue
        for no, line in enumerate(strip_tests(path.read_text()).splitlines(), 1):
            if not line.lstrip().startswith("//") and USE.search(line):
                found.append(f"{SERVER / rel}:{no}: uses mrl_agent outside ADR-041")
    return found


def main() -> int:
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2]
    found = uses(root)
    for p in found:
        print(p)
    if found:
        print("Use mrl-proto or mrl-domain instead, or record the use in an ADR (ADR-041).")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
