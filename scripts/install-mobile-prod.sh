#!/usr/bin/env bash
# Build a signed Android APK and install it on connected physical devices.
#
# Thin wrapper around scripts/package-mobile-apk.sh so the build/install entry
# point stays in one place.
#
# The APK is always packaged first; install targets are resolved afterwards, so
# a missing or ambiguous device never blocks a build.
#
# Usage: scripts/install-mobile-prod.sh [options] [-- package-mobile-apk args]
#   --debug | --release     APK build type (default: release).
#   -s, --serial SERIAL     Install target; repeatable. Verified after packaging.
#                           Defaults to the single connected device.
#   --install-all           Install on every connected device.
#   -h, --help              Show this help.
#
# Release builds read ~/.rua-release/android-signing.properties or the
# RUA_ANDROID_* environment overrides; they never fall back to the test key.
# The repository Gradle wrapper is used unless RUA_GRADLE overrides it.
# Requires JDK 17, Android SDK/NDK, Rust + cargo-ndk, Node/npm, Python 3 and
# patchelf. The underlying script installs missing helper tools (patchelf,
# cargo-ndk) with the host package manager / cargo unless RUA_AUTO_INSTALL_DEPS=0.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
PACKAGE_SCRIPT="$REPO_ROOT/scripts/package-mobile-apk.sh"

die() { printf '[install-mobile-prod] ERROR: %s\n' "$*" >&2; exit 1; }
log() { printf '[install-mobile-prod] %s\n' "$*"; }

usage() { awk 'NR > 1 && /^# ?/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

BUILD_TYPE=(--release)
SERIALS=()
INSTALL_ALL=0
PASSTHROUGH=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug) BUILD_TYPE=(--debug); shift ;;
        --release) BUILD_TYPE=(--release); shift ;;
        -s|--serial)
            [[ $# -ge 2 && -n "$2" ]] || die "$1 requires a serial value"
            SERIALS+=("$2"); shift 2 ;;
        --install-all) INSTALL_ALL=1; shift ;;
        -h|--help) usage; exit 0 ;;
        --) shift; PASSTHROUGH=("$@"); break ;;
        *) PASSTHROUGH+=("$1"); shift ;;
    esac
done

[[ -f "$PACKAGE_SCRIPT" ]] || die "missing $PACKAGE_SCRIPT"

# Pin the wrapper explicitly for this entry point. package-mobile-apk.sh also
# defaults to it, but exporting here keeps the intent visible and protects
# against a newer system Gradle on PATH.
if [[ -z "${RUA_GRADLE:-}" && -f "$REPO_ROOT/mobile/mobile-shell/gradlew" ]]; then
    export RUA_GRADLE="$REPO_ROOT/mobile/mobile-shell/gradlew"
fi

# Only build prerequisites are checked up front. Device discovery happens inside
# package-mobile-apk.sh after the APK has been produced, so a disconnected or
# ambiguous device set fails the install step instead of the build.
ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
[[ -d "$ANDROID_HOME" ]] || die 'Set ANDROID_HOME to the Android SDK'
if [[ "${BUILD_TYPE[0]}" == "--release" ]]; then
    SIGNING_FILE="$HOME/.rua-release/android-signing.properties"
    if [[ ! -f "$SIGNING_FILE" ]]; then
        for var in RUA_ANDROID_KEYSTORE RUA_ANDROID_KEY_ALIAS RUA_ANDROID_STORE_PASSWORD RUA_ANDROID_KEY_PASSWORD; do
            [[ -n "${!var:-}" ]] || die "release signing requires $SIGNING_FILE or $var"
        done
    fi
fi

INSTALL_ARGS=()
if (( INSTALL_ALL )); then
    INSTALL_ARGS=(--install-all)
elif (( ${#SERIALS[@]} )); then
    for serial in "${SERIALS[@]}"; do INSTALL_ARGS+=(-s "$serial"); done
else
    INSTALL_ARGS=(--install)
fi

log "build type:   ${BUILD_TYPE[0]#--}"
if (( INSTALL_ALL )); then
    log "install:      all connected devices"
elif (( ${#SERIALS[@]} )); then
    log "install:      ${SERIALS[*]}"
else
    log "install:      single connected device (resolved after packaging)"
fi

exec bash "$PACKAGE_SCRIPT" "${BUILD_TYPE[@]}" "${INSTALL_ARGS[@]}" ${PASSTHROUGH[@]+"${PASSTHROUGH[@]}"}
