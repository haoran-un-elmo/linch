#!/usr/bin/env bash
# Tests for scripts/linch: runs it against a stub linch.exe that prints its arguments, one per line.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

git_() { git -c user.name=t -c user.email=t@t "$@"; }
fails=0

mkdir -p "$TMP/bin" "$TMP/nogh"
CALLS="$TMP/calls"
# The stub logs each call's first argument to $CALLS; `fg` prints a fixed hwnd.
cat >"$TMP/bin/stub.exe" <<STUB
#!/usr/bin/env bash
echo "\$1" >>"$CALLS"
[[ "\$1" == fg ]] && { echo 4242; exit 0; }
printf "%s\n" "\$@"
STUB
cat >"$TMP/bin/gh" <<GH
#!/usr/bin/env bash
echo gh >>"$CALLS"
echo '{"number":223,"url":"https://github.com/o/xyz/pull/223"}'
GH
chmod +x "$TMP/bin/stub.exe" "$TMP/bin/gh"
# Same tools as the host, minus gh.
for t in git timeout sed basename dirname env bash; do ln -s "$(command -v "$t")" "$TMP/nogh/$t"; done

mkdir -p "$TMP/xyz/sub" "$TMP/plain"
git_ -C "$TMP/xyz" init -q
git_ -C "$TMP/xyz" commit -q --allow-empty -m init
git_ -C "$TMP/xyz" worktree add -q -b feature "$TMP/xyz-feature"

# run <dir> <path> args... -> stdout of the stub, args one per line
run() {
  local dir="$1" path="$2"; shift 2
  (cd "$dir" && PATH="$path" LINCH_EXE="$TMP/bin/stub.exe" WSL_DISTRO_NAME=Deb WT_SESSION=wt-1 \
    "$ROOT/scripts/linch" "$@")
}

# has <output> <line...>: the lines appear consecutively, each matching a whole output line
has() {
  local -a got; local out="$1" i j ok; shift
  mapfile -t got <<<"$out"
  for ((i = 0; i + $# <= ${#got[@]}; i++)); do
    ok=1
    for ((j = 0; j < $#; j++)); do
      [[ "${got[i + j]}" == "${*:j+1:1}" ]] || { ok=0; break; }
    done
    ((ok)) && return 0
  done
  return 1
}

check() {
  local name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}

WITH_GH="$TMP/bin:$PATH"
NO_GH="$TMP/nogh"

t_root() {
  local o; o="$(run "$TMP/xyz" "$WITH_GH")"
  has "$o" attach && has "$o" --project=xyz && has "$o" --pr-number=223 \
    && has "$o" --pr-url=https://github.com/o/xyz/pull/223 \
    && has "$o" --distro=Deb && has "$o" --wt-session=wt-1 && has "$o" --cwd="$TMP/xyz" \
    && [[ "$o" != *--from-hook* ]]
}
t_sub() { has "$(run "$TMP/xyz/sub" "$WITH_GH")" --project=xyz; }
t_worktree() { has "$(run "$TMP/xyz-feature" "$WITH_GH")" --project=xyz; }
t_plain() {
  local o; o="$(run "$TMP/plain" "$WITH_GH")"
  has "$o" --project=plain && [[ "$o" != *--git-* && "$o" != *--pr-* ]]
}
t_override() { has "$(run "$TMP/plain" "$WITH_GH" myproj mysession)" --project=myproj --session=mysession; }
t_list() { [[ "$(run "$TMP/plain" "$WITH_GH" list)" == "list" ]]; }
t_dashdash() {
  local o; o="$(run "$TMP/plain" "$WITH_GH" -- list)"
  has "$o" attach && has "$o" --project=list
}
t_dash_values() { has "$(run "$TMP/plain" "$WITH_GH" -- -p -s)" --project=-p --session=-s; }
t_no_gh() {
  local o; o="$(run "$TMP/xyz" "$NO_GH")" && has "$o" --project=xyz && [[ "$o" != *--pr-* ]]
}
t_no_distro() {
  local o; o="$(cd "$TMP/plain" && PATH="$WITH_GH" LINCH_EXE="$TMP/bin/stub.exe" WSL_DISTRO_NAME='' \
    "$ROOT/scripts/linch")"
  has "$o" attach && [[ "$o" != *--distro* ]]
}
t_git_branch() { has "$(run "$TMP/xyz-feature" "$WITH_GH")" --git-branch=feature; }
t_hwnd() {
  : >"$CALLS"
  has "$(run "$TMP/xyz" "$WITH_GH")" attach --hwnd=4242 \
    && [[ "$(cat "$CALLS")" == $'fg\ngh\nattach' ]]
}
t_config() {
  : >"$CALLS"
  [[ "$(run "$TMP/plain" "$WITH_GH" config naming set)" == $'config\nnaming\nset' && "$(cat "$CALLS")" == config ]]
}
t_go() {
  : >"$CALLS"
  [[ "$(run "$TMP/plain" "$WITH_GH" go foo bar)" == $'go\nfoo\nbar' && "$(cat "$CALLS")" == go ]]
}
t_browser() {
  : >"$CALLS"
  [[ "$(run "$TMP/plain" "$WITH_GH" browser http://a -b)" == $'browser\n--hwnd=4242\n--\nhttp://a\n-b' \
    && "$(cat "$CALLS")" == $'fg\nbrowser' ]]
}
t_browser_no_urls() {
  : >"$CALLS"
  local rc=0
  run "$TMP/plain" "$WITH_GH" browser 2>/dev/null || rc=$?
  ((rc == 2)) && [[ ! -s "$CALLS" ]]
}
t_browser_fg_fails() {
  local stub="$TMP/bin/fgfail.exe" rc=0
  cat >"$stub" <<STUB
#!/usr/bin/env bash
[[ "\$1" == fg ]] && exit 1
echo "\$1" >>"$CALLS"
STUB
  chmod +x "$stub"
  : >"$CALLS"
  (cd "$TMP/plain" && LINCH_EXE="$stub" "$ROOT/scripts/linch" browser http://a) 2>"$TMP/err" || rc=$?
  ((rc != 0)) && [[ ! -s "$CALLS" ]] \
    && [[ "$(cat "$TMP/err")" == "linch: could not read the foreground window" ]]
}
t_browser_fg_empty() {
  local stub="$TMP/bin/fgempty.exe" rc=0
  cat >"$stub" <<STUB
#!/usr/bin/env bash
[[ "\$1" == fg ]] && exit 0
echo "\$1" >>"$CALLS"
STUB
  chmod +x "$stub"
  : >"$CALLS"
  (cd "$TMP/plain" && LINCH_EXE="$stub" "$ROOT/scripts/linch" browser http://a) 2>"$TMP/err" || rc=$?
  ((rc != 0)) && [[ ! -s "$CALLS" ]] \
    && [[ "$(cat "$TMP/err")" == "linch: could not read the foreground window" ]]
}
t_close() {
  : >"$CALLS"
  [[ "$(run "$TMP/plain" "$WITH_GH" close)" == $'close\n--hwnd=4242\n--' \
    && "$(cat "$CALLS")" == $'fg\nclose' ]]
}
t_close_all_query() {
  [[ "$(run "$TMP/plain" "$WITH_GH" close --all foo -x)" == $'close\n--hwnd=4242\n--all\n--\nfoo\n-x' \
    && "$(run "$TMP/plain" "$WITH_GH" close foo --all)" == $'close\n--hwnd=4242\n--all\n--\nfoo' ]]
}
t_close_fg_fails() {
  local stub="$TMP/bin/fgfail.exe" rc=0
  cat >"$stub" <<STUB
#!/usr/bin/env bash
[[ "\$1" == fg ]] && exit 1
echo "\$1" >>"$CALLS"
STUB
  chmod +x "$stub"
  : >"$CALLS"
  (cd "$TMP/plain" && LINCH_EXE="$stub" "$ROOT/scripts/linch" close --all) 2>"$TMP/err" || rc=$?
  ((rc != 0)) && [[ ! -s "$CALLS" ]] \
    && [[ "$(cat "$TMP/err")" == "linch: could not read the foreground window" ]]
}
t_color() {
  : >"$CALLS"
  [[ "$(run "$TMP/plain" "$WITH_GH" color --session abc)" == $'color\n--session\nabc' && "$(cat "$CALLS")" == color ]]
}
t_status() { [[ "$(run "$TMP/plain" "$WITH_GH" status)" == "status" ]]; }
t_help() { run "$TMP/plain" "$WITH_GH" --help | grep -q Usage; }

# typo_refused <word> [arg...] <expected suggestion>: exit 2, the exact message on stderr, no exe call
typo_refused() {
  local word="$1" want="${*: -1}" err rc=0
  : >"$CALLS"
  err="$(run "$TMP/plain" "$WITH_GH" "${@:1:$#-1}" 2>&1 >/dev/null)" || rc=$?
  ((rc == 2)) && [[ ! -s "$CALLS" ]] \
    && [[ "$err" == "linch: did you mean \"$want\"? To use \"$word\" as a project: linch -- $word" ]]
}
t_typo_list() { typo_refused lsit list; }
t_typo_doctor() { typo_refused doctr doctor; }
t_typo_session_arg() { typo_refused clsoe --all close; }
t_not_typo() {
  local w o
  for w in doc golf salary; do
    o="$(run "$TMP/plain" "$WITH_GH" "$w")" && has "$o" attach && has "$o" --project="$w" || return 1
  done
}
t_dashdash_bypasses_typo() {
  local o; o="$(run "$TMP/plain" "$WITH_GH" -- lsit)"
  has "$o" attach && has "$o" --project=lsit
}

check "repo root: project and PR" t_root
check "subfolder: project" t_sub
check "linked worktree: project" t_worktree
check "linked worktree: branch" t_git_branch
check "outside git: cwd basename, no git flags" t_plain
check "project/session override" t_override
check "list passes through" t_list
check "-- escapes reserved word" t_dashdash
check "values starting with - stay values" t_dash_values
check "empty WSL_DISTRO_NAME: no --distro" t_no_distro
check "fg read before git/gh, passed as --hwnd" t_hwnd
check "no gh: no PR flags, exit 0" t_no_gh
check "go passes its words through" t_go
check "config passes its words through" t_config
check "status passes through" t_status
check "color passes its arguments through" t_color
check "browser: fg first, --hwnd, -- before URLs" t_browser
check "browser without URLs: usage, exit 2" t_browser_no_urls
check "browser: fg failure stops before browser" t_browser_fg_fails
check "browser: empty fg stops before browser" t_browser_fg_empty
check "close: fg first, --hwnd, --" t_close
check "close --all with a query" t_close_all_query
check "close: fg failure stops before close" t_close_fg_fails
check "--help prints usage" t_help
check "typo: lsit refused, suggests list" t_typo_list
check "typo: doctr suggests doctor" t_typo_doctor
check "typo: first argument checked, rest ignored" t_typo_session_arg
check "non-typos still attach" t_not_typo
check "-- bypasses the typo guard" t_dashdash_bypasses_typo

((fails == 0)) || { echo "$fails failed"; exit 1; }
