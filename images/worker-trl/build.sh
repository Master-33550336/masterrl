#!/usr/bin/env bash
# Build the worker-trl image and check it, from the repo root (release.yml runs this).
# Usage: images/worker-trl/build.sh <cpu|gpu> <tag>
set -euo pipefail
variant=$1 tag=$2
docker build -f images/worker-trl/Dockerfile --build-arg "VARIANT=$variant" -t "$tag" .
# Runs as non-root.
test "$(docker run --rm --entrypoint id "$tag" -u)" = 10001
# The agent supplies the command and flags after the image name. A missing nonce exits with 2
# after parsing; the message proves the full command parsed.
set +e
output=$(docker run --rm --network none "$tag" \
  mrl-worker --engine trl --socket /tmp/worker.sock --attempt-id att_image 2>&1)
code=$?
set -e
test "$code" = 2
printf '%s\n' "$output" | grep -F 'MRL_WORKER_NONCE is not set'
