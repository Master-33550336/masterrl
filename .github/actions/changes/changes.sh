#!/usr/bin/env bash
# Prints rust=, python=, web= and any= (true/false) for the files a pull request changes.
# Conservative: a path not listed below is shared and runs everything.
set -uo pipefail

everything() {
  printf '%s=true\n' rust python web any
  exit 0
}

[ "${EVENT:-}" = pull_request ] || everything
# A pull_request checkout is the merge commit: parent 1 is the base, so HEAD^1..HEAD is the PR.
git rev-parse -q --verify 'HEAD^2' >/dev/null || everything
files=$(git diff --no-renames --name-only 'HEAD^1' HEAD) || everything

rust=false python=false web=false any=false
while IFS= read -r f; do
  [ -n "$f" ] || continue
  case "$f" in
    docs/* | LICENSE | .github/ISSUE_TEMPLATE/* | .github/pull_request_template.md | .github/CODEOWNERS) continue ;;
    */*) ;;
    *.md) continue ;; # top-level README, CONTRIBUTING, ...
  esac
  any=true
  case "$f" in
    # Shared by every suite.
    crates/mrl-domain/* | tools/fixtures/* | tools/gen/*) everything ;;
    crates/* | tools/invariants/* | deny.toml) rust=true ;;
    # The agent embeds python/ (crates/mrl-agent/build.rs) and the stack runs Python tasks.
    python/* | tools/* | examples/* | images/* | ruff.toml | pyrightconfig.json | support-matrix.yaml)
      python=true
      rust=true
      ;;
    apps/* | packages/* | site/* | eslint.config.js) web=true ;;
    # Cargo.*, proto, schemas, openapi, guidance, tests, deploy, .github, justfile, package and
    # lock files, and anything new.
    *) everything ;;
  esac
done <<<"$files"
printf 'rust=%s\npython=%s\nweb=%s\nany=%s\n' "$rust" "$python" "$web" "$any"
