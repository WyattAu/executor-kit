#!/usr/bin/env bash
# Canonical release helper for executor-kit (CI mirrors this script).
#
# Usage:
#   scripts/publish.sh            # dry-run: verify every crate packages
#   scripts/publish.sh --execute  # publish in dependency order (needs a token)
#
# Order is dependency order: exec-macros, exec-core, exec-tls, exec-driver,
# exec-compat. Each publish sleeps for index propagation before the next.
set -euo pipefail

MODE="${1:-dry-run}"
CRATES=(exec-macros exec-core exec-tls exec-ops exec-driver exec-compat)

if [[ "$MODE" != "--execute" ]]; then
  for c in "${CRATES[@]}"; do
    echo "== dry-run: $c"
    cargo publish -p "$c" --dry-run --allow-dirty
  done
  exit 0
fi

for c in "${CRATES[@]}"; do
  echo "== publish: $c"
  cargo publish -p "$c"
  sleep 30
done
