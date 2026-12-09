#!/usr/bin/env bash
# Build, sign, and launch the macOS Rua desktop app.
#
# Usage:
#   scripts/start-desktop.sh [--debug] [--rua-root DIR] [--install]
#                            [--install-dir DIR] [--no-open]
#                            [--print-signing-identity]
#
# By default the app is built under console/src-tauri/target and launched there.
# --install copies the signed app into /Applications; --install-dir DIR selects
# another destination. Both launch the installed copy unless --no-open is used.
# GitHub downloads use https://gh-proxy.com by default; set RUA_GITHUB_MIRROR
# to override it or to an empty value to use GitHub directly.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEBUG=0
RUA_ROOT_DIR=""
INSTALL_DIR=""
NO_OPEN=0
INSTALL_STAGE=""
INSTALL_BACKUP=""
INSTALL_DEST=""
LOCAL_SIGNING_IDENTITY="${RUA_DESKTOP_SIGNING_IDENTITY:-}"
LOCAL_KEYCHAIN="$HOME/Library/Keychains/rua-local-dev.keychain-db"
SIGNING_IDENTITIES=""
SIGNING_IDENTITY_SOURCE=""
PRINT_SIGNING_IDENTITY=0
GITHUB_MIRROR="${RUA_GITHUB_MIRROR-https://gh-proxy.com}"
SIGNING_IDENTITY_HINT="In SSH or other sessions without a GUI login, verify $LOCAL_KEYCHAIN exists and is unlockable (export RUA_DESKTOP_KEYCHAIN_PASSWORD if it is protected), or set RUA_DESKTOP_SIGNING_IDENTITY (see docs/release-signing.md)."

log() { printf '[start-desktop] %s\n' "$*"; }
die() { printf '[start-desktop] ERROR: %s\n' "$*" >&2; exit 1; }
require_tool() { command -v "$1" >/dev/null 2>&1 || die "$1 not found"; }

cleanup_install_state() {
    if [[ -n "$INSTALL_STAGE" ]]; then
        rm -rf "$INSTALL_STAGE"
    fi
    if [[ -n "$INSTALL_BACKUP" && -e "$INSTALL_BACKUP" && ! -e "$INSTALL_DEST" ]]; then
        mv "$INSTALL_BACKUP" "$INSTALL_DEST" || true
    fi
}
trap cleanup_install_state EXIT

usage() {
    awk 'NR > 1 && /^# ?/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug)
            DEBUG=1
            shift
            ;;
        --rua-root)
            RUA_ROOT_DIR="${2:?--rua-root requires a value}"
            shift 2
            ;;
        --install)
            INSTALL_DIR="${RUA_DESKTOP_INSTALL_DIR:-/Applications}"
            shift
            ;;
        --install-dir)
            INSTALL_DIR="${2:?--install-dir requires a value}"
            shift 2
            ;;
        --no-open)
            NO_OPEN=1
            shift
            ;;
        --print-signing-identity)
            PRINT_SIGNING_IDENTITY=1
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

[[ "$(uname -s)" == "Darwin" ]] || die "Desktop application builds are currently supported on macOS"

require_tool security

# The local-dev keychain is created with a CI-style auto-lock timeout. When it
# locks, the first codesign call stops for a Keychain password dialog, which
# makes an otherwise unattended install require manual input. The keychain is
# passwordless by setup convention; unlock it and disable auto-lock before
# signing. Set RUA_DESKTOP_KEYCHAIN_PASSWORD for a protected local-dev keychain.
#
# Run this before identity discovery: SSH sessions often do not include the
# local-dev keychain in the default search list, so the scoped keychain is
# queried first and the default list remains a fallback for GUI sessions.
prepare_local_signing_keychain() {
    local keychain="" password="${RUA_DESKTOP_KEYCHAIN_PASSWORD-}"
    if [[ -f "$LOCAL_KEYCHAIN" ]]; then
        keychain="$(security find-certificate -a -Z "$LOCAL_KEYCHAIN" 2>/dev/null |
            awk -v fp="$LOCAL_SIGNING_IDENTITY" '
                /^SHA-1 hash: / { found = (fp == "" || $3 == fp) }
                found && /^keychain: "/ {
                    sub(/^keychain: "/, "")
                    sub(/"$/, "")
                    print
                    exit
                }
            ')"
    fi
    if [[ -z "$keychain" ]]; then
        keychain="$(security find-certificate -a -Z 2>/dev/null |
            awk -v fp="$LOCAL_SIGNING_IDENTITY" '
                /^SHA-1 hash: / { found = ($3 == fp) }
                found && /^keychain: "/ {
                    sub(/^keychain: "/, "")
                    sub(/"$/, "")
                    print
                    exit
                }
            ')"
    fi
    [[ -n "$keychain" && -f "$keychain" ]] || return 0
    [[ "$(basename "$keychain")" == "rua-local-dev.keychain-db" ]] || return 0

    security unlock-keychain -p "$password" "$keychain" >/dev/null 2>&1 || return 0
    security set-keychain-settings "$keychain" >/dev/null 2>&1 || true
    if ! security dump-keychain -a "$keychain" 2>/dev/null | grep -Fq 'codesign:'; then
        security set-key-partition-list \
            -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" \
            >/dev/null 2>&1 || true
    fi
}
prepare_local_signing_keychain

discover_signing_identity() {
    local scoped_output identity
    if [[ -f "$LOCAL_KEYCHAIN" ]]; then
        scoped_output="$(security find-identity -v -p codesigning "$LOCAL_KEYCHAIN" 2>/dev/null || true)"
        if [[ -n "$LOCAL_SIGNING_IDENTITY" ]]; then
            if printf '%s\n' "$scoped_output" | grep -Fq " $LOCAL_SIGNING_IDENTITY "; then
                SIGNING_IDENTITIES="$scoped_output"
                SIGNING_IDENTITY_SOURCE="local-keychain"
                return 0
            fi
        else
            identity="$(printf '%s\n' "$scoped_output" | awk '$3 == "\"local-dev\"" { print $2 }')"
            if [[ "$identity" =~ ^[[:xdigit:]]{40}$ ]]; then
                LOCAL_SIGNING_IDENTITY="$identity"
                SIGNING_IDENTITIES="$scoped_output"
                SIGNING_IDENTITY_SOURCE="local-keychain"
                return 0
            fi
        fi
    fi

    SIGNING_IDENTITIES="$(security find-identity -v -p codesigning)" ||
        die "development signing identity lookup failed"
    if [[ -z "$LOCAL_SIGNING_IDENTITY" ]]; then
        LOCAL_SIGNING_IDENTITY="$(printf '%s\n' "$SIGNING_IDENTITIES" | awk '$3 == "\"local-dev\"" { print $2 }')"
        [[ "$LOCAL_SIGNING_IDENTITY" =~ ^[[:xdigit:]]{40}$ ]] ||
            die "development signing identity requires exactly one valid local-dev certificate in $LOCAL_KEYCHAIN or the default keychain search list; set RUA_DESKTOP_SIGNING_IDENTITY to select another certificate. $SIGNING_IDENTITY_HINT"
    fi
    printf '%s\n' "$SIGNING_IDENTITIES" | grep -Fq " $LOCAL_SIGNING_IDENTITY " ||
        die "development signing identity $LOCAL_SIGNING_IDENTITY is unavailable in $LOCAL_KEYCHAIN or the default keychain search list; $SIGNING_IDENTITY_HINT"
    SIGNING_IDENTITY_SOURCE="default-search-list"
}
discover_signing_identity

if [[ $PRINT_SIGNING_IDENTITY -eq 1 ]]; then
    printf '%s %s\n' "$LOCAL_SIGNING_IDENTITY" "$SIGNING_IDENTITY_SOURCE"
    exit 0
fi

if [[ -n "$GITHUB_MIRROR" ]]; then
    GITHUB_MIRROR="${GITHUB_MIRROR%/}"
    export RUA_GITHUB_MIRROR="$GITHUB_MIRROR"
    export CARGO_NET_GIT_FETCH_WITH_CLI=true
    export GIT_CONFIG_COUNT=1
    export GIT_CONFIG_KEY_0="url.$GITHUB_MIRROR/https://github.com/trycua/cua.insteadOf"
    export GIT_CONFIG_VALUE_0="https://github.com/trycua/cua"
    log "github mirror: $GITHUB_MIRROR"
fi

require_tool cargo
require_tool npm
require_tool pgrep
require_tool rustc
require_tool open
require_tool codesign
require_tool ditto

prepare_debug_bundle() {
    local bin_dir="$REPO_ROOT/console/src-tauri/binaries"
    local runtime_source="$REPO_ROOT/target/debug/rua"
    local runtime_dest="$bin_dir/rua-$TARGET"

    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" -p rua-cli
    python3 "$REPO_ROOT/scripts/with-console-build-lock.py" bash -eu -c '
        cd "$1"
        [[ -x node_modules/.bin/tauri ]] || npm ci
        npm run build
        npm run build:desktop-bootstrap
    ' console-build "$REPO_ROOT/console"

    [[ -x "$runtime_source" ]] || die "debug Runtime not found at $runtime_source"
    python3 "$REPO_ROOT/scripts/ci/stage-desktop-automation.py" "$TARGET" --profile dev --runtime "$runtime_source"
}

sanitize_invoker_environment() {
    [[ -n "${CODEX_CI:-}" ]] || return 0

    while IFS= read -r name; do
        unset "$name"
    done < <(compgen -v CODEX_)
    unset NO_COLOR
}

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
    local app_name="$3"
    local dest_app="$install_dir/$app_name"
    local stage backup=""

    [[ -d "$source_app" ]] || die "built application not found at $source_app"
    [[ -w "$install_dir" ]] || die "install directory is not writable: $install_dir (use --install-dir \"$HOME/Applications\")"

    stage="$(mktemp -d "$install_dir/.rua-desktop-install.XXXXXX")" ||
        die "cannot create staging directory under $install_dir"
    INSTALL_STAGE="$stage"
    if ! ditto "$source_app" "$stage/$app_name"; then
        rm -rf "$stage"
        die "failed to stage $app_name under $install_dir"
    fi

    if ! codesign --verify --deep --strict \
        -R "=certificate leaf = H\"$LOCAL_SIGNING_IDENTITY\"" "$stage/$app_name"; then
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

sanitize_invoker_environment

if [[ -n "$RUA_ROOT_DIR" ]]; then
    log "rua_root: $RUA_ROOT_DIR"
else
    log "rua_root: Desktop preference or ~/.rua"
fi

TARGET="$(rustc -vV | sed -n 's/^host: //p')"
case "$TARGET" in
    aarch64-apple-darwin|x86_64-apple-darwin) ;;
    *) die "unsupported macOS Rust host target: ${TARGET:-unknown}" ;;
esac

if [[ -n "$INSTALL_DIR" ]]; then
    mkdir -p "$INSTALL_DIR" || die "cannot create install directory: $INSTALL_DIR"
    INSTALL_DIR="$(cd "$INSTALL_DIR" && pwd)"
fi

PROFILE="release"
TAURI_BUILD_ARGS=(build)
if [[ $DEBUG -eq 1 ]]; then
    PROFILE="debug"
    TAURI_BUILD_ARGS+=(--debug)
fi

APP_PATH="$REPO_ROOT/console/src-tauri/target/$TARGET/$PROFILE/bundle/macos/Rua.app"
GIT_SHA="$(git -C "$REPO_ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
log "git sha: $GIT_SHA"
log "target: $TARGET"
log "profile: $PROFILE"
log "building Runtime, Console, and Rua.app ..."

if [[ $DEBUG -eq 1 ]]; then
    prepare_debug_bundle
else
    bash "$REPO_ROOT/scripts/ci/prepare-desktop-bundle.sh" "$TARGET"
fi
python3 "$REPO_ROOT/scripts/with-console-build-lock.py" bash -eu -c '
    cd "$1"
    shift
    exec ./node_modules/.bin/tauri "$@"
' desktop-bundle "$REPO_ROOT/console" "${TAURI_BUILD_ARGS[@]}" \
    --ci \
    --target "$TARGET" \
    --bundles app \
    --no-sign \
    --config src-tauri/tauri.macos.conf.json \
    --config '{"build":{"beforeBuildCommand":null},"bundle":{"createUpdaterArtifacts":false}}'

[[ -d "$APP_PATH" ]] || die "built application not found at $APP_PATH"

# Sign inside out with the selected development identity; production signing stays in CI.
log "signing and verifying with development identity ($LOCAL_SIGNING_IDENTITY) ..."
for component in rua agent-browser cua-driver; do
    codesign --force --sign "$LOCAL_SIGNING_IDENTITY" "$APP_PATH/Contents/MacOS/$component"
done
codesign --force --sign "$LOCAL_SIGNING_IDENTITY" "$APP_PATH"
codesign --verify --deep --strict \
    -R "=certificate leaf = H\"$LOCAL_SIGNING_IDENTITY\"" "$APP_PATH"
"$APP_PATH/Contents/MacOS/rua-desktop" --verify-desktop-bundle

if [[ -n "$INSTALL_DIR" ]]; then
    APP_NAME="$(basename "$APP_PATH")"
    install_app "$APP_PATH" "$INSTALL_DIR" "$APP_NAME"
    APP_PATH="$INSTALL_DIR/$APP_NAME"
else
    quit_existing_shell
fi

if [[ $NO_OPEN -eq 1 ]]; then
    log "not opening $APP_PATH (--no-open)"
    exit 0
fi

log "opening $APP_PATH"
if [[ -n "$RUA_ROOT_DIR" ]]; then
    open -F --env "RUA_DESKTOP_ROOT=$RUA_ROOT_DIR" "$APP_PATH"
else
    open -F "$APP_PATH"
fi
