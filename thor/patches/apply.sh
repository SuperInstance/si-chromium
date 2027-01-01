#!/usr/bin/env bash
# Loop A with zero or more patches: check out the pin, apply the series,
# report what applied and what conflicted. T-1: never run on a Thor yet.
# Usage: thor/patches/apply.sh [OUT_DIR]
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
OUT="${1:-$HERE/../out}"
cd "$OUT/chromium" || { echo "no checkout at $OUT/chromium" >&2; exit 1; }
PIN="$(grep -v '^#' "$HERE/../VERSION" | tail -1)"
git checkout -q "$PIN" 2>/dev/null || git checkout -q origin/main
git branch -f si-chromium HEAD
git checkout -q si-chromium
applied=0; failed=0
while read -r patch; do
  case "$patch" in ''|\#*) continue ;; esac
  [ -f "$HERE/$patch" ] || { echo "missing $patch" >&2; failed=$((failed+1)); continue; }
  contract="${patch%.patch}.CONTRACT.md"
  if [ ! -f "$HERE/$contract" ]; then echo "no contract for $patch; not applied" >&2; failed=$((failed+1)); continue; fi
  if git apply --3way "$HERE/$patch" 2>/dev/null; then
    applied=$((applied+1)); echo "applied $patch"
  else
    failed=$((failed+1)); echo "CONFLICT $patch"; git checkout -q -- . ; git clean -fdq
  fi
done < "$HERE/series"
echo "$applied applied, $failed failed on $(git describe --tags --always)"
[ "$failed" -eq 0 ]
