#!/usr/bin/env bash
# Checks changes.sh on throwaway merge commits: bash .github/actions/changes/test_changes.sh
set -euo pipefail
script="$(cd "$(dirname "$0")" && pwd)/changes.sh"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q -b base
git -c user.name=t -c user.email=t@t commit -q --allow-empty -m base

# expect <files...> -- <expected output on one line>
expect() {
  local files=() want
  while [ "$1" != -- ]; do files+=("$1"); shift; done
  want=$2
  git checkout -q -B pr base
  for f in "${files[@]}"; do mkdir -p "$(dirname "$f")" && echo x >"$f" && git add "$f"; done
  git -c user.name=t -c user.email=t@t commit -q -m pr
  git checkout -q --detach base
  git -c user.name=t -c user.email=t@t merge -q --no-ff -m merge pr
  got=$(EVENT=pull_request "$script" | tr '\n' ' ')
  if [ "$got" != "$want " ]; then
    echo "FAIL ${files[*]}: got '$got', want '$want'"
    exit 1
  fi
}

expect docs/a.md README.md -- 'rust=false python=false web=false any=false'
expect crates/mrl-server/src/x.rs -- 'rust=true python=false web=false any=true'
expect python/mrl-runtime/x.py docs/b.md -- 'rust=true python=true web=false any=true'
expect apps/web/src/x.ts -- 'rust=false python=false web=true any=true'
expect crates/mrl-server/src/modules/evals/spec.rs -- 'rust=true python=true web=false any=true'
expect crates/mrl-server/engines/first_party/trl.json -- 'rust=true python=true web=false any=true'
expect crates/mrl-agent/src/serving/inference.py -- 'rust=true python=true web=false any=true'
expect support-matrix.yaml -- 'rust=true python=true web=true any=true'
expect examples/guided/x.json -- 'rust=true python=true web=true any=true'
expect images/llama-cpp/service.py -- 'rust=true python=true web=false any=true'
expect crates/mrl-domain/src/x.rs -- 'rust=true python=true web=true any=true'
expect .github/workflows/x.yml -- 'rust=true python=true web=true any=true'
expect guidance/x.md -- 'rust=true python=true web=true any=true'
expect something-new.txt -- 'rust=true python=true web=true any=true'
# Not a pull request, or not a merge commit: everything runs.
[ "$(EVENT=push "$script" | tr '\n' ' ')" = 'rust=true python=true web=true any=true ' ]
git checkout -q base
[ "$(EVENT=pull_request "$script" | tr '\n' ' ')" = 'rust=true python=true web=true any=true ' ]
echo "changes.sh: ok"
