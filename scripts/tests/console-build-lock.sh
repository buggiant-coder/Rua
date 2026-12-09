#!/usr/bin/env bash
# Regression tests for scripts/with-console-build-lock.py.
#
# The wrapper must serialize Console dependency/build work without leaking the
# lock into children: a grandchild such as a resident adb server used to
# inherit the lock fd and hold it forever, permanently blocking later builds.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
WRAPPER_SOURCE="${RUA_CONSOLE_BUILD_LOCK_WRAPPER:-$PROJECT_DIR/scripts/with-console-build-lock.py}"

TMP_DIR="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/console-build-lock.XXXXXX")" && pwd -P)"
PIDS=()

cleanup() {
    for pid in "${PIDS[@]}"; do
        kill "$pid" 2>/dev/null || true
    done
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

mkdir -p "$TMP_DIR/scripts"
cp "$WRAPPER_SOURCE" "$TMP_DIR/scripts/with-console-build-lock.py"
WRAPPER="$TMP_DIR/scripts/with-console-build-lock.py"
LOCK="$TMP_DIR/target/console-build.lock"

FAILURES=0
pass() { echo "PASS: $*"; }
fail() { echo "FAIL: $*"; FAILURES=$((FAILURES + 1)); }

# Run a command with a hard deadline; exit 124 when the deadline is exceeded.
run_with_deadline() {
    local seconds="$1"
    shift
    python3 - "$seconds" "$@" <<'PY'
import subprocess
import sys
try:
    result = subprocess.run(sys.argv[2:], timeout=float(sys.argv[1]))
except subprocess.TimeoutExpired:
    sys.exit(124)
sys.exit(result.returncode)
PY
}

# Start a python holder that flocks LOCK until released, and wait until it
# actually owns the lock. Writes its pid to a fresh marker file each call.
start_holder() {
    local hold_seconds="$1"
    mkdir -p "$(dirname "$LOCK")"
    HOLDER_MARKER="$(mktemp "$TMP_DIR/holder.XXXXXX")"
    rm -f "$HOLDER_MARKER"
    python3 - "$LOCK" "$HOLDER_MARKER" "$hold_seconds" <<'PY' &
import fcntl
import os
import sys
import time

lock_path, marker, hold_seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
with open(lock_path, "a+b") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    with open(marker, "w") as out:
        out.write(str(os.getpid()))
    time.sleep(hold_seconds)
PY
    HOLDER_PID=$!
    PIDS+=("$HOLDER_PID")
    for _ in $(seq 50); do
        [[ -s "$HOLDER_MARKER" ]] && return 0
        sleep 0.1
    done
    echo "FAIL: lock holder did not start" >&2
    return 1
}

echo "=== Console build lock ==="

# --- a) The lock must not leak to children/grandchildren -------------------
# The old wrapper passed the lock fd to the child (pass_fds), so the resident
# `sleep` grandchild kept the lock forever and a second build blocked.
echo "--- a) child/grandchild must not inherit the lock ---"
GRANDCHILD_FILE="$TMP_DIR/grandchild.pid"
if python3 "$WRAPPER" bash -c 'sleep 60 & echo $! > "$1"; sleep 0.2' _ "$GRANDCHILD_FILE" >/dev/null; then
    if [[ -s "$GRANDCHILD_FILE" ]]; then
        PIDS+=("$(cat "$GRANDCHILD_FILE")")
    fi
    if run_with_deadline 5 python3 "$WRAPPER" bash -c 'true'; then
        pass "second wrapper acquired the lock within 5s after a resident grandchild"
    else
        fail "second wrapper could not acquire the lock within 5s (grandchild leaked the lock fd)"
    fi
else
    fail "first wrapper invocation failed"
fi

# --- b) Concurrent builds stay serialized ----------------------------------
echo "--- b) concurrent runs are serialized ---"
if python3 - "$WRAPPER" <<'PY'
import subprocess
import sys
import time

wrapper = sys.argv[1]
child = "sleep 0.8"
start = time.monotonic()
procs = [subprocess.Popen([sys.executable, wrapper, "bash", "-c", child]) for _ in range(2)]
codes = [proc.wait(timeout=30) for proc in procs]
elapsed = time.monotonic() - start
if codes != [0, 0]:
    sys.exit(f"wrapper exit codes were {codes}, expected [0, 0]")
# Serialized runs take at least the sum of both sleeps; overlapping runs take one.
if elapsed < 1.5:
    sys.exit(f"concurrent runs finished in {elapsed:.2f}s, expected >= 1.5s (not serialized)")
print(f"serialized in {elapsed:.2f}s")
PY
then
    pass "concurrent wrappers serialize"
else
    fail "concurrent wrappers did not serialize"
fi

# --- c) Nested call via LOCK_ENV passes straight through -------------------
echo "--- c) nested LOCK_ENV call bypasses the lock ---"
if start_holder 15; then
    if ( export RUA_CONSOLE_BUILD_LOCK="$LOCK"
         run_with_deadline 5 python3 "$WRAPPER" bash -c 'true' ); then
        pass "nested call ran without waiting for the lock held by another process"
    else
        fail "nested call blocked on a lock held by another process"
    fi
    kill "$HOLDER_PID" 2>/dev/null || true
    wait "$HOLDER_PID" 2>/dev/null || true
else
    fail "lock holder setup failed"
fi

# --- d) SIGTERM is forwarded to the child and its exit code propagates -----
echo "--- d) SIGTERM forwarding and exit codes ---"
if python3 - "$WRAPPER" <<'PY'
import signal
import subprocess
import sys
import time

wrapper = sys.argv[1]
proc = subprocess.Popen([sys.executable, wrapper, "bash", "-c", 'trap "exit 42" TERM; sleep 30'])
time.sleep(0.8)
proc.send_signal(signal.SIGTERM)
try:
    code = proc.wait(timeout=5)
except subprocess.TimeoutExpired:
    proc.kill()
    sys.exit("wrapper or child did not exit within 5s after SIGTERM")
if code != 42:
    sys.exit(f"wrapper exited {code}, expected the child's exit code 42")
PY
then
    pass "SIGTERM forwarded to the child process group, child exit code propagated"
else
    fail "SIGTERM forwarding / exit code propagation broken"
fi

if run_with_deadline 10 python3 "$WRAPPER" bash -c 'exit 7'; then
    fail "child exit code 7 was reported as success"
else
    status=$?
    if [[ "$status" -eq 7 ]]; then
        pass "child exit code 7 propagates"
    else
        fail "child exit code 7 reported as $status"
    fi
fi

# --- e) Slow waiting prints a single holder diagnostic ---------------------
echo "--- e) waiting diagnostic after the env-configured threshold ---"
if start_holder 2.5; then
    DIAG="$TMP_DIR/diagnostic.log"
    HOLDER_PID_FROM_FILE="$(cat "$HOLDER_MARKER")"
    if RUA_CONSOLE_BUILD_LOCK_WAIT_HINT_SECS=0.5 \
        run_with_deadline 20 python3 "$WRAPPER" bash -c 'true' 2>"$DIAG"; then
        hint_count=$(grep -c 'adb kill-server' "$DIAG" || true)
        if [[ "$hint_count" -eq 1 ]] && grep -q "$HOLDER_PID_FROM_FILE" "$DIAG"; then
            pass "diagnostic names the holder pid and prints the adb hint once"
        else
            fail "diagnostic missing holder pid or printed $hint_count adb hints (expected 1)"
            sed 's/^/  | /' "$DIAG"
        fi
    else
        fail "wrapper did not proceed after the holder released the lock"
    fi
    wait "$HOLDER_PID" 2>/dev/null || true
else
    fail "lock holder setup failed"
fi

echo ""
if [[ "$FAILURES" -eq 0 ]]; then
    echo "All console build lock checks passed."
    exit 0
fi
echo "$FAILURES console build lock check(s) failed."
exit 1
