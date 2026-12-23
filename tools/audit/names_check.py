#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Flag names that are not frozen (ADR-031).

Plan mode reads the frozen lists (docs/architecture/names-frozen-v1.md and, when present,
names-frozen-v1.1.md, sections "## Tables" and "## Agent commands") and scans
docs/implementation/*.md. On a line that mentions "table(s)", every back-ticked snake_case
name must be a frozen table. On a line that mentions "command(s)", every back-ticked
PascalCase name must be a frozen agent command.

API mode (--openapi, run in CI) diffs the operations in openapi/mrl-api-v1.yaml against
tools/audit/frozen-api-v1.1.txt: the v1.1 freeze (every path at the Wave 10 integration,
with v1.1's "Kept in the v1 form" routes in their frozen form). An old route in REPLACED is
allowed only while its frozen replacement is not built yet. A new path needs an ADR and an
update of the snapshot.

Usage: names_check.py [MAIN_FOLDER]   (default: the main checkout)
       names_check.py --openapi [REPO]  (default: this checkout)
"""

import re
import subprocess
import sys
from pathlib import Path

SNAKE = re.compile(r"`([a-z][a-z0-9]*(?:_[a-z0-9]+)*)`")
PASCAL = re.compile(r"`([A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+)`")
TABLE_WORD = re.compile(r"\btables?\b", re.IGNORECASE)
OPERATION = re.compile(r"^  (/\S+):$|^    (get|put|post|patch|delete):$")
SNAPSHOT = "tools/audit/frozen-api-v1.1.txt"
# names-frozen v1.1 "Kept in the v1 form": built route -> frozen route.
REPLACED = {
    "POST /api/v1/engine-installs/{id}/approve": "POST /api/v1/engine-versions/{ev}:approve",
    "POST /api/v1/engine-installs/{id}/disable": "POST /api/v1/engine-versions/{ev}:disable",
    "POST /api/v1/gguf/{mv}/exports": "POST /api/v1/model-versions/{mv}:export",
}
COMMAND_WORD = re.compile(r"\bcommands?\b", re.IGNORECASE)


def main_folder() -> Path:
    common = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    return Path(common).parent


def frozen(names_md: str, heading: str) -> set[str]:
    body = names_md.split(f"\n## {heading}\n", 1)[1].split("\n## ", 1)[0]
    return set(re.findall(r"^- `([^`]+)`", body, re.MULTILINE))


def check(main: Path) -> list[str]:
    tables: set[str] = set()
    commands: set[str] = set()
    for version in ("v1", "v1.1"):
        path = main / f"docs/architecture/names-frozen-{version}.md"
        if version == "v1" or path.exists():
            names_md = path.read_text()
            tables |= frozen(names_md, "Tables")
            commands |= frozen(names_md, "Agent commands")
    problems = []
    for doc in sorted((main / "docs/implementation").glob("*.md")):
        for n, line in enumerate(doc.read_text().splitlines(), 1):
            where = f"{doc.relative_to(main)}:{n}"
            if TABLE_WORD.search(line):
                problems += [
                    f"{where}: table `{t}` is not frozen"
                    for t in SNAKE.findall(line)
                    if t not in tables
                ]
            if COMMAND_WORD.search(line):
                problems += [
                    f"{where}: command `{c}` is not frozen"
                    for c in PASCAL.findall(line)
                    if c not in commands
                ]
    return problems


def operations(openapi: str) -> set[str]:
    """`METHOD /path` for every operation under `paths:`."""
    paths = openapi.split("\npaths:\n", 1)[1]
    paths = re.split(r"\n[a-z]", paths, maxsplit=1)[0]
    ops, path = set(), ""
    for line in paths.splitlines():
        if m := OPERATION.match(line):
            if m[1]:
                path = m[1]
            else:
                ops.add(f"{m[2].upper()} {path}")
    return ops


def check_openapi(repo: Path) -> list[str]:
    built = operations((repo / "openapi/mrl-api-v1.yaml").read_text())
    lines = (repo / SNAPSHOT).read_text().splitlines()
    frozen_ops = {line for line in lines if line and not line.startswith("#")}
    pending = {old for old, new in REPLACED.items() if old in built and new not in built}
    problems = [
        f"{op}: not frozen (names-frozen v1.1; a new path needs an ADR and {SNAPSHOT})"
        for op in sorted(built - frozen_ops - pending)
    ]
    problems += [
        f"{op}: frozen in v1.1 but not built"
        for op in sorted(frozen_ops - built - {REPLACED[old] for old in pending})
    ]
    return problems


def main(argv: list[str]) -> int:
    if argv[:1] == ["--openapi"]:
        problems = check_openapi(Path(argv[1]) if argv[1:] else Path(__file__).parents[2])
        for p in problems:
            print(p)
        if problems:
            print(f"names: {len(problems)} API operation(s) differ from v1.1", file=sys.stderr)
            return 1
        print("names: every API operation is frozen")
        return 0
    main_dir = Path(argv[0]) if argv else main_folder()
    problems = check(main_dir)
    for p in problems:
        print(p)
    if problems:
        print(f"names: {len(problems)} name(s) not in names-frozen-v1.md", file=sys.stderr)
        return 1
    print("names: all table and command names are frozen")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
