#!/bin/bash
# Usage: pass a trusted old bundle and a newly signed local build. No launch/quit or download.
set -euo pipefail
old="${1:?old app}" new="${2:?new app}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export AIUSAGE_TEST_MODE=1 AIUSAGE_NO_OPEN=1 AIUSAGE_NO_QUIT=1 AIUSAGE_INSTALL_DIR="$tmp/apps"
export AIUSAGE_PROCESS_NAME=ai_usage_test_unused HOME="$tmp" TMPDIR="$tmp"
dest="$AIUSAGE_INSTALL_DIR/AI Usage.app"
mkdir -p "$AIUSAGE_INSTALL_DIR"
ditto "$old" "$dest"
for candidate in "$new" "$old"; do
    codesign --verify --strict "$candidate"
    ditto -c -k --keepParent --norsrc "$candidate" "$tmp/release.zip"
    export AIUSAGE_ZIP_URL="file://$tmp/release.zip"
    AIUSAGE_SHA256="$(shasum -a 256 "$tmp/release.zip" | awk '{print $1}')"
    export AIUSAGE_SHA256
    /bin/bash "$dest/Contents/Resources/install.sh"
    cmp "$candidate/Contents/MacOS/AIUsage" "$dest/Contents/MacOS/AIUsage"
    codesign --verify --strict "$dest"
    rm "$tmp/release.zip"
done
