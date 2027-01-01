#!/usr/bin/env bash
# The benchmark harness. T-6: never run on a Thor yet.
# Records the environment, then measures three things on a list of URLs:
#   load   page load time through the DevTools Protocol (ms)
#   room   room size against raw accessibility JSON (si-browser bench)
#   suite  the live protocol tests and the conformance checks
# Usage: thor/bench.sh [OUT_DIR] [--url URL]... [--recordings DIR] [--json FILE]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
OUT="${1:-$HERE/out}"
shift || true
URLS=(); REC=""; JSONF=""
while [ $# -gt 0 ]; do
  case "$1" in
    --url) shift; URLS+=("$1") ;;
    --recordings) shift; REC="$1" ;;
    --json) shift; JSONF="$1" ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
REC="${REC:-$HERE/bench/recordings}"
BIN="$ROOT/target/release/si-browser"
export SI_CHROME="${SI_CHROME:-$OUT/chromium/out/thor/headless_shell}"
[ -x "$SI_CHROME" ] || { echo "no browser at $SI_CHROME" >&2; exit 1; }
mkdir -p "$REC"
ENV_JSON=$("$SI_CHROME" --version 2>/dev/null | head -1 | sed 's/^/{"browser": "/; s/$/"}/')
MODEL=$(tr -d '\0' </proc/device-tree/model 2>/dev/null || uname -m)
POWER=$(cat /sys/class/power_supply/*/power_supply 2>/dev/null | head -1 || true)
if [ ${#URLS[@]} -gt 0 ]; then
  "$BIN" record "$REC" "${URLS[@]}" >/dev/null
fi
echo "{"
echo "  \"environment\": { \"model\": \"$MODEL\", \"power\": \"${POWER:-n/a}\", $ENV_JSON },"
echo "  \"rooms\":"
"$BIN" bench --recordings "$REC" --json | sed 's/^/    /'
echo "}"
