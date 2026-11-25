# linch: design

Source brief: `linch-spec.md`. This document records what was decided on top of it. Where they differ, this document wins.

## Intent

The user runs 5-10 Claude Code sessions at once, each in its own Windows Terminal window under WSL2 (Debian), usually with a Jira ticket or GitHub PR in Chrome. Switching sessions means hunting for windows. `linch` makes each session a named Windows virtual desktop, reachable in a couple of keystrokes (Win+Alt+Space palette), and restorable after a reboot.

The user has ADHD: low-friction, fast, no surprises. Build in stages; stop after each for testing on the real desktop.

## Goals

- One virtual desktop per session, named `<project>` or `<project>: <session>`, created automatically when Claude Code starts.
- A palette that reaches every workspace and every other virtual desktop.
- After a reboot: reopen a terminal in the right directory and Chrome with a URL or two, on a correctly named desktop.

## Non-goals

- Resuming the Claude Code session itself on restore (optional, off by default, later).
- Tab-level Chrome tracking, Chrome extensions, container windows, tag/group UI (keep `tags` in state).
- Managing desktops linch did not create.

## Anti-goals

- Slowing or breaking a Claude Code session. Hooks have short timeouts and always exit 0.
- Touching unmanaged desktops (today: CF, Salary, Documents): never rename, remove, or record them.
- Two desktops for one terminal window.
- Empty workspace desktops piling up.

## Constraints (verified 2026-11-25)

- Windows 11 build 26200.9974. `winvd` 0.0.49 (needs 26100.2605+) lists desktops, names and GUIDs on this build. Create/rename/switch/remove/move-window not yet verified.
- Rust 1.100.0, cross-compiled from WSL to `x86_64-pc-windows-gnu` with mingw-w64. The `.exe` runs from WSL via interop.
- `$WT_SESSION` and `$WSL_DISTRO_NAME` are visible in WSL.
- Claude Code writes `~/.claude/sessions/<pid>.json` with `sessionId`, `cwd`, and `name` (e.g. `linch-86`, `nameSource: "derived"`). `/rename` changes `name`.

## Approaches: who writes the state file

The background process (daemon) must update state when a terminal window closes, so the one-shot CLI and the daemon would both write.

1. **Both write, with a file lock.** CLI works without the daemon; fits Stage 1 having no daemon. Cost: locking, daemon must reload on change.
2. **Daemon is the only writer; CLI starts it on demand.** No races, one in-memory state. Cost: every command depends on the daemon; Stage 1 must build a minimal daemon.
3. **CLI only, no daemon watching.** Rejected: cannot remove a desktop the moment its window closes.

**Picked: 2** (user's call). If the daemon isn't running, the caller starts it, waits until it accepts connections, then sends the request.

## Architecture

```
WSL                         Windows
linch (bash) ──► linch.exe <cmd> ──named pipe──► linch.exe daemon ──► state.json
                 (thin client)                   (sole writer, winvd, hotkey, palette)
```

- **`linch` (bash, `~/.local/bin/linch`)**: gathers cwd, distro, git remote/branch, PR via `gh` (short timeout), Claude session ID/name, `$WT_SESSION`. Calls `linch.exe`.
- **`linch.exe <cmd>` (client)**: captures the foreground window handle *at call time* (before anything else can steal focus), connects to the daemon's named pipe, sends one JSON request, prints the response.
  - Daemon not running: spawn `linch.exe daemon` detached, retry connect for up to ~3 s, then fail with a plain error.
- **`linch.exe daemon`**: single instance (named mutex). Owns `%LOCALAPPDATA%\linch\state.json` (atomic write: temp file + rename). Watches window destruction, owns the hotkey and palette (Stage 2).
- Binary installs to `%LOCALAPPDATA%\linch\bin\linch.exe`.

## Behaviour decisions

### Project name
- Project is the git repo name, also inside a worktree or subfolder: the basename of the main worktree (parent of `git rev-parse --git-common-dir`). Outside git: basename of cwd. First argument to `linch` overrides. (User's call.)

### Workspace identity
- A live workspace is keyed by its terminal window handle. Calling `linch` from a window that already has a workspace updates and renames it. Last call wins.
- Tabs: two sessions as tabs in one window share one workspace; the later session renames it. The user keeps tabs to one project.
- Matching closed records: a session whose Claude session ID matches a closed record (e.g. `claude --resume`) revives that record. Otherwise a new workspace replaces any closed record with the same cwd, so the closed list doesn't fill with near-duplicates. *(Builder's call.)*

### Detached terminals
- After `linch close` without `--all`, the terminal's window handle is marked detached. Hooks ignore detached windows; only a manual `linch` from that window re-attaches it. The mark is dropped when the window closes. (User's call.)

### Session names
- linch reads the name from `~/.claude/sessions/*.json` (match on `sessionId`) instead of calling `~/.claude/hooks/session-id.sh`, which prints a `systemMessage` JSON, not a bare name. *(Builder's call, proposed to the user, not objected to.)*
- Fallbacks when no name: worktree directory name (non-main worktree), then branch, then short session ID.
- Rename sync: a `UserPromptSubmit` hook checks the name cheaply and calls `linch` only when it changed. *(Builder's call, proposed to the user, not objected to.)*

### Unmanaged desktops
- The palette lists them, read live from Windows each time it opens, marked as unmanaged. Choosing one only switches to it. No record is kept.

### Terminal window closes
- Daemon detects it, marks the workspace `closed` (record kept), and removes the desktop **if nothing else is on it**. Anything else there keeps the desktop alive.

### `linch close [query] [--all]`
- Default: close the workspace's Chrome window, remove the desktop, mark `closed`. Terminal falls to the neighbouring desktop.
- `--all`: also close the terminal window (ends the Claude session).

### After a reboot
- Workspace desktops that existed at shutdown are kept; they are the workspaces the user had open. Their records reconcile to `closed`, and restore reuses the desktop by GUID. *(Builder's call.)*
- Windows Terminal or Chrome may reopen their own windows on startup. Detecting and adopting these instead of opening duplicates is a Stage 4 concern.

### Restore (palette or `linch go`)
1. Reuse the desktop by GUID if it still exists (e.g. after reboot), else create and name it. Switch to it.
2. `wt.exe -w new wsl.exe -d <distro> --cd <cwd>`; find the new window by diffing the window list; move it to the desktop if needed; record its handle.
3. Reopen saved URLs in a new Chrome window on that desktop. The PR URL found by `gh` is saved automatically as a restore URL. *(Builder's call.)* Chrome profile and other details are settled with the user in Stage 4.

### Palette
- As in the spec (centred, borderless, always on top; text field + list; Up/Down, Enter/click, Esc/focus-loss).
- Order: live workspaces (most recent first), unmanaged desktops, closed workspaces.
- Trap: showing a hidden window can switch Windows to the desktop the window was created on. Pin the palette window to all desktops (`winvd` supports pinning).
- UI: try `egui`/`eframe` first; raw Win32 is the fallback.

### Startup
- Daemon registered in the per-user Run key. *(Builder's call.)*

## Stages (revised)

1. **Workspaces from the terminal**: bash script, client, minimal daemon (pipe, state, reconciliation, window-close watching), `linch [project] [session]`, `linch list`.
   Done when: `linch` creates a named desktop, moves the terminal there and switches; a second call renames, never duplicates; `linch list` shows it; closing the terminal marks it closed and removes the empty desktop.
2. **Palette**: hotkey, palette, unmanaged desktops, Run-key registration.
3. **Claude Code hook**: `install-hook` (preserves existing settings), session names, rename sync, `doctor`.
4. **Browser and restore**: `browser`, `go`, `close [--all]`, restore.

## Still to verify on this machine

- `winvd` create/rename/switch/remove/move-window/pin on build 26200.
- Window classes: `CASCADIA_HOSTING_WINDOW_CLASS`, `Chrome_WidgetWin_1`.
- Foreground window at call time is the calling terminal, including when run from a hook.
- Claude Code hook events and stdin JSON (SessionStart sources: startup/resume/clear; UserPromptSubmit).
- Win+Alt+Space is free to register.

## Left to the builder

- IPC message format and pipe name.
- How the daemon watches window destruction (WinEvent hook vs polling).
- Fuzzy matching algorithm (substring is enough).
- `linch list` formatting details beyond the spec example.
