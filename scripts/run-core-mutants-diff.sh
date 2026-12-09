#!/usr/bin/env bash
set -euo pipefail

base_ref=${1:?"usage: run-core-mutants-diff.sh <base-ref>"}
diff_file=$(mktemp)
trap 'rm -f "$diff_file"' EXIT

git diff "$base_ref...HEAD" -- crates/meridian-core/src >"$diff_file"
if ! grep -q '^diff --git ' "$diff_file"; then
  echo "core mutation diff: no meridian-core production changes"
  exit 0
fi

cargo mutants -p meridian-core --in-diff "$diff_file" -j 2
