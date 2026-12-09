#!/usr/bin/env bash
# Build and sign the macOS Rua desktop app and write a DMG to the repository root.
#
# Usage:
#   scripts/build-desktop.sh [--arch arm64|x86_64] [--debug]
#                            [--print-signing-identity]
#
# --arch defaults to the host architecture. The signed application is packaged
# into Rua-<arch>.dmg (Rua-<arch>-debug.dmg with --debug) at the repository
# root. --print-signing-identity prints the selected development signing
# identity and its source, then exits without building.
#
# GitHub downloads use https://gh-proxy.com by default; set RUA_GITHUB_MIRROR
# to override it or to an empty value to use GitHub directly.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ARCH=""
DEBUG=0
PRINT_SIGNING_IDENTITY=0
LOCAL_SIGNING_IDENTITY="${RUA_DESKTOP_SIGNING_IDENTITY:-}"
LOCAL_KEYCHAIN="$HOME/Library/Keychains/rua-local-dev.keychain-db"
SIGNING_IDENTITIES=""
SIGNING_IDENTITY_SOURCE=""
GITHUB_MIRROR="${RUA_GITHUB_MIRROR-https://gh-proxy.com}"
SIGNING_IDENTITY_HINT="In SSH or other sessions without a GUI login, verify $LOCAL_KEYCHAIN exists and is unlockable (export RUA_DESKTOP_KEYCHAIN_PASSWORD if it is protected), or set RUA_DESKTOP_SIGNING_IDENTITY (see docs/release-signing.md)."

DMG_STAGE=""
cleanup() {
    if [[ -n "$DMG_STAGE" ]]; then
        rm -rf "$DMG_STAGE"
    fi
}
trap cleanup EXIT

log() { printf '[build-desktop] %s\n' "$*"; }
die() { printf '[build-desktop] ERROR: %s\n' "$*" >&2; exit 1; }
require_tool() { command -v "$1" >/dev/null 2>&1 || die "$1 not found"; }

usage() {
    awk 'NR > 1 && /^# ?/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch)
            ARCH="${2:?--arch requires a value}"
            shift 2
            ;;
        --debug)
            DEBUG=1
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
# makes an otherwise unattended build require manual input. The keychain is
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

if [[ -z "$ARCH" ]]; then
    ARCH="$(uname -m)"
fi
case "$ARCH" in
    arm64) TARGET="aarch64-apple-darwin" ;;
    x86_64) TARGET="x86_64-apple-darwin" ;;
    *) die "unsupported architecture: ${ARCH:-unknown} (expected arm64 or x86_64)" ;;
esac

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
require_tool rustc
require_tool codesign
require_tool ditto
require_tool hdiutil

sanitize_invoker_environment() {
    [[ -n "${CODEX_CI:-}" ]] || return 0

    while IFS= read -r name; do
        unset "$name"
    done < <(compgen -v CODEX_)
    unset NO_COLOR
}

prepare_debug_bundle() {
    local runtime_source="$REPO_ROOT/target/$TARGET/debug/rua"

    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" -p rua-cli --target "$TARGET"
    python3 "$REPO_ROOT/scripts/with-console-build-lock.py" bash -eu -c '
        cd "$1"
        [[ -x node_modules/.bin/tauri ]] || npm ci
        npm run build
        npm run build:desktop-bootstrap
    ' console-build "$REPO_ROOT/console"

    [[ -x "$runtime_source" ]] || die "debug Runtime not found at $runtime_source"
    python3 "$REPO_ROOT/scripts/ci/stage-desktop-automation.py" "$TARGET" --profile dev --runtime "$runtime_source"
}

sanitize_invoker_environment

PROFILE="release"
TAURI_BUILD_ARGS=(build)
if [[ $DEBUG -eq 1 ]]; then
    PROFILE="debug"
    TAURI_BUILD_ARGS+=(--debug)
fi

APP_PATH="$REPO_ROOT/console/src-tauri/target/$TARGET/$PROFILE/bundle/macos/Rua.app"
GIT_SHA="$(git -C "$REPO_ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
log "git sha: $GIT_SHA"
log "arch: $ARCH"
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
# SSH sessions often omit the scoped keychain from the search list, so point
# codesign at it directly when the identity was resolved there.
CODESIGN_KEYCHAIN_ARGS=()
if [[ "$SIGNING_IDENTITY_SOURCE" == "local-keychain" && -f "$LOCAL_KEYCHAIN" ]]; then
    CODESIGN_KEYCHAIN_ARGS=(--keychain "$LOCAL_KEYCHAIN")
fi
log "signing and verifying with development identity ($LOCAL_SIGNING_IDENTITY) ..."
for component in rua agent-browser cua-driver; do
    codesign --force ${CODESIGN_KEYCHAIN_ARGS[@]+"${CODESIGN_KEYCHAIN_ARGS[@]}"} \
        --sign "$LOCAL_SIGNING_IDENTITY" "$APP_PATH/Contents/MacOS/$component"
done
codesign --force ${CODESIGN_KEYCHAIN_ARGS[@]+"${CODESIGN_KEYCHAIN_ARGS[@]}"} \
    --sign "$LOCAL_SIGNING_IDENTITY" "$APP_PATH"
codesign --verify --deep --strict \
    -R "=certificate leaf = H\"$LOCAL_SIGNING_IDENTITY\"" "$APP_PATH"
"$APP_PATH/Contents/MacOS/rua-desktop" --verify-desktop-bundle

DMG_NAME="Rua-$ARCH.dmg"
if [[ $DEBUG -eq 1 ]]; then
    DMG_NAME="Rua-$ARCH-debug.dmg"
fi
DMG_PATH="$REPO_ROOT/$DMG_NAME"

log "packaging $DMG_NAME ..."
DMG_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/rua-dmg.XXXXXX")"
ditto "$APP_PATH" "$DMG_STAGE/Rua.app"
ln -s /Applications "$DMG_STAGE/Applications"
rm -f "$DMG_PATH"
hdiutil create -quiet -volname Rua -srcfolder "$DMG_STAGE" -fs HFS+ -format UDZO -ov "$DMG_PATH" >/dev/null

log "DMG: $DMG_PATH"
