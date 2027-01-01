#!/usr/bin/env bash
# Build Chromium for the Thor. T-1: never run on a Thor yet.
#
# Usage: thor/build.sh [OUT_DIR] [--target headless_shell|chrome|content_shell] [--jobs N]
# Expect: headless_shell 2–4 h, chrome 4–8 h on all 14 cores (my estimate;
# measure and write the real numbers into thor/TIMES.md). Disk: 30–60 GB
# for headless_shell, 80–120 GB for chrome, on top of the checkout.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
OUT="${1:-$HERE/out}"
shift || true
TARGET="headless_shell"
JOBS="$(nproc)"
while [ $# -gt 0 ]; do
  case "$1" in
    --target) shift; TARGET="$1" ;;
    --jobs) shift; JOBS="$1" ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
export PATH="$OUT/depot_tools:$PATH"
cd "$OUT/chromium"
mkdir -p "out/thor"
cp "$HERE/args.gn" out/thor/args.gn
echo " Generating with $(grep -c . out/thor/args.gn) args"
gn gen out/thor
START=$(date +%s)
echo " Building $TARGET with $JOBS jobs; started $(date -Is)"
autoninja -j"$JOBS" "$TARGET"
END=$(date +%s)
BIN=out/thor/$TARGET
[ -x "$BIN" ] || BIN=out/thor/chrome
echo " Built $TARGET in $(( (END-START)/60 )) min"
"$BIN" --version
df -h . | tail -1
cat >> "$HERE/TIMES.md" <<EOM
| $(date -Is) | $TARGET | $(( (END-START)/60 )) min | $JOBS jobs | $(uname -m) | $( . /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-?}" ) |
EOM
