#!/bin/sh
# Passes only when the code of <commit> (default HEAD) has a green CI run: the commit itself, or its
# parent when the commit only sets the version (root Cargo.toml and both workspaces' lockfiles).
# release.yml runs it before anything is built. Locally, before setting a version and tagging:
#   packaging/release-gate.sh --wait     # follows a CI run that is still going to its end first
# Needs git and an authenticated gh.
set -eu

wait=0
if [ "${1:-}" = --wait ]; then
  wait=1
  shift
fi
cd "$(dirname "$0")/.."
sha=$(git rev-parse --verify "${1:-HEAD}^{commit}")
repo=${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}

# The newest CI run of a commit as "<id> <status> <conclusion>"; empty when it has none.
ci_run() {
  gh api "repos/$repo/actions/workflows/ci.yml/runs?head_sha=$1&per_page=1" \
    --jq '.workflow_runs[0] | select(. != null) | "\(.id) \(.status) \(.conclusion)"'
}

green() {
  run=$(ci_run "$1")
  # A run appears a few seconds after the push.
  tries=0
  while [ "$wait" = 1 ] && [ -z "$run" ] && [ "$tries" -lt 12 ]; do
    sleep 5
    tries=$((tries + 1))
    run=$(ci_run "$1")
  done
  if [ -z "$run" ]; then
    echo "$1: no CI run" >&2
    return 1
  fi
  id=${run%% *}
  if [ "$wait" = 1 ] && [ "${run#* completed }" = "$run" ]; then
    echo "$1: waiting for CI run $id" >&2
    gh run watch "$id" --repo "$repo" --exit-status >/dev/null 2>&1 || true
    run=$(ci_run "$1")
  fi
  if [ "${run#* }" = "completed success" ]; then
    echo "$1: CI run $id passed"
    return 0
  fi
  echo "$1: CI run $id is ${run#* }" >&2
  return 1
}

if green "$sha"; then
  exit 0
fi
if parent=$(git rev-parse --verify -q "$sha^") \
  && [ -z "$(git diff --name-only "$parent" "$sha" -- . ':!Cargo.toml' ':!Cargo.lock' ':!crates/omp-deck-gpui/Cargo.lock')" ] \
  && ! git diff -U0 "$parent" "$sha" -- crates/omp-deck-gpui/Cargo.lock \
    | grep -E '^[-+][^-+]' | grep -Ev '^[-+]version = "[0-9]+\.[0-9]+\.[0-9]+"$' >/dev/null; then
  echo "$sha only sets the version: checking its parent" >&2
  if green "$parent"; then
    exit 0
  fi
fi
echo "release gate: CI has not passed for this code. Push it, let CI finish green, then set the version and tag." >&2
exit 1
