#!/usr/bin/env bash
# Tests for `linch doctor` with a stub linch.exe, a stub reg.exe on PATH and a temp Claude dir.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fails=0

CDIR="$TMP/claude"
STATE="$TMP/state.json"
WDIR="$TMP/winclaude"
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
# Stub reg.exe: STUB_RUNKEY=0 hides the Run key, STUB_REGISTERED=0 linch's RegisteredApplications
# value; STUB_PROGID is the https UserChoice ProgId.
cat >"$TMP/bin/reg.exe" <<'STUB'
#!/usr/bin/env bash
case "$*" in
  *'CurrentVersion\Run'*) [[ "${STUB_RUNKEY:-1}" == 1 ]] ;;
  *RegisteredApplications*) [[ "${STUB_REGISTERED:-1}" == 1 ]] ;;
  *'https\UserChoice'*) printf '\r\n    ProgId    REG_SZ    %s\r\n' "${STUB_PROGID:-linchURL}" ;;
  *) exit 1 ;;
esac
STUB
# wslpath stub: the state "Windows path" in tests is already a Linux path.
# shellcheck disable=SC2016 # stub script text
printf '#!/usr/bin/env bash\necho "$2"\n' >"$TMP/bin/wslpath"
chmod +x "$TMP/bin/"*

# doc [VAR=value...]: runs doctor; output in $TMP/out, status in $rc.
rc=0
doc() {
  rc=0
  env PATH="$TMP/bin:$PATH" LINCH_EXE="$TMP/bin/stub.exe" LINCH_CLAUDE_DIR="$CDIR" LINCH_WIN_CLAUDE_DIR="$WDIR" \
    STUB_STATE="$STATE" WT_SESSION=abc BROWSER="$TMP/home/.local/bin/linch-open" "$@" "$ROOT/scripts/linch" doctor >"$TMP/out" 2>&1 || rc=$?
}
install_hooks() {
  mkdir -p "$WDIR"
  HOME="$TMP/home" LINCH_CLAUDE_DIR="$CDIR" LINCH_WIN_CLAUDE_DIR="$WDIR" LINCH_WIN_EXE=C:/x/linch.exe "$ROOT/scripts/linch" install-hook >/dev/null
}
reset() { rm -rf "$CDIR" "$WDIR" "$STATE"; mkdir -p "$CDIR"; }
has() { grep -q -- "$1" "$TMP/out"; }

all_ok() {
  reset; install_hooks; echo '{"workspaces":[]}' >"$STATE"
  doc
  [[ $rc == 0 ]] && ! has '^FAIL' && ! has '^warn' && [[ "$(grep -c '^ok ' "$TMP/out")" == 10 ]]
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
browser_handler_ok() {
  reset; install_hooks
  doc
  has '^ok    browser handler' && has '^ok    [$]BROWSER: .*linch-open'
}
handler_not_registered_warns() {
  reset; install_hooks
  doc STUB_REGISTERED=0
  [[ $rc == 0 ]] && has '^warn  browser handler: .*run: linch install-browser'
}
other_default_browser_warns() {
  reset; install_hooks
  doc STUB_PROGID=ChromeHTML
  [[ $rc == 0 ]] && has '^warn  browser handler: .*run: linch install-browser'
}
browser_var_not_linch_warns() {
  reset; install_hooks
  doc BROWSER=/mnt/c/chrome.exe
  [[ $rc == 0 ]] && has '^warn  [$]BROWSER: /mnt/c/chrome.exe.*linch install-browser'
}
windows_hook_ok() {
  reset; install_hooks; doc
  has '^ok    hook (Windows): '
}
windows_hook_missing_fails() {
  reset; install_hooks; rm "$WDIR/settings.json"; echo '{}' >"$WDIR/settings.json"; doc
  [[ $rc == 1 ]] && has '^FAIL  hook (Windows): not installed .*run: linch install-hook'
}
windows_dir_missing_warns() {
  reset; install_hooks; rm -rf "$WDIR"; doc
  [[ $rc == 0 ]] && has '^warn  hook (Windows): ' && ! has '^FAIL'
}

check() {
  local name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; sed 's/^/    /' "$TMP/out" 2>/dev/null; fails=$((fails + 1)); fi
}

for t in all_ok missing_hook_fails one_hook_event_fails daemon_down_fails \
  hotkey_not_registered_warns missing_run_key_warns absent_state_is_ok \
  corrupt_state_fails outside_terminal_warns browser_handler_ok handler_not_registered_warns \
  other_default_browser_warns browser_var_not_linch_warns \
  windows_hook_ok windows_hook_missing_fails windows_dir_missing_warns; do
  check "$t" "$t"
done

((fails == 0)) || { echo "$fails failed"; exit 1; }
