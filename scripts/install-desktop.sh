#!/usr/bin/env bash
# Build, sign, install, and launch the macOS Rua desktop app.
#
# Usage:
#   scripts/install-desktop.sh [--arch arm64|x86_64] [--dest DIR] [--debug]
#                              [--no-launch]
#
# The signed app is built by scripts/build-desktop.sh, then atomically installed
# as DIR/Rua.app (default /Applications) and launched unless --no-launch is
# given. --arch defaults to the host architecture.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ARCH=""
DEBUG=0
LAUNCH=1
DEST="${RUA_DESKTOP_INSTALL_DIR:-/Applications}"
INSTALL_STAGE=""
INSTALL_BACKUP=""
INSTALL_DEST=""

log() { printf '[install-desktop] %s\n' "$*"; }
die() { printf '[install-desktop] ERROR: %s\n' "$*" >&2; exit 1; }
require_tool() { command -v "$1" >/dev/null 2>&1 || die "$1 not found"; }

usage() {
    awk 'NR > 1 && /^# ?/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
}

cleanup_install_state() {
    if [[ -n "$INSTALL_STAGE" ]]; then
        rm -rf "$INSTALL_STAGE"
    fi
    if [[ -n "$INSTALL_BACKUP" && -e "$INSTALL_BACKUP" && ! -e "$INSTALL_DEST" ]]; then
        mv "$INSTALL_BACKUP" "$INSTALL_DEST" || true
    fi
}
trap cleanup_install_state EXIT

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch)
            ARCH="${2:?--arch requires a value}"
            shift 2
            ;;
        --dest)
            DEST="${2:?--dest requires a value}"
            shift 2
            ;;
        --debug)
            DEBUG=1
            shift
            ;;
        --no-launch)
            LAUNCH=0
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

[[ "$(uname -s)" == "Darwin" ]] || die "Desktop application installs are currently supported on macOS"

require_tool ditto
require_tool codesign
require_tool pgrep
require_tool open

ARCH="${ARCH:-$(uname -m)}"
BUILD_ARGS=(--arch "$ARCH")
if [[ $DEBUG -eq 1 ]]; then
    BUILD_ARGS+=(--debug)
fi

log "building with scripts/build-desktop.sh ${BUILD_ARGS[*]}"
bash "$REPO_ROOT/scripts/build-desktop.sh" "${BUILD_ARGS[@]}"

case "$ARCH" in
    arm64) TARGET="aarch64-apple-darwin" ;;
    x86_64) TARGET="x86_64-apple-darwin" ;;
    *) die "unsupported architecture: $ARCH (expected arm64 or x86_64)" ;;
esac
PROFILE="release"
[[ $DEBUG -eq 1 ]] && PROFILE="debug"
SOURCE_APP="$REPO_ROOT/console/src-tauri/target/$TARGET/$PROFILE/bundle/macos/Rua.app"

running_shell_pids() {
    pgrep -x rua-desktop 2>/dev/null || true
}

shell_executable() {
    local pid="$1"
    if command -v lsof >/dev/null 2>&1; then
        lsof -a -p "$pid" -d txt -Fn 2>/dev/null |
            sed -n 's/^n//p' |
            head -n 1
    fi
}

quit_existing_shell() {
    local pids pid executable
    pids="$(running_shell_pids)"
    [[ -n "$pids" ]] || return 0

    log "asking the running Rua Desktop Shell to quit ..."
    for pid in $pids; do
        executable="$(shell_executable "$pid")"
        if [[ -n "$executable" && -x "$executable" ]]; then
            "$executable" --quit >/dev/null 2>&1 || true
            break
        fi
    done

    for _ in {1..80}; do
        [[ -z "$(running_shell_pids)" ]] && return 0
        sleep 0.25
    done
    die "Rua Desktop is still running; quit it manually and retry"
}

install_app() {
    local source_app="$1"
    local install_dir="$2"
    local app_name
    local dest_app
    local stage backup=""

    app_name="$(basename "$source_app")"
    dest_app="$install_dir/$app_name"

    [[ -d "$source_app" ]] || die "built application not found at $source_app"
    [[ -w "$install_dir" ]] || die "install directory is not writable: $install_dir (use --dest \"$HOME/Applications\")"

    stage="$(mktemp -d "$install_dir/.rua-desktop-install.XXXXXX")" ||
        die "cannot create staging directory under $install_dir"
    INSTALL_STAGE="$stage"
    if ! ditto "$source_app" "$stage/$app_name"; then
        rm -rf "$stage"
        die "failed to stage $app_name under $install_dir"
    fi

    if ! codesign --verify --deep --strict "$stage/$app_name"; then
        rm -rf "$stage"
        die "staged application signature verification failed"
    fi
    if ! "$stage/$app_name/Contents/MacOS/rua-desktop" --verify-desktop-bundle; then
        rm -rf "$stage"
        die "staged application bundle verification failed"
    fi

    quit_existing_shell

    if [[ -e "$dest_app" ]]; then
        backup="$install_dir/.$app_name.backup.$$"
        INSTALL_BACKUP="$backup"
        INSTALL_DEST="$dest_app"
        rm -rf "$backup"
        if ! mv "$dest_app" "$backup"; then
            rm -rf "$stage"
            die "failed to move existing $dest_app aside"
        fi
    fi

    if ! mv "$stage/$app_name" "$dest_app"; then
        if [[ -n "$backup" ]]; then
            mv "$backup" "$dest_app" || true
        fi
        rm -rf "$stage"
        die "failed to install $dest_app"
    fi

    command -v sync >/dev/null 2>&1 && sync || true
    if [[ -n "$backup" ]]; then
        rm -rf "$backup" || true
    fi
    rm -rf "$stage"
    INSTALL_STAGE=""
    INSTALL_BACKUP=""
    INSTALL_DEST=""
    log "installed $dest_app"
}

mkdir -p "$DEST" || die "cannot create install directory: $DEST"
DEST="$(cd "$DEST" && pwd)"

install_app "$SOURCE_APP" "$DEST"

INSTALLED_APP="$DEST/Rua.app"
if [[ $LAUNCH -eq 0 ]]; then
    log "not launching $INSTALLED_APP (--no-launch)"
    exit 0
fi

log "opening $INSTALLED_APP"
open -F "$INSTALLED_APP"
