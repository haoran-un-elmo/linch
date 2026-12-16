#!/usr/bin/env bash
# Tests for `linch install-hook [--remove]` against a temp Claude dir and a temp HOME.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fails=0

CDIR="$TMP/claude"
S="$CDIR/settings.json"
START_CMD="$TMP/home/.local/bin/linch hook session-start"
PROMPT_CMD="$TMP/home/.local/bin/linch hook prompt"
# Windows side: a missing dir by default (so tests never reach the real cmd.exe).
WDIR="$TMP/winclaude"
WS="$WDIR/settings.json"
WIN_EXE="C:/Users/test/AppData/Local/linch/bin/linch.exe"
WSTART_CMD="'$WIN_EXE' hook session-start"
WPROMPT_CMD="'$WIN_EXE' hook prompt"

# A settings file shaped like a real one: other top-level keys, and existing hooks in several events.
fixture() {
  mkdir -p "$CDIR"
  cat >"$S" <<'JSON'
{
  "permissions": { "allow": ["Bash(ls:*)"], "defaultMode": "default" },
  "env": { "EXAMPLE": "1" },
  "enabledPlugins": { "demo@market": true },
  "hooks": {
    "PostToolUse": [
      { "matcher": "Edit", "hooks": [{ "type": "command", "command": "echo edited" }] }
    ],
    "SessionStart": [
      {
        "matcher": "startup",
        "hooks": [
          { "type": "command", "command": "[ ! -f package.json ] || [ -d node_modules ] || npm install" },
          { "type": "command", "command": "~/.claude/hooks/session-id.sh" }
        ]
      }
    ],
    "Notification": [{ "hooks": [{ "type": "command", "command": "echo notify" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "echo stop" }] }],
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "other-tool prompt-hook" }] },
      { "hooks": [{ "type": "command", "command": "echo prompt", "timeout": 5 }] }
    ],
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "echo pre" }] }
    ]
  },
  "theme": "dark"
}
JSON
}

# ih [args...]: runs install-hook; output in $TMP/out
ih() {
  HOME="$TMP/home" LINCH_CLAUDE_DIR="$CDIR" LINCH_WIN_CLAUDE_DIR="$WDIR" LINCH_WIN_EXE="$WIN_EXE" \
    "$ROOT/scripts/linch" install-hook "$@" >"$TMP/out" 2>&1
}

linch_count() { jq '[.. | objects | select(.command? // "" | contains("linch hook "))] | length' "$S"; }
backups() { find "$CDIR" -maxdepth 1 -name 'settings.json.linch-backup-*' | wc -l; }
reset() { rm -rf "$CDIR" "$WDIR"; }

install_adds_both_hooks() {
  reset; fixture; ih || return 1
  jq -e --arg s "$START_CMD" --arg p "$PROMPT_CMD" '
    (.hooks.SessionStart[-1] == {matcher: "startup|resume|clear",
       hooks: [{type: "command", command: $s, timeout: 10}]})
    and (.hooks.UserPromptSubmit[-1] == {hooks: [{type: "command", command: $p, timeout: 10, async: true}]})' "$S" >/dev/null
}

install_is_idempotent() {
  reset; fixture; ih || return 1
  cp "$S" "$TMP/after-first"
  ih || return 1
  grep -q 'already installed' "$TMP/out" && cmp -s "$S" "$TMP/after-first" \
    && [[ "$(linch_count)" == 2 && "$(backups)" == 1 ]]
}

install_preserves_existing_hooks() {
  reset; fixture; cp "$S" "$TMP/orig"; ih || return 1
  # Everything except the two appended groups is unchanged, key order included.
  jq -e '.hooks.SessionStart |= .[:-1] | .hooks.UserPromptSubmit |= .[:-1]' "$S" >"$TMP/stripped"
  [[ "$(jq -c . "$TMP/stripped")" == "$(jq -c . "$TMP/orig")" ]] \
    && [[ "$(jq -c 'keys_unsorted' "$S")" == "$(jq -c 'keys_unsorted' "$TMP/orig")" ]] \
    && [[ "$(jq -c '.hooks | keys_unsorted' "$S")" == "$(jq -c '.hooks | keys_unsorted' "$TMP/orig")" ]]
}

install_creates_backup() {
  reset; fixture; cp "$S" "$TMP/orig"; ih || return 1
  local b
  b="$(find "$CDIR" -maxdepth 1 -name 'settings.json.linch-backup-*')"
  [[ "$(wc -l <<<"$b")" == 1 && "$b" =~ linch-backup-[0-9]{14}$ ]] && cmp -s "$b" "$TMP/orig" \
    && grep -q "backup: $b" "$TMP/out"
}

remove_restores_shape() {
  reset; fixture; cp "$S" "$TMP/orig"; ih || return 1
  ih --remove || return 1
  grep -q 'Removed' "$TMP/out" && [[ "$(jq -cS . "$S")" == "$(jq -cS . "$TMP/orig")" ]] \
    && [[ "$(jq -c 'keys_unsorted' "$S")" == "$(jq -c 'keys_unsorted' "$TMP/orig")" ]]
}

remove_drops_empty_event_and_hooks() {
  reset; mkdir -p "$CDIR"; echo '{"theme":"dark"}' >"$S"
  ih && ih --remove || return 1
  [[ "$(jq -c . "$S")" == '{"theme":"dark"}' ]]
}

remove_keeps_user_group_mixed_with_linch() {
  reset; mkdir -p "$CDIR"
  jq -n --arg c "$START_CMD" '{hooks: {SessionStart: [{matcher: "x", hooks: [
    {type: "command", command: "keep"}, {type: "command", command: $c}]}]}}' >"$S"
  ih --remove || return 1
  [[ "$(jq -c . "$S")" == '{"hooks":{"SessionStart":[{"matcher":"x","hooks":[{"type":"command","command":"keep"}]}]}}' ]]
}

remove_without_linch_hooks_is_noop() {
  reset; fixture; cp "$S" "$TMP/orig"; ih --remove || return 1
  grep -q 'not installed' "$TMP/out" && cmp -s "$S" "$TMP/orig" && [[ "$(backups)" == 0 ]]
}

install_on_missing_file() {
  reset; ih || return 1
  [[ "$(linch_count)" == 2 && "$(backups)" == 0 ]] && jq -e . "$S" >/dev/null
}

install_rejects_invalid_json() {
  reset; mkdir -p "$CDIR"; echo 'not json' >"$S"
  ! ih && cmp -s "$S" <(echo 'not json') && [[ "$(backups)" == 0 ]]
}

install_rejects_unknown_option() { reset; ! ih --bogus; }

install_keeps_symlink_and_mode() {
  reset; mkdir -p "$CDIR" "$TMP/dots"
  echo '{"theme":"dark"}' >"$TMP/dots/settings.json"; chmod 640 "$TMP/dots/settings.json"
  ln -s "$TMP/dots/settings.json" "$S"
  ih || return 1
  [[ -L "$S" && "$(stat -c %a "$TMP/dots/settings.json")" == 640 ]] \
    && jq -e '.hooks.SessionStart and .theme == "dark"' "$TMP/dots/settings.json" >/dev/null \
    && ls "$TMP/dots"/settings.json.linch-backup-* >/dev/null
}

lookalike_commands_are_not_linch() {
  reset; mkdir -p "$CDIR"
  echo '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/opt/mylinch hook session-start"}]}]}}' >"$S"
  cp "$S" "$TMP/orig"
  ih --remove || return 1
  cmp -s "$S" "$TMP/orig" || return 1
  ih || return 1
  [[ "$(linch_count)" == 3 ]] && jq -e '.hooks.SessionStart | length == 2' "$S" >/dev/null
}

remove_keeps_user_empty_groups_and_hooks_key() {
  reset; mkdir -p "$CDIR"
  jq -n --arg c "$START_CMD" '{hooks: {SessionStart: [
    {matcher: "a", hooks: []}, {matcher: "b", hooks: [{type: "command", command: $c}]}]}}' >"$S"
  ih --remove || return 1
  [[ "$(jq -c . "$S")" == '{"hooks":{"SessionStart":[{"matcher":"a","hooks":[]}]}}' ]] || return 1
  # A user's empty top-level hooks object survives a removal that finds nothing.
  echo '{"hooks":{}}' >"$S"
  ih --remove || return 1
  [[ "$(jq -c . "$S")" == '{"hooks":{}}' ]]
}

backups_are_never_overwritten() {
  reset; fixture; cp "$S" "$TMP/orig"
  ih && ih --remove || return 1
  [[ "$(backups)" == 2 ]] || return 1
  # The pristine original is among the backups.
  local b
  for b in "$CDIR"/settings.json.linch-backup-*; do cmp -s "$b" "$TMP/orig" && return 0; done
  return 1
}

win_fixture() {
  mkdir -p "$WDIR"
  echo '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"node nodeterm.js"}]}]},"theme":"dark"}' >"$WS"
}

windows_install_adds_both_hooks() {
  reset; fixture; win_fixture; ih || return 1
  jq -e --arg s "$WSTART_CMD" --arg p "$WPROMPT_CMD" '
    (.hooks.SessionStart[-1] == {matcher: "startup|resume|clear",
       hooks: [{type: "command", command: $s, timeout: 10}]})
    and (.hooks.UserPromptSubmit[-1] == {hooks: [{type: "command", command: $p, timeout: 10, async: true}]})
    and (.hooks.SessionStart[0].hooks[0].command == "node nodeterm.js")
    and .theme == "dark"' "$WS" >/dev/null \
    && [[ "$(find "$WDIR" -maxdepth 1 -name 'settings.json.linch-backup-*' | wc -l)" == 1 ]] \
    && [[ "$(linch_count)" == 2 ]]
}

windows_second_install_is_noop() {
  reset; fixture; win_fixture; ih || return 1
  ih || return 1
  [[ "$(grep -c 'already installed' "$TMP/out")" == 2 ]]
}

windows_remove_removes_both_sides() {
  reset; fixture; win_fixture; ih && ih --remove || return 1
  [[ "$(linch_count)" == 0 ]] \
    && jq -e '(.hooks.SessionStart | length == 1) and .hooks.SessionStart[0].hooks[0].command == "node nodeterm.js"
      and (.hooks | has("UserPromptSubmit") | not)' "$WS" >/dev/null
}

windows_missing_dir_is_skipped() {
  reset; fixture; ih || return 1
  grep -q 'Windows Claude not found; skipped' "$TMP/out" && [[ "$(linch_count)" == 2 ]] && [[ ! -e "$WDIR" ]]
}

windows_dir_from_cmd_exe() {
  reset; fixture; win_fixture
  printf '#!/usr/bin/env bash\n[[ "$2" == *USERPROFILE* ]] && echo "C:\\\\Users\\\\x\r" || echo "%%CLAUDE_CONFIG_DIR%%\r"\n' >"$TMP/cmd-stub"; chmod +x "$TMP/cmd-stub"
  printf '#!/usr/bin/env bash\necho "%s"\n' "$WDIR/.." >"$TMP/wslpath-stub"
  mkdir -p "$TMP/pb"; printf '#!/usr/bin/env bash\n[[ "$1" == -m ]] && { echo "$2"; exit; }\necho "%s"\n' "$TMP/winhome" >"$TMP/pb/wslpath"
  chmod +x "$TMP/pb/wslpath"
  mkdir -p "$TMP/winhome/.claude"; echo '{}' >"$TMP/winhome/.claude/settings.json"
  PATH="$TMP/pb:$PATH" HOME="$TMP/home" LINCH_CLAUDE_DIR="$CDIR" LINCH_CMD="$TMP/cmd-stub" LINCH_EXE=/x/linch.exe \
    "$ROOT/scripts/linch" install-hook >"$TMP/out" 2>&1 || return 1
  jq -e '.hooks.SessionStart[0].hooks[0].command == "'"'"'/x/linch.exe'"'"' hook session-start"' "$TMP/winhome/.claude/settings.json" >/dev/null
}

windows_form_is_linch_and_lookalike_is_not() {
  reset; mkdir -p "$CDIR"
  echo '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"notlinch hook prompt"},{"type":"command","command":"/home/u/.local/bin/linch hook prompt"},{"type":"command","command":"'"'C:/a/linch.exe' hook prompt"'"}]}]}}' >"$S"
  ih --remove || return 1
  [[ "$(jq -c '[.hooks.SessionStart[].hooks[].command]' "$S")" == '["notlinch hook prompt"]' ]]
}

# Stubs: cmd.exe answers USERPROFILE=C:\Users\x and CLAUDE_CONFIG_DIR=$2 (unset when empty);
# wslpath -u maps C:\Users\x to $TMP/winhome and C:\cfg to $TMP/wincfg; -m echoes its argument.
win_stubs() {
  mkdir -p "$TMP/pb"
  printf '#!/usr/bin/env bash\ncase "$2" in\n*USERPROFILE*) echo "C:\\\\Users\\\\x\r";;\n*CLAUDE_CONFIG_DIR*) echo "${STUB_CFG:-%%CLAUDE_CONFIG_DIR%%}\r";;\nesac\n' >"$TMP/cmd-stub"
  printf '#!/usr/bin/env bash\nif [[ "$1" == -m ]]; then [[ -n "${STUB_NO_M:-}" ]] && exit 1; echo "$2"; exit; fi\ncase "$2" in\n*cfg*) echo "%s";;\n*) echo "%s";;\nesac\n' "$TMP/wincfg" "$TMP/winhome" >"$TMP/pb/wslpath"
  chmod +x "$TMP/cmd-stub" "$TMP/pb/wslpath"
}

# wih [env assignments...]: install-hook through win_stubs, no LINCH_WIN_* overrides.
wih() {
  env PATH="$TMP/pb:$PATH" HOME="$TMP/home" LINCH_CLAUDE_DIR="$CDIR" LINCH_CMD="$TMP/cmd-stub" \
    LINCH_EXE="$TMP/fake.exe" "$@" "$ROOT/scripts/linch" install-hook >"$TMP/out" 2>&1
}

windows_config_dir_env_wins() {
  reset; fixture; win_stubs; : >"$TMP/fake.exe"
  mkdir -p "$TMP/wincfg" "$TMP/winhome/.claude"; echo '{}' >"$TMP/wincfg/settings.json"; echo '{}' >"$TMP/winhome/.claude/settings.json"
  wih STUB_CFG='C:\cfg' || return 1
  jq -e '.hooks.SessionStart | length == 1' "$TMP/wincfg/settings.json" >/dev/null \
    && [[ "$(jq -c . "$TMP/winhome/.claude/settings.json")" == '{}' ]]
}

windows_unset_config_dir_uses_profile() {
  reset; fixture; win_stubs; : >"$TMP/fake.exe"
  mkdir -p "$TMP/winhome/.claude"; echo '{}' >"$TMP/winhome/.claude/settings.json"
  wih || return 1
  jq -e '.hooks.SessionStart | length == 1' "$TMP/winhome/.claude/settings.json" >/dev/null
}

windows_unconvertible_exe_skips_windows_side() {
  reset; fixture; win_stubs; : >"$TMP/fake.exe"
  mkdir -p "$TMP/winhome/.claude"; echo '{}' >"$TMP/winhome/.claude/settings.json"
  wih STUB_NO_M=1 || return 1
  grep -q 'Windows hooks skipped' "$TMP/out" \
    && [[ "$(jq -c . "$TMP/winhome/.claude/settings.json")" == '{}' ]] && [[ "$(linch_count)" == 2 ]]
}

windows_warns_when_exe_missing() {
  reset; fixture; win_stubs; rm -f "$TMP/fake.exe"
  mkdir -p "$TMP/winhome/.claude"; echo '{}' >"$TMP/winhome/.claude/settings.json"
  wih || return 1
  grep -q "warning: $TMP/fake.exe is missing" "$TMP/out" || return 1
  : >"$TMP/fake.exe"; wih || return 1
  ! grep -q 'fake.exe is missing' "$TMP/out" || return 1
  rm -f "$TMP/fake.exe"; wih --remove
  ! grep -q 'fake.exe is missing' "$TMP/out"
}

check() {
  local name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}

install_warns_when_linch_missing() {
  reset; fixture
  ih || return 1
  grep -q 'missing or not executable' "$TMP/out" && [[ "$(linch_count)" == 2 ]] || return 1
  mkdir -p "$TMP/home/.local/bin"; printf '#!/bin/sh\n' >"$TMP/home/.local/bin/linch"
  ih --remove || return 1
  ! grep -q 'missing or not executable' "$TMP/out" || return 1
  chmod +x "$TMP/home/.local/bin/linch"; ih || return 1
  ! grep -q 'missing or not executable' "$TMP/out"
}

for t in install_warns_when_linch_missing install_adds_both_hooks install_is_idempotent install_preserves_existing_hooks \
  install_creates_backup remove_restores_shape remove_drops_empty_event_and_hooks \
  remove_keeps_user_group_mixed_with_linch remove_without_linch_hooks_is_noop \
  install_keeps_symlink_and_mode lookalike_commands_are_not_linch \
  remove_keeps_user_empty_groups_and_hooks_key backups_are_never_overwritten \
  install_on_missing_file install_rejects_invalid_json install_rejects_unknown_option \
  windows_install_adds_both_hooks windows_second_install_is_noop windows_remove_removes_both_sides \
  windows_missing_dir_is_skipped windows_dir_from_cmd_exe windows_form_is_linch_and_lookalike_is_not \
  windows_config_dir_env_wins windows_unset_config_dir_uses_profile windows_unconvertible_exe_skips_windows_side \
  windows_warns_when_exe_missing; do
  check "$t" "$t"
done

((fails == 0)) || { echo "$fails failed"; exit 1; }
