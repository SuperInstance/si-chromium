#!/usr/bin/env bash
# Run the built browser on a Jetson with the flags the graphics stack
# needs, then point si-browser at it. T-4: the flags are the ones the
# Jetson Chromium community reports; none has been tried on your Thor.
#
# Usage: thor/launch.sh [OUT_DIR] [--target headless_shell|chrome] [-- si-browser arguments]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
OUT="${1:-$HERE/out}"
shift || true
TARGET="headless_shell"
while [ $# -gt 0 ]; do
  case "$1" in
    --target) shift; TARGET="$1" ;;
    --) shift; break ;;
    *) break ;;
  esac
  shift
done
BIN="$OUT/chromium/out/thor/$TARGET"
[ -x "$BIN" ] || { echo "no $BIN; run thor/build.sh first" >&2; exit 1; }
PROFILE="$HERE/apparmor/si-chromium"
# On Ubuntu 24.04 (JetPack 6/7) AppArmor denies unprivileged user
# namespaces to binaries without a profile, which breaks Chrome's sandbox
# and pushes people to --no-sandbox. Do not use --no-sandbox: install the
# profile instead (needs sudo once).
if [ -f /etc/apparmor.d ] && command -v aa-status >/dev/null 2>&1 && ! sudo -n aa-status 2>/dev/null | grep -q si-chromium; then
  echo "note: install the sandbox profile once: sudo cp $PROFILE /etc/apparmor.d/ && sudo apparmor_parser -r /etc/apparmor.d/si-chromium" >&2
fi
# Graphics on Jetson: NVIDIA's EGL through ANGLE's GL backend. T-4.
export SI_CHROME="$BIN"
export SI_CHROME_ARGS="${SI_CHROME_ARGS:---use-gl=angle --use-angle=gl --ignore-gpu-blocklist --enable-gpu-rasterization --disable-dev-shm-usage --window-size=1280,800}"
exec "$ROOT/target/release/si-browser" "$@"
