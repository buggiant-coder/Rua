#!/usr/bin/env bash
# Build the arm64 Android APK and write it to the repository root as
# Rua-arm64.apk (Rua-arm64-debug.apk with --debug).
#
# Usage:
#   scripts/build-mobile.sh [--debug]
#
# Release is the default build type. The APK itself is produced by
# scripts/package-mobile-apk.sh, which only targets arm64-v8a.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD_TYPE=release
OUT_DIR=""

log() { printf '[build-mobile] %s\n' "$*"; }
die() { printf '[build-mobile] ERROR: %s\n' "$*" >&2; exit 1; }

usage() {
    awk 'NR > 1 && /^# ?/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
}

cleanup() {
    if [[ -n "$OUT_DIR" ]]; then
        rm -rf "$OUT_DIR"
    fi
}
trap cleanup EXIT

while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug)
            BUILD_TYPE=debug
            shift
            ;;
        --release)
            BUILD_TYPE=release
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1"
            ;;
    esac
done

OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/rua-mobile-apk.XXXXXX")"

log "build type: $BUILD_TYPE"
bash "$REPO_ROOT/scripts/package-mobile-apk.sh" "--$BUILD_TYPE" --out-dir "$OUT_DIR"

SOURCE_APK="$OUT_DIR/rua-$BUILD_TYPE-arm64-v8a.apk"
[[ -f "$SOURCE_APK" ]] || die "packaged APK not found at $SOURCE_APK"

APK_NAME="Rua-arm64.apk"
if [[ "$BUILD_TYPE" == debug ]]; then
    APK_NAME="Rua-arm64-debug.apk"
fi
APK_PATH="$REPO_ROOT/$APK_NAME"

python3 - "$SOURCE_APK" "$APK_PATH" <<'COPY'
import os, shutil, sys, tempfile
from pathlib import Path
source, target = map(Path, sys.argv[1:])
fd, temporary = tempfile.mkstemp(dir=target.parent)
try:
    with os.fdopen(fd, 'wb') as output, source.open('rb') as input:
        shutil.copyfileobj(input, output); output.flush(); os.fsync(output.fileno())
    os.replace(temporary, target)
    fd = os.open(target.parent, os.O_RDONLY)
    try: os.fsync(fd)
    finally: os.close(fd)
finally:
    if os.path.exists(temporary): os.unlink(temporary)
COPY

log "APK: $APK_PATH"
