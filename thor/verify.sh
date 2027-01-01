#!/usr/bin/env bash
# After a build: does it run, does it speak the protocol the tests
# replay, do the rooms come out the same? T-1: never run on a Thor yet.
# Usage: thor/verify.sh [OUT_DIR] [--target headless_shell|chrome]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
OUT="${1:-$HERE/out}"
shift || true
TARGET="headless_shell"
while [ $# -gt 0 ]; do case "$1" in --target) shift; TARGET="$1";; *) exit 2;; esac; shift; done
export SI_CHROME="$OUT/chromium/out/thor/$TARGET"
[ -x "$SI_CHROME" ] || { echo "no $SI_CHROME" >&2; exit 1; }
cd "$ROOT"
echo "browser: $("$SI_CHROME" --version)"
echo "== live protocol tests"; cargo test -p si-cdp --test live
echo "== live rooms match the recordings"; cargo run -q -p si-cdp --example record -- /tmp/si-verify fixtures/pages/signin.html >/dev/null && cmp <(python3 -c "import json;d=json.load(open('/tmp/si-verify/signin.json'));print(len(d['ax'][0]['nodes']))") <(echo 107) && echo "signin: 107 nodes, as recorded"
echo "== conformance"; cargo run -q -p si-cli -- conformance
echo "== rooms"; cargo run -q -p si-cli -- room --url https://example.org/ | head -5
