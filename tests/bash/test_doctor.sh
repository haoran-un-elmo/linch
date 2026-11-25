#!/usr/bin/env bash
# Tests for `linch doctor` with a stub linch.exe, a stub reg.exe on PATH and a temp Claude dir.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fails=0

CDIR="$TMP/claude"
STATE="$TMP/state.json"
mkdir -p "$TMP/bin" "$CDIR"

# Stub exe: STUB_MODE=down makes every call fail; STUB_HOTKEY sets the hotkey status.
cat >"$TMP/bin/stub.exe" <<'STUB'
#!/usr/bin/env bash
[[ "${STUB_MODE:-}" == down ]] && { echo "linch: daemon down" >&2; exit 1; }
case "$1" in
  ping) echo pong ;;
  status) echo "daemon pid 123, hotkey: ${STUB_HOTKEY:-registered Win+Alt+Space}, state: $STUB_STATE" ;;
esac
STUB
cat >"$TMP/bin/reg.exe" <<'STUB'
#!/usr/bin/env bash
[[ "${STUB_RUNKEY:-1}" == 1 ]]
STUB
# wslpath stub: the state "Windows path" in tests is already a Linux path.
# shellcheck disable=SC2016 # stub script text
printf '#!/usr/bin/env bash\necho "$2"\n' >"$TMP/bin/wslpath"
chmod +x "$TMP/bin/"*

# doc [VAR=value...]: runs doctor; output in $TMP/out, status in $rc.
rc=0
doc() {
  rc=0
  env PATH="$TMP/bin:$PATH" LINCH_EXE="$TMP/bin/stub.exe" LINCH_CLAUDE_DIR="$CDIR" \
    STUB_STATE="$STATE" WT_SESSION=abc "$@" "$ROOT/scripts/linch" doctor >"$TMP/out" 2>&1 || rc=$?
}
install_hooks() { HOME="$TMP/home" LINCH_CLAUDE_DIR="$CDIR" "$ROOT/scripts/linch" install-hook >/dev/null; }
reset() { rm -rf "$CDIR" "$STATE"; mkdir -p "$CDIR"; }
has() { grep -q -- "$1" "$TMP/out"; }

all_ok() {
  reset; install_hooks; echo '{"workspaces":[]}' >"$STATE"
  doc
  [[ $rc == 0 ]] && ! has '^FAIL' && ! has '^warn' && [[ "$(grep -c '^ok ' "$TMP/out")" == 7 ]]
}
missing_hook_fails() {
  reset; doc
  [[ $rc == 1 ]] && has '^FAIL  hook: .*linch install-hook'
}
one_hook_event_fails() {
  reset; install_hooks
  jq 'del(.hooks.UserPromptSubmit)' "$CDIR/settings.json" >"$TMP/s" && mv "$TMP/s" "$CDIR/settings.json"
  doc
  [[ $rc == 1 ]] && has '^FAIL  hook: .*UserPromptSubmit'
}
daemon_down_fails() {
  reset; install_hooks
  doc STUB_MODE=down
  [[ $rc == 1 ]] && has '^FAIL  binary' && has '^FAIL  daemon'
}
hotkey_not_registered_warns() {
  reset; install_hooks
  doc "STUB_HOTKEY=failed: already registered"
  [[ $rc == 0 ]] && has '^warn  hotkey: failed: already registered'
}
missing_run_key_warns() {
  reset; install_hooks
  doc STUB_RUNKEY=0
  [[ $rc == 0 ]] && has '^warn  startup'
}
absent_state_is_ok() {
  reset; install_hooks
  doc
  has '^ok    state: no workspaces yet'
}
corrupt_state_fails() {
  reset; install_hooks; echo '{nope' >"$STATE"
  doc
  [[ $rc == 1 ]] && has '^FAIL  state'
}
outside_terminal_warns() {
  reset; install_hooks
  doc WT_SESSION=
  [[ $rc == 0 ]] && has '^warn  terminal'
}

check() {
  local name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; sed 's/^/    /' "$TMP/out" 2>/dev/null; fails=$((fails + 1)); fi
}

for t in all_ok missing_hook_fails one_hook_event_fails daemon_down_fails \
  hotkey_not_registered_warns missing_run_key_warns absent_state_is_ok \
  corrupt_state_fails outside_terminal_warns; do
  check "$t" "$t"
done

((fails == 0)) || { echo "$fails failed"; exit 1; }
