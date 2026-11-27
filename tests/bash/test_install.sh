#!/usr/bin/env bash
# Tests for scripts/install.sh [--prebuilt DIR], run from a temp copy of scripts/ with stub cmd.exe,
# wslpath, reg.exe, cargo and exes, and a temp HOME. Never touches the real install.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fails=0

REPO="$TMP/repo"
H="$TMP/home"
STUBS="$TMP/stubs"
LAD="$TMP/localappdata"
DIST="$TMP/dist"
INSTALLED="$LAD/linch/bin"
mkdir -p "$STUBS"

# Logs each call as one line, arguments joined by `|`.
log_stub() {
  cat >"$STUBS/$1" <<STUB
#!/usr/bin/env bash
(IFS='|'; echo "\$*") >>"$TMP/$1.log"
$2
STUB
  chmod +x "$STUBS/$1"
}
log_stub reg.exe ''
log_stub cmd.exe "printf 'C:\\\\Users\\\\me\\\\AppData\\\\Local\\r\\n'"
# wslpath -u <win path> -> $LAD; wslpath -w <path> -> W:<path>
log_stub wslpath "[[ \$1 == -u ]] && echo '$LAD' || echo \"W:\$2\""
# cargo build writes fake exes where the real build would.
# shellcheck disable=SC2016 # stub script text
log_stub cargo 'mkdir -p target/x86_64-pc-windows-gnu/release
for n in linch.exe linchd.exe; do cp "'"$TMP"'/fake.exe" "target/x86_64-pc-windows-gnu/release/$n"; done'

# Fake linch.exe/linchd.exe: answer ping and status.
cat >"$TMP/fake.exe" <<'FAKE'
#!/usr/bin/env bash
case "$1" in
  ping) echo pong ;;
  status) echo "daemon pid 1" ;;
esac
FAKE
chmod +x "$TMP/fake.exe"

fixture() {
  rm -rf "$REPO" "$H" "$LAD" "$DIST" "$TMP"/*.log
  mkdir -p "$REPO" "$H" "$LAD" "$DIST"
  cp -r "$ROOT/scripts" "$REPO/scripts"
}

# inst [args...]: runs the installer; output in $TMP/out, status in $rc.
rc=0
inst() {
  rc=0
  env HOME="$H" PATH="$STUBS:$PATH" bash "$REPO/scripts/install.sh" "$@" >"$TMP/out" 2>&1 || rc=$?
}
has() { grep -qF -- "$1" "$TMP/out"; }
fail() { echo "FAIL $1: $2"; cat "$TMP/out"; fails=$((fails + 1)); }

# Checks everything a successful install leaves behind.
installed_ok() {
  local t="$1"
  [[ $rc -eq 0 ]] || { fail "$t" "exit $rc"; return; }
  [[ -x "$INSTALLED/linch.exe" && -x "$INSTALLED/linchd.exe" ]] || { fail "$t" "exes not installed"; return; }
  grep -qF "LINCH_EXE:-$INSTALLED/linch.exe}" "$H/.local/bin/linch" || { fail "$t" "linch not filled in"; return; }
  grep -qF "$INSTALLED/linchd.exe" "$H/.local/bin/linch-open" || { fail "$t" "linch-open not filled in"; return; }
  grep -qF 'add|HKCU\Software\Microsoft\Windows\CurrentVersion\Run|/v|linch' "$TMP/reg.exe.log" ||
    { fail "$t" "Run key not set"; return; }
  has "daemon: pong" || { fail "$t" "no ping"; return; }
}

default_builds_with_cargo() {
  fixture; inst
  installed_ok "${FUNCNAME[0]}"
  grep -qx 'build|--release' "$TMP/cargo.log" 2>/dev/null || fail "${FUNCNAME[0]}" "cargo not run"
}

prebuilt_installs_without_cargo() {
  fixture
  cp "$TMP/fake.exe" "$DIST/linch.exe"; cp "$TMP/fake.exe" "$DIST/linchd.exe"
  inst --prebuilt "$DIST"
  installed_ok "${FUNCNAME[0]}"
  [[ ! -e "$TMP/cargo.log" ]] || fail "${FUNCNAME[0]}" "cargo was run"
}

prebuilt_relative_dir_is_from_caller_cwd() {
  fixture
  cp "$TMP/fake.exe" "$DIST/linch.exe"; cp "$TMP/fake.exe" "$DIST/linchd.exe"
  rc=0
  (cd "$TMP" && env HOME="$H" PATH="$STUBS:$PATH" bash "$REPO/scripts/install.sh" --prebuilt dist) \
    >"$TMP/out" 2>&1 || rc=$?
  installed_ok "${FUNCNAME[0]}"
  [[ ! -e "$TMP/cargo.log" ]] || fail "${FUNCNAME[0]}" "cargo was run"
}

prebuilt_missing_exe_fails_before_changes() {
  fixture
  cp "$TMP/fake.exe" "$DIST/linch.exe"
  inst --prebuilt "$DIST"
  [[ $rc -ne 0 ]] || { fail "${FUNCNAME[0]}" "exit 0"; return; }
  has "linchd.exe" || fail "${FUNCNAME[0]}" "error does not name linchd.exe"
  [[ ! -e "$INSTALLED" && ! -e "$TMP/reg.exe.log" && ! -e "$TMP/cargo.log" ]] ||
    fail "${FUNCNAME[0]}" "changed something"
}

prebuilt_without_dir_fails() {
  fixture; inst --prebuilt
  if [[ $rc -eq 0 ]] || ! has "Usage"; then fail "${FUNCNAME[0]}" "rc=$rc, no usage"; fi
  [[ ! -e "$TMP/cargo.log" ]] || fail "${FUNCNAME[0]}" "cargo was run"
}

unknown_arg_fails() {
  fixture; inst --bogus
  if [[ $rc -eq 0 ]] || ! has "Usage"; then fail "${FUNCNAME[0]}" "rc=$rc, no usage"; fi
  [[ ! -e "$TMP/cargo.log" ]] || fail "${FUNCNAME[0]}" "cargo was run"
}

for t in default_builds_with_cargo prebuilt_installs_without_cargo \
  prebuilt_relative_dir_is_from_caller_cwd prebuilt_missing_exe_fails_before_changes \
  prebuilt_without_dir_fails unknown_arg_fails; do
  before=$fails
  $t
  [[ $fails -eq $before ]] && echo "ok   $t"
done
[[ $fails -eq 0 ]] || { echo "$fails failed"; exit 1; }
echo "all passed"
