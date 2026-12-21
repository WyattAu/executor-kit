#!/usr/bin/env bash
# wasm-sweep.sh: classify and check estate repos for wasm.
#
#   wasm-sweep.sh <repo-dir> [<repo-dir> ...]   # lint locally, build on hosting01
#   wasm-sweep.sh --local <repo-dir> ...        # build here instead (slow)
#
# Per repo: runs the wasm-hostile dependency lint, then `cargo check
# --target wasm32-unknown-unknown` (offloaded to hosting01 by default,
# prepending `rustup target add` so the pinned toolchain drift heals).
set -uo pipefail

LINT="$(dirname "$0")/wasm-dep-lint.py"
OFFLOAD="$HOME/.local/bin/offload-build.sh"
LOCAL=0
if [ "${1:-}" = "--local" ]; then
  LOCAL=1
  shift
fi

for repo in "$@"; do
  name=$(basename "$repo")
  printf '== %s\n' "$name"
  python3 "$LINT" "$repo" 2>/dev/null | tail -2
  if [ "$LOCAL" = 1 ]; then
    (cd "$repo" && cargo check --target wasm32-unknown-unknown -q)
    printf '   build exit: %s\n' "$?"
  else
    "$OFFLOAD" "$repo" \
      "rustup target add wasm32-unknown-unknown >/dev/null 2>&1; cargo check --target wasm32-unknown-unknown" \
      | grep -E 'offloading|started' | head -1
    printf '   queued on hosting01 (EXIT=n in /root/src/%s/offload.log)\n' "$name"
  fi
done
