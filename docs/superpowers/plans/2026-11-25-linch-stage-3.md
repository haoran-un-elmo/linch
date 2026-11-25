# linch Stage 3 Implementation Plan: Claude Code hook

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `cd project; claude` in a fresh Windows Terminal window produces a desktop named `<project>: <session>` with no other action; `/rename` renames the desktop; `linch doctor` reports health plainly.

**Architecture:** Two Claude Code hooks call the Bash front end: a `SessionStart` hook runs `linch hook session-start` (attach this terminal, with the Claude session id and name), and an async `UserPromptSubmit` hook runs `linch hook prompt` (rename the workspace when the session name changed). Both read the hook JSON on stdin, print nothing, never fail, and are time-bounded. Renames are keyed by Claude session id in the daemon, so they need no window handle.

**Tech Stack:** Bash + `jq` (present), the existing `linch.exe`/daemon.

**Spec:** `docs/superpowers/specs/2026-11-25-linch-design.md` ("Session names", "Detached terminals" is Stage 4) and `linch-spec.md` ("Claude Code hook", "`linch install-hook` and `linch doctor`").

## Verified facts (Claude Code docs, 2026-11-25)

- `SessionStart` stdin: `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `source` (`startup|resume|clear|compact|fork`), optional `session_title` (only when a custom title is set). Matcher values = the `source` values.
- `UserPromptSubmit` stdin: common fields + `prompt`, optional `session_title`. No matcher support. A slow hook delays the prompt unless `"async": true`.
- Plain stdout of a hook is injected into Claude's context → hooks must print nothing.
- Config: `hooks.<Event>[] = {matcher?, hooks: [{type: "command", command, timeout (seconds), async?}]}`.
- Hook env has `CLAUDE_CODE_SESSION_ID`, `CLAUDE_PROJECT_DIR`.
- The derived session name (e.g. `linch-86`) is not in hook stdin; it is in `~/.claude/sessions/<pid>.json` (`sessionId`, `name`, `kind`, `cwd`) — undocumented, verified on this machine.

## Global Constraints

- Hooks never print to stdout or stderr, always exit 0, and finish within their timeouts (SessionStart `timeout: 10`; prompt hook `async: true`, `timeout: 10`). Internally bound every external call (`timeout`).
- Only attach for interactive sessions: the session file's `kind` must be `interactive` (skips `claude -p` and SDK runs). Skip `source` = `compact`.
- Session name: `session_title` if present, else session file `name`, else worktree dir name (non-main worktree), else branch, else first 8 chars of the session id.
- Do not call `~/.claude/hooks/session-id.sh` (it prints a systemMessage JSON, not a name).
- `install-hook` preserves every existing key in `~/.claude/settings.json`, writes a timestamped backup first, is idempotent (no duplicate entries), and supports `--remove`. Test it only against temp files; do NOT run it on the user's real settings (the user opts in in the morning).
- Claude-dir override for tests: `LINCH_CLAUDE_DIR` (default `~/.claude`).
- New `Workspace` fields, if any, must be optional/defaulted.

## Review Focus

1. **A non-interactive `claude -p` run inside a terminal** must not move that terminal. Test: Task 2 `hook_skips_non_interactive`.
2. **Hook stdin malformed or missing fields**: silent exit 0, no linch call. Test: Task 2 `hook_ignores_bad_json`.
3. **Daemon down or slow during SessionStart**: hook still returns within its bound, exit 0, no output. Test: Task 2 `hook_is_silent_when_linch_fails` (stub exe exits 1 with stderr text).
4. **`/rename` to a name already used by another workspace**: both desktops keep distinct GUIDs; just a duplicate name. Test: Task 1 `rename_session_updates_name_and_desktop`.
5. **settings.json with existing hooks for the same events** (the user has SessionStart hooks): kept intact and order preserved. Test: Task 3 `install_preserves_existing_hooks`.

---

### Task 1: Rename by Claude session id

**Files:** `src/workspace.rs`, `src/ipc.rs`, `src/daemon.rs`, `src/main.rs`.

**Interfaces — Produces:**
```rust
pub fn rename_session(state: &mut State, ws: &impl WinSys, claude_session_id: &str, session_name: &str) -> anyhow::Result<Option<Workspace>>;
// Live workspace with that claude_session_id → session_name set, name = desktop_name(project, session), desktop renamed if it exists. None if no live match (not an error).
Request::Rename { claude_session_id: String, session_name: String }
// CLI: linch.exe rename --claude-session-id=<id> --session=<name>   (prints the workspace name, or nothing when no match; exit 0 either way)
```
- [ ] Tests: `rename_session_updates_name_and_desktop`, `rename_session_without_match_is_none`, `rename_session_ignores_closed`, `rename_session_blank_name_is_noop`.
- [ ] Implement; `cargo test`; commit `feat: rename workspace by Claude session id`.

### Task 2: `linch hook session-start` and `linch hook prompt`

**Files:** `scripts/linch`, `tests/bash/test_linch.sh` (or a new `tests/bash/test_hook.sh`).

- `linch hook session-start`: read stdin (cap at 64 KB, 2 s read timeout); parse with `jq`; exit silently unless `session_id` and `cwd` exist and `source` ≠ `compact`. Find the session file in `$LINCH_CLAUDE_DIR/sessions/*.json` whose `sessionId` equals `session_id`; require `kind == "interactive"`. Resolve the session name (Global Constraints). `cd` to `cwd` and run the normal attach path with `--session=<name>` and `--claude-session-id=<id>` (fg capture first, as now). All output to /dev/null; whole thing under `timeout 8`; exit 0.
- `linch hook prompt`: same stdin parsing and interactive check; resolve the name; compare with the cache file `${XDG_RUNTIME_DIR:-/tmp}/linch/<session_id>.name`; if different, `linch.exe rename --claude-session-id=<id> --session=<name>` and update the cache. Silent; exit 0; `timeout 5`.
- The attach path in the script already passes `--claude-session-id` support? If not, add it (flag exists on the CLI).

- [ ] Tests (stub exe records args; temp `LINCH_CLAUDE_DIR` with a fake session file): `hook_attaches_with_session_name`, `hook_prefers_session_title`, `hook_falls_back_to_worktree_then_branch_then_id`, `hook_skips_non_interactive`, `hook_skips_compact`, `hook_ignores_bad_json`, `hook_is_silent_when_linch_fails` (stdout and stderr empty, exit 0), `prompt_hook_renames_only_on_change` (two calls same name → one rename; changed name → second rename).
- [ ] Implement; tests + shellcheck; commit `feat: Claude Code hook entry points`.

### Task 3: `linch install-hook`

**Files:** `scripts/linch` (or `scripts/linch-install-hook` sourced/called by it), tests.

- Adds to `$LINCH_CLAUDE_DIR/settings.json`:
  - `hooks.SessionStart += {matcher: "startup|resume|clear", hooks: [{type: "command", command: "$HOME/.local/bin/linch hook session-start", timeout: 10}]}`
  - `hooks.UserPromptSubmit += {hooks: [{type: "command", command: "$HOME/.local/bin/linch hook prompt", timeout: 10, async: true}]}`
  (use the literal expanded home path). Identify linch entries by the command containing `linch hook `.
- Backup to `settings.json.linch-backup-<YYYYmmddHHMMSS>` before writing; write via temp file + `mv`; validate the result with `jq -e .`.
- Idempotent; `--remove` deletes only linch entries (and empty matcher groups it created). Missing settings.json → create `{}` first.
- [ ] Tests on temp dirs: `install_adds_both_hooks`, `install_is_idempotent`, `install_preserves_existing_hooks` (copy of a settings file shaped like the user's: SessionStart with two existing commands, PostToolUse, permissions etc.), `install_creates_backup`, `remove_restores_shape`, `install_on_missing_file`.
- [ ] Implement; tests + shellcheck; commit `feat: linch install-hook`.

### Task 4: `linch doctor`

**Files:** `scripts/linch`, tests.

Checks, one line each, `ok`/`FAIL`/`warn` + a plain fix hint:
1. `linch.exe` exists and runs (`linch.exe ping` within 5 s).
2. Daemon status (`linch.exe status`): hotkey registered? (`warn` + reason otherwise).
3. Run key present (`reg.exe query ... /v linch`).
4. State file readable JSON (`%LOCALAPPDATA%\linch\state.json` via `jq -e`), or absent (`ok`, "no workspaces yet").
5. Hook installed (both entries in settings.json).
6. Inside Windows Terminal (`$WT_SESSION` set) — `warn` if not.
Exit 0 when no FAIL, else 1.
- [ ] Tests with stubs (exe stub, `reg.exe` stub on PATH, temp claude dir): all-ok output; missing hook → FAIL line + hint; daemon down → FAIL.
- [ ] Implement; commit `feat: linch doctor`.

### Task 5: Install and acceptance (automated part)

- [ ] `bash scripts/install.sh`; `linch doctor` (hook line will say not installed — expected).
- [ ] Simulated end-to-end: open a fresh WT window in a temp git repo whose script pipes a fake SessionStart JSON (with a fake interactive session file in a temp `LINCH_CLAUDE_DIR`) into `linch hook session-start` → desktop `<repo>: <name>`; then a prompt-hook JSON with a new `session_title` → desktop renamed. Close the window; clean up. User desktops unchanged.
- [ ] Morning checklist: run `linch install-hook`; open a new terminal, `cd` to a repo, `claude` → desktop named `<repo>: <session>`; `/rename foo` then send a prompt → desktop becomes `<repo>: foo`; `linch doctor` all ok; `linch install-hook --remove` restores settings.
