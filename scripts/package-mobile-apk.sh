#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$REPO_ROOT"
ORIGINAL_ARGS=("$@")
BUILD_TYPE=debug
BUILD_RUNTIME=1
BUILD_CONSOLE=1
CLEAN=0
INSTALL=0
INSTALL_ALL=0
PLATFORM=""
OUT_DIR="$REPO_ROOT/target/mobile-apk"
PORT="${RUA_MOBILE_PORT:-0}"
SERIALS=()
usage() {
    cat <<'EOF'
Usage: scripts/package-mobile-apk.sh [options]
  --debug | --release       APK build type (default debug).
  --skip-runtime-build      Reuse the matching Android rua build.
  --skip-console-build      Reuse console/dist.
  -P, --platform API        Android API level for the native runtime (default:
                            minSdkVersion from gradle.properties, else 26).
  --clean                   Clean Gradle outputs before packaging.
  --out-dir PATH            Output APK and payload report directory.
  --port PORT               In-app server port (default 0: OS-assigned available port).
  --install                 Install to the only connected device or explicit serials.
  --install-all             Install to all connected adb devices.
  -s, --serial SERIAL       Explicit install target; repeatable.
  -h, --help                Show this help.

Requires JDK 17, Android SDK/NDK, Rust + cargo-ndk, Node/npm, Python 3 and patchelf.
Missing helper tools (currently patchelf) are installed with the host package
manager when possible; set RUA_AUTO_INSTALL_DEPS=0 to require them up front.
Set RUA_GRADLE to override the repository Gradle wrapper.
The APK contains native Rua, WebUI and PRoot dependencies. Debian and language
runtimes are downloaded automatically on first launch; no bootstrap is required.
EOF
}
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
# Gradle entry point. Default to the repository wrapper so builds use the
# version pinned in gradle-wrapper.properties; AGP 8.13.2 relies on a Gradle
# internal API that was removed in Gradle 9.6. RUA_GRADLE overrides the wrapper
# for hosts where it cannot run (for example Android PRoot, where /sdcard is
# noexec and the distribution is not cached); PATH is only a last resort.
GRADLE_CMD=()
if [[ -n "${RUA_GRADLE:-}" ]]; then
    GRADLE_CMD=("$RUA_GRADLE")
elif [[ -f "$REPO_ROOT/mobile/mobile-shell/gradlew" ]]; then
    # Invoke through bash so the wrapper also works on noexec mounts.
    GRADLE_CMD=(bash "$REPO_ROOT/mobile/mobile-shell/gradlew")
elif command -v gradle >/dev/null 2>&1; then
    GRADLE_CMD=(gradle)
else
    die 'Gradle not found: restore mobile/mobile-shell/gradlew or set RUA_GRADLE'
fi
gradle_run() { "${GRADLE_CMD[@]}" -p mobile/mobile-shell "$@"; }
while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug) BUILD_TYPE=debug; shift ;;
        --release) BUILD_TYPE=release; shift ;;
        --skip-runtime-build) BUILD_RUNTIME=0; shift ;;
        --skip-console-build) BUILD_CONSOLE=0; shift ;;
        --clean) CLEAN=1; shift ;;
        -P|--platform) PLATFORM="${2:?missing API level}"; shift 2 ;;
        --out-dir) OUT_DIR="${2:?missing output directory}"; shift 2 ;;
        --port) PORT="${2:?missing port}"; shift 2 ;;
        --install) INSTALL=1; shift ;;
        --install-all) INSTALL=1; INSTALL_ALL=1; shift ;;
        -s|--serial) INSTALL=1; SERIALS+=("${2:?missing serial}"); shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1" ;;
    esac
done
if [[ -n "$PLATFORM" && ! "$PLATFORM" =~ ^[0-9]+$ ]]; then
    die 'invalid API level'
fi
if [[ ! "$PORT" =~ ^[0-9]+$ ]] || ((10#$PORT < 0 || 10#$PORT > 65535)); then
    die 'invalid port'
fi
PORT=$((10#$PORT))
for tool in java python3; do command -v "$tool" >/dev/null || die "$tool is required"; done

# Helper tools are installed on demand instead of stopping the build: patchelf
# only rewrites SONAMEs/NEEDED entries of the staged PRoot libraries, so a
# missing copy is a host tooling gap, not a source problem. Set
# RUA_AUTO_INSTALL_DEPS=0 to require every tool to be pre-installed (CI keeps
# its own images and may prefer that).
AUTO_INSTALL_DEPS="${RUA_AUTO_INSTALL_DEPS:-1}"

run_privileged() {
    if ((EUID == 0)); then "$@"; return; fi
    command -v sudo >/dev/null 2>&1 || return 1
    # Never block on a password prompt when there is no terminal to answer it.
    if [[ -t 0 ]]; then sudo "$@"; else sudo -n "$@"; fi
}

package_manager_install() {
    local pkg="$1"
    if command -v brew >/dev/null 2>&1; then
        brew install "$pkg"
    elif command -v apt-get >/dev/null 2>&1; then
        run_privileged apt-get install -y "$pkg" ||
            { run_privileged apt-get update && run_privileged apt-get install -y "$pkg"; }
    elif command -v dnf >/dev/null 2>&1; then run_privileged dnf install -y "$pkg"
    elif command -v yum >/dev/null 2>&1; then run_privileged yum install -y "$pkg"
    elif command -v zypper >/dev/null 2>&1; then run_privileged zypper --non-interactive install "$pkg"
    elif command -v pacman >/dev/null 2>&1; then run_privileged pacman -S --needed --noconfirm "$pkg"
    elif command -v apk >/dev/null 2>&1; then run_privileged apk add --no-cache "$pkg"
    else return 1; fi
}

ensure_tool() { # $1 = command, $2 = package name, $3 = manual install hint
    command -v "$1" >/dev/null 2>&1 && return 0
    if ((AUTO_INSTALL_DEPS)); then
        printf 'Installing missing build dependency: %s\n' "$1" >&2
        if package_manager_install "$2" && command -v "$1" >/dev/null 2>&1; then
            printf 'Installed %s\n' "$1" >&2
            return 0
        fi
        printf 'Could not install %s automatically.\n' "$1" >&2
        die "$1 is required; install it manually (e.g. $3)"
    fi
    die "$1 is required; install it manually (e.g. $3); automatic installation is disabled by RUA_AUTO_INSTALL_DEPS=0"
}

ensure_tool patchelf patchelf 'brew install patchelf / sudo apt-get install -y patchelf'
ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
[[ -d "$ANDROID_HOME" ]] || die 'Set ANDROID_HOME to the Android SDK'
NDK_VERSION=$(sed -n 's/^ndkVersion=//p' mobile/mobile-shell/gradle.properties)
export ANDROID_HOME
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/$NDK_VERSION}"
export RUA_MOBILE_PORT="$PORT"
if ((BUILD_RUNTIME)); then
    runtime_args=("--$BUILD_TYPE")
    [[ -n "$PLATFORM" ]] && runtime_args+=(-P "$PLATFORM")
    # Invoke through bash: on a noexec mount (for example the Android PRoot
    # environment, where the repository lives under /sdcard) the script has no
    # usable execute bit, and calling it directly fails with status 126.
    bash scripts/android/build-android-native-runtime.sh "${runtime_args[@]}"
fi
# Gradle defaults to repoRoot/target, but the runtime builder honours
# CARGO_TARGET_DIR. Without this the APK build looks for the binary in a
# directory the build never wrote to and fails with "input file does not exist".
NATIVE_PROFILE=debug
[[ "$BUILD_TYPE" == release ]] && NATIVE_PROFILE=release-android
NATIVE_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
export RUA_ANDROID_BINARY="${RUA_ANDROID_BINARY:-$NATIVE_TARGET_DIR/aarch64-linux-android/$NATIVE_PROFILE/rua}"
[[ -f "$RUA_ANDROID_BINARY" ]] || die "Native binary missing: $RUA_ANDROID_BINARY"
# Rust can build alongside Desktop; shared Console work and APK staging cannot.
if [[ "${RUA_CONSOLE_BUILD_LOCK:-}" != "$REPO_ROOT/target/console-build.lock" ]]; then
    exec python3 "$REPO_ROOT/scripts/with-console-build-lock.py" bash "$0" "${ORIGINAL_ARGS[@]}" --skip-runtime-build
fi
if ((BUILD_CONSOLE)); then
    (cd console && npm ci && npm run build)
fi
TASK=assembleDebug
[[ "$BUILD_TYPE" == release ]] && TASK=assembleRelease
if ((CLEAN)); then gradle_run clean; fi
# Resolve the build directory from Gradle instead of assuming its default: hosts
# that relocate build output (for example to keep Gradle off a FUSE mount) would
# otherwise have the APK reported as missing.
BUILD_DIR=$(gradle_run -q :app:properties | sed -n 's/^buildDir: //p' | head -1)
[[ -n "$BUILD_DIR" ]] || die 'Cannot resolve app build directory from Gradle'
SOURCE="$BUILD_DIR/outputs/apk/$BUILD_TYPE/rua-$BUILD_TYPE-arm64-v8a.apk"
# A fresh ZIP avoids dead space left by incremental APK replacement after large ELF changes.
rm -f "$SOURCE"
gradle_run ":app:$TASK"
[[ -f "$SOURCE" ]] || die "APK missing: $SOURCE"
mkdir -p "$OUT_DIR"
APK="$OUT_DIR/rua-$BUILD_TYPE-arm64-v8a.apk"
python3 - "$SOURCE" "$APK" <<'COPY'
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
python3 scripts/android/report-native-apk.py --apk "$APK" --out "$OUT_DIR/rua-$BUILD_TYPE-payload.json"
# Install targets are resolved only after packaging, so a missing, unauthorized
# or ambiguous device never prevents an APK from being built.
if ((INSTALL)); then
    ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
    [[ -n "$ANDROID_HOME" ]] || die "APK built at $APK, but ANDROID_HOME is unset; cannot install"
    ADB="$ANDROID_HOME/platform-tools/adb"
    [[ -x "$ADB" ]] || die "APK built at $APK, but adb is missing: $ADB"
    DEVICE_TABLE="$("$ADB" devices)"
    CONNECTED=()
    while IFS= read -r serial; do [[ -z "$serial" ]] || CONNECTED+=("$serial"); done < <(printf '%s\n' "$DEVICE_TABLE" | awk 'NR > 1 && $2 == "device" { print $1 }')
    READY="none"
    ((${#CONNECTED[@]} == 0)) || READY="${CONNECTED[*]}"
    if ((${#SERIALS[@]} == 0)); then
        if ((${#CONNECTED[@]} == 0)); then
            printf '%s\n' "$DEVICE_TABLE" >&2
            die "APK built at $APK, but no device is ready to install to; connect one or pass -s SERIAL / --install-all"
        fi
        if ((!INSTALL_ALL && ${#CONNECTED[@]} > 1)); then
            die "APK built at $APK, but ${#CONNECTED[@]} devices are ready ($READY); pass -s SERIAL or --install-all"
        fi
        SERIALS=("${CONNECTED[@]}")
    elif ((!INSTALL_ALL)); then
        MISSING=()
        for serial in "${SERIALS[@]}"; do
            found=0
            for connected in "${CONNECTED[@]}"; do
                [[ "$connected" == "$serial" ]] && { found=1; break; }
            done
            ((found)) || MISSING+=("$serial")
        done
        ((${#MISSING[@]} == 0)) || die "APK built at $APK, but requested device(s) not ready: ${MISSING[*]} (ready: $READY)"
    fi
    for serial in "${SERIALS[@]}"; do "$ADB" -s "$serial" install -r "$APK"; done
fi
printf 'APK: %s\n' "$APK"
