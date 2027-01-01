#!/usr/bin/env bash
# Fetch depot_tools and a Chromium checkout pinned to thor/VERSION.
#
# T-1: never run on a Thor yet (written away from the hardware).
#
# Usage: thor/fetch.sh [DEST_DIR] [--no-history] [--tag TAG]
#   DEST_DIR     where to put depot_tools/ and chromium/ (default: ./thor/out)
#   --no-history shallow-ish fetch (much smaller; fine for building)
# Disk: about 35 GB with history, about 17 GB without. Time: 20–60 min
# depending on the link. Network: needs https access to chromium.googlesource.com
# and github.com.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
DEST="${1:-$HERE/out}"
shift || true
HISTORY=""
TAG=""
while [ $# -gt 0 ]; do
  case "$1" in
    --no-history) HISTORY="--no-history" ;;
    --tag) shift; TAG="$1" ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
TAG="${TAG:-$(grep -v '^#' "$HERE/VERSION" | tail -1)}"
mkdir -p "$DEST"
cd "$DEST"
if [ ! -d depot_tools ]; then
  git clone --depth=1 https://chromium.googlesource.com/chromium/tools/depot_tools.git
fi
export PATH="$DEST/depot_tools:$PATH"
if [ ! -d chromium ]; then
  mkdir chromium && cd chromium
  fetch $HISTORY --nohooks chromium
  cd ..
fi
cd chromium
git checkout -q "$TAG" 2>/dev/null || { echo "tag $TAG not found; falling back to origin/main" >&2; git checkout -q origin/main; }
gclient sync --nohooks --with_branch_heads --with_tags $HISTORY
gclient runhooks
echo "checked out $(git describe --tags 2>/dev/null || git rev-parse --short HEAD)"
df -h . | tail -1
