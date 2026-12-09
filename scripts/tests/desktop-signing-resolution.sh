#!/usr/bin/env bash
# Regression coverage for desktop development signing identity resolution.
#
# The macOS keychain search list differs between GUI and SSH sessions: SSH
# sessions usually see only System.keychain, so a global `security
# find-identity` reports zero identities even though the local-dev certificate
# is present in ~/Library/Keychains/rua-local-dev.keychain-db. These tests use a
# fake `security` to prove scoped-first resolution and the global fallback.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SCRIPT="$ROOT/scripts/start-desktop.sh"
IDENTITY="E62B56F31531E0DE99625516C47821094B680AAC"
export IDENTITY

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

HOME_DIR="$TMP/home"
BIN_DIR="$TMP/bin"
KEYCHAIN="$HOME_DIR/Library/Keychains/rua-local-dev.keychain-db"
export KEYCHAIN
mkdir -p "$(dirname "$KEYCHAIN")" "$BIN_DIR"
touch "$KEYCHAIN"

cat > "$BIN_DIR/security" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
command="${1:-}"
shift || true
case "$command" in
    find-identity)
        # Scoped invocation ends with the keychain path; the global invocation
        # ends with the codesigning policy.
        if [[ $# -gt 0 && "${!#}" != "codesigning" ]]; then
            printf '%s\n' "${FAKE_SECURITY_SCOPED_OUTPUT-}"
        else
            printf '%s\n' "${FAKE_SECURITY_GLOBAL_OUTPUT-}"
        fi
        ;;
    find-certificate)
        if [[ $# -gt 0 && "${!#}" != "-Z" ]]; then
            printf 'SHA-1 hash: %s\nkeychain: "%s"\n' "$IDENTITY" "$KEYCHAIN"
        fi
        ;;
    *)
        ;;
esac
FAKE
chmod +x "$BIN_DIR/security"

SCOPED_ONE="  1) $IDENTITY \"local-dev\"
     1 valid identities found"
SCOPED_ZERO="     0 valid identities found"
GLOBAL_ONE="$SCOPED_ONE"

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

run_print() {
    HOME="$HOME_DIR" \
    PATH="$BIN_DIR:$PATH" \
    FAKE_SECURITY_SCOPED_OUTPUT="${1:-}" \
    FAKE_SECURITY_GLOBAL_OUTPUT="${2:-}" \
    RUA_DESKTOP_SIGNING_IDENTITY="${3:-}" \
        bash "$SCRIPT" --print-signing-identity
}

# SSH-like session: scoped keychain has the identity, global search list does not.
output="$(run_print "$SCOPED_ONE" "$SCOPED_ZERO")" ||
    fail "scoped identity was not resolved in an SSH-like session"
[[ "$output" == "$IDENTITY local-keychain" ]] ||
    fail "expected scoped resolution '$IDENTITY local-keychain', got '$output'"

# An explicit identity must be validated through the same scoped-first path.
output="$(run_print "$SCOPED_ONE" "$SCOPED_ZERO" "$IDENTITY")" ||
    fail "explicit RUA_DESKTOP_SIGNING_IDENTITY was not accepted from the scoped keychain"
[[ "$output" == "$IDENTITY local-keychain" ]] ||
    fail "expected explicit scoped resolution '$IDENTITY local-keychain', got '$output'"

# GUI-like session: scoped lookup misses, so the global search list still wins.
output="$(run_print "$SCOPED_ZERO" "$GLOBAL_ONE")" ||
    fail "global search-list fallback regressed"
[[ "$output" == "$IDENTITY default-search-list" ]] ||
    fail "expected global fallback '$IDENTITY default-search-list', got '$output'"

# No identity anywhere: fail with SSH-actionable guidance.
status=0
output="$(run_print "$SCOPED_ZERO" "$SCOPED_ZERO" 2>"$TMP/stderr")" || status=$?
[[ $status -ne 0 ]] || fail "expected failure when no signing identity is available"
grep -Fq 'rua-local-dev.keychain-db' "$TMP/stderr" ||
    fail "failure guidance does not mention the scoped keychain"
grep -Fq 'RUA_DESKTOP_SIGNING_IDENTITY' "$TMP/stderr" ||
    fail "failure guidance does not mention the explicit identity override"

printf 'desktop signing resolution tests passed\n'
