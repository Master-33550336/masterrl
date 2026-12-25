# MasterRL dev tasks. Run `just` to list them.
# Toolchain steps skip with a message until that toolchain's manifest exists.

set shell := ["bash", "-euo", "pipefail", "-c"]

compose := "docker compose -f deploy/local/compose.yaml"

# Dev-only database from deploy/local/compose.yaml; override by exporting DATABASE_URL.
export DATABASE_URL := env("DATABASE_URL", "postgres://mrl:mrl-dev-only@127.0.0.1:55432/masterrl")

[private]
default:
    @just --list

# Format all code
fmt: (_cargo "fmt" "--all") (_pnpm "run" "--if-present" "format") (_uv "run" "ruff" "format" ".")

# Lint all code
lint: (_cargo "clippy" "--workspace" "--all-targets" "--" "-D" "warnings") (_pnpm "-r" "--if-present" "run" "lint") (_uv "run" "ruff" "check" ".") (_uv "run" "--locked" "pyright")

# Run unit tests
test: (_cargo "test" "--workspace") (_pnpm "-r" "--if-present" "run" "test") (_uv "run" "pytest")

# Run integration tests against DATABASE_URL (Rust: #[ignore]d tests, Python: -m integration)
test-integration: (_cargo "test" "--workspace" "--" "--ignored") (_pnpm "-r" "--if-present" "run" "test:integration")
    @if [ -f pyproject.toml ]; then uv run pytest -m integration || [ $? -eq 5 ]; else echo "skipped: uv not set up yet"; fi

# Check the selected machines and record one owner-run hardware session
[positional-arguments]
gpu-session *args:
    node tools/gpu-session/run.mjs "$@"

# Regenerate code: the guidance catalog, then every executable in tools/gen/
gen:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -f guidance/tools/build.py ]; then uv run --script guidance/tools/build.py; else echo "skipped: guidance not set up yet"; fi
    shopt -s nullglob
    ran=0
    for g in tools/gen/*; do
        if [ -f "$g" ] && [ -x "$g" ]; then echo "gen: $g"; "$g"; ran=1; fi
    done
    [ "$ran" = 1 ] || echo "skipped: no generators in tools/gen yet"

# Start Postgres, SeaweedFS (S3) and the OpenTelemetry collector; waits until healthy
dev:
    #!/usr/bin/env bash
    set -euo pipefail
    # One stack is shared by every worktree. Its config mounts resolve to the worktree that
    # started it, so `up` from another worktree would recreate containers mid-test: skip it
    # while all services run. Use `just dev-down` then `just dev` to apply compose changes.
    running=$({{compose}} ps --status running --services 2>/dev/null | wc -l | tr -d ' ')
    total=$({{compose}} config --services | wc -l | tr -d ' ')
    if [ "$running" -ge "$total" ]; then echo "local stack already running"; exit 0; fi
    {{compose}} up -d --build --wait

# Stop the local stack (data volumes are kept)
dev-down:
    {{compose}} down

# Run E2E-1 (M1 on real binaries, TRL on CPU); starts the local stack first
# (MRL_PREBUILT_BINS=1: use the binaries already in target/debug, as CI's build job leaves them)
e2e:
    just dev
    [ -n "${MRL_PREBUILT_BINS:-}" ] || cargo build --locked -p mrl-server -p mrl-agent -p mrl-cli -p mrl-invariants --bins
    uv run --locked python tools/fixtures/make_fixtures.py
    uv run --script tests/e2e/m1/e2e1.py

# Start a real solo core, a local CPU agent and the web app with a seeded demo project; prints the URL.
# No Docker: PostgreSQL from MRL_DEMO_PG (default you@127.0.0.1:5432), files in target/demo/.
# Starts from a clean `mrl_demo` database each time. MRL_PREBUILT_BINS=1 skips the build.
demo:
    #!/usr/bin/env bash
    set -euo pipefail
    just demo-stop >/dev/null
    [ -n "${MRL_PREBUILT_BINS:-}" ] || cargo build --locked -p mrl-server -p mrl-agent -p mrl-cli --bins
    uv run --locked python tools/fixtures/make_fixtures.py >/dev/null
    mkdir -p target
    nohup uv run --script tools/dev/demo.py > target/demo.log 2>&1 &
    echo "starting; progress in target/demo.log"
    until grep -q '^ready ' target/demo.log; do
        if ! kill -0 $! 2>/dev/null; then tail -40 target/demo.log; exit 1; fi
        sleep 2
    done
    echo "MasterRL demo: $(grep '^ready ' target/demo.log | cut -d' ' -f2)  (stop: just demo-stop)"

# Stop what `just demo` started
demo-stop:
    #!/usr/bin/env bash
    pid=$(cat target/demo/demo.pid 2>/dev/null) || { echo "no demo running"; exit 0; }
    # A stale pid (after a crash or reboot) may now be another program: only stop demo.py.
    ps -p "$pid" -o command= | grep -q tools/dev/demo.py || { rm -f target/demo/demo.pid; echo "no demo running"; exit 0; }
    kill "$pid" 2>/dev/null || { echo "no demo running"; exit 0; }
    while kill -0 "$pid" 2>/dev/null; do sleep 1; done
    echo "demo stopped"

# Fail on unfinished-work markers in tracked files
audit-placeholders:
    uv run --script tools/audit/placeholders.py

# Fail when a server module writes another module's table (Doc 13 R2)
audit-table-writes:
    uv run --script tools/audit/table_writes.py

# Fail when the core uses mrl-agent outside the ADR-041 list
audit-agent-uses:
    uv run --script tools/audit/agent_uses.py

# Fail when an API operation is not in names-frozen v1.1 (ADR-031)
audit-api-names:
    uv run --script tools/audit/names_check.py --openapi

# Fail if this branch edits paths outside a part, e.g. `just audit-ownership PART=P04 BASE=wave-00-done`
audit-ownership *ARGS:
    uv run --script tools/audit/ownership.py {{ARGS}}

# Check the guidance catalog
guidance-check:
    @if [ -f guidance/tools/build.py ]; then uv run --script guidance/tools/build.py --check; else echo "skipped: guidance not set up yet"; fi

# Check the scheduler, run and checkpoint invariants over DATABASE_URL (or MRL_DATABASE__URL)
invariants:
    @if [ -n "${MRL_PREBUILT_BINS:-}" ]; then target/debug/mrl-invariants; else cargo run -q -p mrl-invariants; fi

# Print the requirement -> tests report (needs the local registry; --ci prints milestone tests only)
traceability *ARGS:
    uv run --script tools/traceability/report.py {{ARGS}}

[private]
_cargo +args:
    @if [ -f Cargo.toml ]; then cargo {{args}}; else echo "skipped: cargo not set up yet"; fi

[private]
_pnpm +args:
    @if [ -f package.json ]; then pnpm {{args}}; else echo "skipped: pnpm not set up yet"; fi

[private]
_uv +args:
    @if [ -f pyproject.toml ]; then uv {{args}}; else echo "skipped: uv not set up yet"; fi
