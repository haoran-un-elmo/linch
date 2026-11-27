#!/usr/bin/env bash
# Tests for `linch hook session-start|prompt`: feeds hook JSON on stdin, with a temp Claude dir and a
# stub linch.exe that logs each call's arguments (one per line, `---` after each call).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

git_() { git -c user.name=t -c user.email=t@t "$@"; }
fails=0

LOG="$TMP/log"
mkdir -p "$TMP/bin" "$TMP/claude/sessions" "$TMP/run"
cat >"$TMP/bin/stub.exe" <<STUB
#!/usr/bin/env bash
{ printf "%s\n" "\$@"; echo ---; } >>"$LOG"
[[ "\$1" == fg ]] && echo 4242
exit 0
STUB
cat >"$TMP/bin/fail.exe" <<STUB
#!/usr/bin/env bash
{ printf "%s\n" "\$@"; echo ---; } >>"$LOG"
echo noise; echo "linch: daemon down" >&2; exit 1
STUB
cat >"$TMP/bin/slow.exe" <<'STUB'
#!/usr/bin/env bash
sleep 30
STUB
# gh is never reachable in tests.
printf '#!/usr/bin/env bash\nexit 1\n' >"$TMP/bin/gh"
chmod +x "$TMP/bin/"*

mkdir -p "$TMP/xyz" "$TMP/plain"
git_ -C "$TMP/xyz" init -q -b main
git_ -C "$TMP/xyz" commit -q --allow-empty -m init
git_ -C "$TMP/xyz" worktree add -q -b feature "$TMP/xyz-feature"

ID="0123abcd-1111-2222-3333-444455556666"
DEAD=4999999 # above any pid_max, so never a live process

# put <pid> <kind> [name]: writes sessions/<pid>.json for $ID
put() {
  jq -n --arg id "$ID" --argjson pid "$1" --arg kind "$2" --arg name "${3:-}" \
    '{pid: $pid, sessionId: $id, kind: $kind} + (if $name == "" then {} else {name: $name} end)' \
    >"$TMP/claude/sessions/$1.json"
}

# session_file <kind> [name]: the session file for $ID, among unrelated ones. It is keyed by this
# shell's pid, which is a real ancestor of the hook process.
session_file() {
  rm -f "$TMP/claude/sessions/"*
  echo '{"pid":1,"sessionId":"ffffffff-0000-0000-0000-000000000000","kind":"interactive","name":"other"}' \
    >"$TMP/claude/sessions/1.json"
  echo 'not json' >"$TMP/claude/sessions/2.json"
  put $$ "$@"
}

# input <cwd> [source] [title]: hook stdin JSON for $ID
input() {
  jq -nc --arg id "$ID" --arg cwd "$1" --arg src "${2:-startup}" --arg title "${3:-}" \
    '{session_id: $id, cwd: $cwd, hook_event_name: "SessionStart", source: $src}
     + (if $title == "" then {} else {session_title: $title} end)'
}

# hook <exe> <event> <stdin>: runs the hook from $TMP; its stdout+stderr go to $TMP/out
hook() {
  : >"$LOG"
  (cd "$TMP" && PATH="$TMP/bin:$PATH" LINCH_EXE="$TMP/bin/$1" LINCH_CLAUDE_DIR="$TMP/claude" \
    XDG_RUNTIME_DIR="$TMP/run" WSL_DISTRO_NAME=Deb WT_SESSION=wt-1 \
    "$ROOT/scripts/linch" hook "$2" <<<"$3" >"$TMP/out" 2>&1)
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

silent() { [[ ! -s "$TMP/out" ]]; }
no_calls() { [[ ! -s "$LOG" ]]; }
session_is() { hook stub.exe session-start "$1" && has "$(cat "$LOG")" "--session=$2"; }

hook_attaches_with_session_name() {
  session_file interactive linch-86
  hook stub.exe session-start "$(input "$TMP/xyz")" && silent || return 1
  local o; o="$(cat "$LOG")"
  has "$o" fg --- attach --hwnd=4242 --project=xyz && has "$o" --session=linch-86 \
    && has "$o" "--cwd=$TMP/xyz" && has "$o" "--claude-session-id=$ID" && has "$o" --git-branch=main \
    && has "$o" --from-hook
}
hook_prefers_session_title() {
  session_file interactive linch-86
  session_is "$(input "$TMP/xyz" startup "My title")" "My title"
}
hook_falls_back_to_worktree_then_branch_then_id() {
  session_file interactive
  session_is "$(input "$TMP/xyz-feature")" xyz-feature \
    && session_is "$(input "$TMP/xyz")" main \
    && session_is "$(input "$TMP/plain")" "${ID:0:8}"
}
hook_skips_non_interactive() {
  session_file sdk-cli linch-86
  hook stub.exe session-start "$(input "$TMP/xyz")" && no_calls && silent || return 1
  rm -f "$TMP/claude/sessions/$$.json"
  hook stub.exe session-start "$(input "$TMP/xyz")" && no_calls && silent
}
hook_skips_compact() {
  session_file interactive linch-86
  hook stub.exe session-start "$(input "$TMP/xyz" compact)" && no_calls && silent
}
hook_ignores_bad_json() {
  session_file interactive linch-86
  local bad
  for bad in 'not json' '' '[1]' '"str"' "{\"cwd\":\"$TMP/xyz\"}" "{\"session_id\":\"$ID\"}" \
    "{\"session_id\":\"../x\",\"cwd\":\"$TMP/xyz\"}" "{\"session_id\":\"$ID\",\"cwd\":\"$TMP/nope\"}"; do
    hook stub.exe session-start "$bad" && no_calls && silent || return 1
    hook stub.exe prompt "$bad" && no_calls && silent || return 1
  done
}
hook_is_silent_when_linch_fails() {
  session_file interactive linch-86
  hook fail.exe session-start "$(input "$TMP/xyz")" && silent && [[ -s "$LOG" ]] || return 1
  hook fail.exe prompt "$(input "$TMP/xyz")" && silent && [[ -s "$LOG" ]]
}
hook_is_bounded_when_linch_hangs() {
  session_file interactive linch-86
  local start=$SECONDS
  hook slow.exe prompt "$(input "$TMP/xyz")" && silent && ((SECONDS - start <= 7))
}
prompt_hook_renames_only_on_change() {
  session_file interactive linch-86
  rm -rf "$TMP/run/linch"
  hook stub.exe prompt "$(input "$TMP/xyz")" && silent || return 1
  [[ "$(cat "$LOG")" == "$(printf '%s\n' rename "--claude-session-id=$ID" --session=linch-86 ---)" ]] \
    || return 1
  hook stub.exe prompt "$(input "$TMP/xyz")" && silent && no_calls || return 1
  hook stub.exe prompt "$(input "$TMP/xyz" "" renamed)" && silent || return 1
  has "$(cat "$LOG")" rename "--claude-session-id=$ID" --session=renamed || return 1
  hook stub.exe prompt "$(input "$TMP/xyz" "" renamed)" && silent && no_calls
}
prompt_hook_retries_after_failure() {
  session_file interactive linch-86
  rm -rf "$TMP/run/linch"
  hook fail.exe prompt "$(input "$TMP/xyz")" && [[ -s "$LOG" ]] || return 1
  hook stub.exe prompt "$(input "$TMP/xyz")" && has "$(cat "$LOG")" rename
}

# A stale interactive file must not beat the ancestor's own non-interactive one (`claude -p --resume`).
hook_ancestor_non_interactive_wins_over_stale() {
  session_file sdk-cli
  put "$DEAD" interactive old
  hook stub.exe session-start "$(input "$TMP/xyz")" && no_calls || return 1
  rm -f "$TMP/claude/sessions/$DEAD.json"
  put 1 interactive live-elsewhere # pid 1 is always alive
  hook stub.exe session-start "$(input "$TMP/xyz")" && no_calls
}
# pid 1 is alive but not a real hook ancestor; LINCH_HOOK_PPID_CHAIN stands in for the ancestry.
hook_live_ancestor_wins_over_stale() {
  session_file interactive live
  put 1 interactive stale
  session_is "$(input "$TMP/xyz")" live \
    && LINCH_HOOK_PPID_CHAIN="999 1" session_is "$(input "$TMP/xyz")" stale
}
hook_falls_back_to_live_pid() {
  rm -f "$TMP/claude/sessions/"*
  put 1 interactive by-pid
  session_is "$(input "$TMP/xyz")" by-pid || return 1
  rm -f "$TMP/claude/sessions/"*
  put "$DEAD" interactive gone
  hook stub.exe session-start "$(input "$TMP/xyz")" && no_calls
}

hlog() { cat "$TMP/run/linch/hook.log" 2>/dev/null; }
hook_skips_without_wt_session() {
  : >"$LOG"
  session_file interactive linch-86
  rm -rf "$TMP/run/linch"
  (cd "$TMP" && env -u WT_SESSION PATH="$TMP/bin:$PATH" LINCH_EXE="$TMP/bin/stub.exe" LINCH_CLAUDE_DIR="$TMP/claude" \
    XDG_RUNTIME_DIR="$TMP/run" "$ROOT/scripts/linch" hook session-start <<<"$(input "$TMP/xyz")" >"$TMP/out" 2>&1)
  no_calls && silent && [[ "$(hlog)" == *"session-start 0123abcd skipped: WT_SESSION unset" ]]
}
hook_logs_skip_and_attach() {
  session_file interactive linch-86
  rm -rf "$TMP/run/linch"
  hook stub.exe session-start "$(input "$TMP/xyz" compact)" && silent || return 1
  [[ "$(hlog)" == *"session-start 0123abcd skipped: compact" ]] || return 1
  hook stub.exe session-start "$(input "$TMP/xyz")" && silent || return 1
  [[ "$(hlog | tail -n1)" == *"session-start 0123abcd attached linch-86" ]] || return 1
  hook fail.exe session-start "$(input "$TMP/xyz")" && silent || return 1
  [[ "$(hlog | tail -n1)" == *"session-start 0123abcd failed: 1" ]]
}
# linch.exe ignores a hook attach from a terminal left by `linch close`.
hook_logs_ignored_detached_terminal() {
  session_file interactive linch-86
  rm -rf "$TMP/run/linch"
  cat >"$TMP/bin/detached.exe" <<STUB
#!/usr/bin/env bash
{ printf "%s\n" "\$@"; echo ---; } >>"$LOG"
[[ "\$1" == fg ]] && echo 4242
[[ "\$1" == attach ]] && echo "ignored: terminal was closed with linch close"
exit 0
STUB
  chmod +x "$TMP/bin/detached.exe"
  hook detached.exe session-start "$(input "$TMP/xyz")" && silent || return 1
  has "$(cat "$LOG")" --from-hook \
    && [[ "$(hlog | tail -n1)" == *"session-start 0123abcd ignored: terminal was closed with linch close" ]]
}
hook_log_is_bounded() {
  session_file interactive linch-86
  mkdir -p "$TMP/run/linch"
  seq 1 500 >"$TMP/run/linch/hook.log"
  hook stub.exe session-start "$(input "$TMP/xyz" compact)" && silent || return 1
  local n; n="$(hlog | wc -l)"
  ((n == 200)) && [[ "$(hlog | tail -n1)" == *"skipped: compact" ]]
}
hook_reads_large_stdin() {
  session_file interactive linch-86
  local big; big="$(jq -nc --arg id "$ID" --arg cwd "$TMP/xyz" --arg p "$(head -c 100000 /dev/zero | tr '\0' x)" \
    '{session_id: $id, cwd: $cwd, source: "startup", prompt: $p}')"
  hook stub.exe session-start "$big" && has "$(cat "$LOG")" attach
}

# color_stub <name> <color-line> <color-exit>: a stub whose `color` call prints noise on both streams.
color_stub() {
  cat >"$TMP/bin/$1" <<STUB
#!/usr/bin/env bash
{ printf "%s\n" "\$@"; echo ---; } >>"$LOG"
[[ "\$1" == fg ]] && echo 4242
[[ "\$1" == attach ]] && echo attach-noise
if [[ "\$1" == color ]]; then echo "$2"; echo "color-err" >&2; exit $3; fi
exit 0
STUB
  chmod +x "$TMP/bin/$1"
}
hook_session_start_prints_color_hint() {
  session_file interactive linch-86
  color_stub color.exe "#1C8A9C cyan teal" 0
  hook color.exe session-start "$(input "$TMP/xyz")" || return 1
  [[ "$(cat "$TMP/out")" == '{"systemMessage":"linch: /color cyan"}' ]] \
    && has "$(cat "$LOG")" color --session "$ID"
}
hook_no_color_hint_when_color_fails() {
  session_file interactive linch-86
  color_stub colorfail.exe "" 1
  hook colorfail.exe session-start "$(input "$TMP/xyz")" && silent
}
hook_no_color_hint_for_bad_family() {
  session_file interactive linch-86
  color_stub colorbad.exe '#000000 "},evil teal' 0
  hook colorbad.exe session-start "$(input "$TMP/xyz")" && silent
}
hook_no_color_hint_when_attach_ignored() {
  session_file interactive linch-86
  color_stub colorign.exe "#1C8A9C cyan teal" 0
  sed -i 's/echo attach-noise/echo "ignored: terminal was closed with linch close"/' "$TMP/bin/colorign.exe"
  hook colorign.exe session-start "$(input "$TMP/xyz")" && silent
}
hook_prompt_stays_silent_with_color() {
  session_file interactive linch-86
  color_stub colorp.exe "#1C8A9C cyan teal" 0
  hook colorp.exe prompt "$(input "$TMP/xyz")" && silent
}

hook_fg_failure_does_not_attach() {
  session_file interactive linch-86
  rm -rf "$TMP/run/linch"
  cat >"$TMP/bin/fgfail.exe" <<STUB
#!/usr/bin/env bash
{ printf "%s\n" "\$@"; echo ---; } >>"$LOG"
[[ "\$1" == fg ]] && exit 1
exit 0
STUB
  chmod +x "$TMP/bin/fgfail.exe"
  hook fgfail.exe session-start "$(input "$TMP/xyz")" && silent || return 1
  ! has "$(cat "$LOG")" attach "--hwnd=" || return 1
  ! grep -q "^attach$" "$LOG" && [[ "$(hlog | tail -n1)" == *"failed: 1" ]]
}

check hook_session_start_prints_color_hint hook_session_start_prints_color_hint
check hook_no_color_hint_when_color_fails hook_no_color_hint_when_color_fails
check hook_no_color_hint_for_bad_family hook_no_color_hint_for_bad_family
check hook_no_color_hint_when_attach_ignored hook_no_color_hint_when_attach_ignored
check hook_prompt_stays_silent_with_color hook_prompt_stays_silent_with_color
check hook_fg_failure_does_not_attach hook_fg_failure_does_not_attach
check hook_skips_without_wt_session hook_skips_without_wt_session
check hook_logs_skip_and_attach hook_logs_skip_and_attach
check hook_logs_ignored_detached_terminal hook_logs_ignored_detached_terminal
check hook_log_is_bounded hook_log_is_bounded
check hook_reads_large_stdin hook_reads_large_stdin
check hook_attaches_with_session_name hook_attaches_with_session_name
check hook_prefers_session_title hook_prefers_session_title
check hook_falls_back_to_worktree_then_branch_then_id hook_falls_back_to_worktree_then_branch_then_id
check hook_skips_non_interactive hook_skips_non_interactive
check hook_skips_compact hook_skips_compact
check hook_ignores_bad_json hook_ignores_bad_json
check hook_is_silent_when_linch_fails hook_is_silent_when_linch_fails
check hook_is_bounded_when_linch_hangs hook_is_bounded_when_linch_hangs
check prompt_hook_renames_only_on_change prompt_hook_renames_only_on_change
check prompt_hook_retries_after_failure prompt_hook_retries_after_failure
check hook_ancestor_non_interactive_wins_over_stale hook_ancestor_non_interactive_wins_over_stale
check hook_live_ancestor_wins_over_stale hook_live_ancestor_wins_over_stale
check hook_falls_back_to_live_pid hook_falls_back_to_live_pid

((fails == 0)) || { echo "$fails failed"; exit 1; }
