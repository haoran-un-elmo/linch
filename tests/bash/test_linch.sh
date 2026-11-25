#!/usr/bin/env bash
# Tests for scripts/linch: runs it against a stub linch.exe that prints its arguments, one per line.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

git_() { git -c user.name=t -c user.email=t@t "$@"; }
fails=0

mkdir -p "$TMP/bin" "$TMP/nogh"
printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$@"\n' >"$TMP/bin/stub.exe"
printf '#!/usr/bin/env bash\necho %s\n' "'{\"number\":223,\"url\":\"https://github.com/o/xyz/pull/223\"}'" >"$TMP/bin/gh"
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
  has "$o" attach && has "$o" --project xyz && has "$o" --pr-number 223 \
    && has "$o" --pr-url https://github.com/o/xyz/pull/223 \
    && has "$o" --distro Deb && has "$o" --wt-session wt-1 && has "$o" --cwd "$TMP/xyz"
}
t_sub() { has "$(run "$TMP/xyz/sub" "$WITH_GH")" --project xyz; }
t_worktree() { has "$(run "$TMP/xyz-feature" "$WITH_GH")" --project xyz; }
t_plain() {
  local o; o="$(run "$TMP/plain" "$WITH_GH")"
  has "$o" --project plain && [[ "$o" != *--git-* && "$o" != *--pr-* ]]
}
t_override() { has "$(run "$TMP/plain" "$WITH_GH" myproj mysession)" --project myproj --session mysession; }
t_list() { [[ "$(run "$TMP/plain" "$WITH_GH" list)" == "list" ]]; }
t_dashdash() {
  local o; o="$(run "$TMP/plain" "$WITH_GH" -- list)"
  has "$o" attach && has "$o" --project list
}
t_no_gh() {
  local o; o="$(run "$TMP/xyz" "$NO_GH")" && has "$o" --project xyz && [[ "$o" != *--pr-* ]]
}
t_git_branch() { has "$(run "$TMP/xyz-feature" "$WITH_GH")" --git-branch feature; }
t_help() { run "$TMP/plain" "$WITH_GH" --help | grep -q Usage; }

check "repo root: project and PR" t_root
check "subfolder: project" t_sub
check "linked worktree: project" t_worktree
check "linked worktree: branch" t_git_branch
check "outside git: cwd basename, no git flags" t_plain
check "project/session override" t_override
check "list passes through" t_list
check "-- escapes reserved word" t_dashdash
check "no gh: no PR flags, exit 0" t_no_gh
check "--help prints usage" t_help

((fails == 0)) || { echo "$fails failed"; exit 1; }
