#!/usr/bin/env python3
"""Serialize Console dependency replacement, builds and artifact consumers."""
import errno
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


LOCK_PATH = Path(__file__).resolve().parents[1] / "target" / "console-build.lock"
LOCK_ENV = "RUA_CONSOLE_BUILD_LOCK"
WAIT_HINT_ENV = "RUA_CONSOLE_BUILD_LOCK_WAIT_HINT_SECS"
DEFAULT_WAIT_HINT_SECS = 30.0
# File systems without advisory lock support (for example Android's FUSE
# /storage/emulated mount, which reports ENOSYS for flock) cannot serialize
# builds across processes. Packaging still works, so fall back to running the
# command unlocked instead of failing the build.
UNSUPPORTED_LOCK = {errno.ENOSYS, getattr(errno, "ENOTSUP", errno.ENOSYS),
                    getattr(errno, "EOPNOTSUPP", errno.ENOSYS)}


def wait_hint_secs():
    raw = os.environ.get(WAIT_HINT_ENV, "").strip()
    if not raw:
        return DEFAULT_WAIT_HINT_SECS
    try:
        value = float(raw)
    except ValueError:
        print(f"[console-build] ignoring invalid {WAIT_HINT_ENV}={raw!r}",
              file=sys.stderr, flush=True)
        return DEFAULT_WAIT_HINT_SECS
    return value if value >= 0 else DEFAULT_WAIT_HINT_SECS


def lock_holders():
    """Best-effort listing of the processes holding the lock file."""
    try:
        result = subprocess.run(["lsof", str(LOCK_PATH)], capture_output=True,
                                text=True, timeout=5)
    except (OSError, subprocess.SubprocessError) as error:
        return [f"could not list lock holders: {error}"]
    lines = [line for line in result.stdout.splitlines() if line.strip()]
    if not lines:
        return [f"lsof found no process holding {LOCK_PATH}"]
    return lines


def report_waiting_diagnostic(waited):
    print(f"[console-build] still waiting after {waited:.0f}s; lock holders:", file=sys.stderr)
    for line in lock_holders():
        print(f"[console-build]   {line}", file=sys.stderr)
    print("[console-build] if the holder is a resident process such as a stale adb server "
          "left over from an interrupted build, run `adb kill-server`",
          file=sys.stderr, flush=True)


def run_child(command, env):
    """Run the child command while the wrapper keeps ownership of the lock.

    The child never inherits the lock file descriptor (Python opens it
    close-on-exec), so daemons it spawns cannot hold the lock after the build
    finishes. SIGINT/SIGTERM are forwarded to the child's process group and the
    wrapper exits with the child's exit code, keeping lock ownership aligned
    with the build lifetime.
    """
    if os.name == "nt":
        return subprocess.call(command, env=env)

    process = subprocess.Popen(command, env=env, start_new_session=True)

    def forward(signum, _frame):
        try:
            os.killpg(process.pid, signum)
        except ProcessLookupError:
            pass

    previous = {}
    for signum in (signal.SIGINT, signal.SIGTERM):
        previous[signum] = signal.signal(signum, forward)
    try:
        return process.wait()
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def main():
    command = sys.argv[1:]
    if not command:
        raise SystemExit("Usage: with-console-build-lock.py COMMAND [ARGS...]")
    # Nested packaging steps run while the outer wrapper still owns the lock.
    if os.environ.get(LOCK_ENV) == str(LOCK_PATH):
        return subprocess.call(command, env={**os.environ, LOCK_ENV: str(LOCK_PATH)})
    LOCK_PATH.parent.mkdir(parents=True, exist_ok=True)
    with LOCK_PATH.open("a+b") as lock:
        if os.name == "nt" and lock.tell() == 0:
            lock.write(b"0")
            lock.flush()
        waiting = False
        hinted = False
        started = time.monotonic()
        hint_after = wait_hint_secs()
        while True:
            try:
                if os.name == "nt":
                    import msvcrt
                    lock.seek(0)
                    msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
                else:
                    import fcntl
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except OSError as error:
                if error.errno in UNSUPPORTED_LOCK:
                    print(f"[console-build] advisory locking unavailable on {LOCK_PATH.parent}; "
                          "building without cross-process serialization", flush=True)
                    return subprocess.call(command, env={**os.environ, LOCK_ENV: str(LOCK_PATH)})
                if error.errno not in (errno.EACCES, errno.EAGAIN):
                    raise
                if not waiting:
                    print("[console-build] waiting for another build to release Console dependencies and artifacts ...", flush=True)
                    waiting = True
                waited = time.monotonic() - started
                if not hinted and waited >= hint_after:
                    report_waiting_diagnostic(waited)
                    hinted = True
                time.sleep(0.1)
        return run_child(command, {**os.environ, LOCK_ENV: str(LOCK_PATH)})


if __name__ == "__main__":
    raise SystemExit(main())
