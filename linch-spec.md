# Linux Project Sync (`linch`): build spec

This is a brief for Claude Code. Build the tool described here on this machine, one stage at a time, testing each stage against the real Windows desktop before moving on.

## Who this is for and why

The user is a developer on Windows who works terminal-first. At any time they have 5-10 Windows Terminal windows open, each running WSL2 (Debian) with a Claude Code session inside. Each session belongs to a project, sometimes several sessions per project in different git worktrees. Each session also has browser context in Chrome: usually a Jira ticket or a GitHub PR.

Switching between sessions currently means hunting for the right terminal and the right Chrome window. The goal is to make each session a self-contained workspace that can be reached in a couple of keystrokes and reopened after a reboot.

The user already uses Windows virtual desktops, so the design builds on them.

The user has ADHD. When you check in, keep it short, ask one question at a time, and stop at the end of each stage so they can test before you continue.

## Concepts

- **Project**: a codebase. Its name defaults to the basename of the current directory (`/home/haoran/code/xyz` is `xyz`).
- **Session**: one Claude Code session in one Windows Terminal window.
- **Workspace**: one Windows virtual desktop holding one terminal window and at most one Chrome window (with any number of tabs). The desktop is named `<project>`, or `<project>: <session>` when a session name is known.

One workspace per session. Two worktrees of the same project are two workspaces.

## Architecture

Three parts:

1. **`linch`**, a Bash script in WSL (install to `~/.local/bin/linch`). It gathers everything only Linux knows (current directory, git details, Claude session details, `$WT_SESSION`, `$WSL_DISTRO_NAME`) and passes it to the Windows binary. It also installs the Claude Code hook and prints the terminal list view.
2. **`linch.exe`**, a Rust binary for Windows. It does everything that touches windows and virtual desktops. It runs in two modes: one-shot subcommands called by the Bash script, and `linch.exe daemon`, a background process that owns the global hotkey and the palette.
3. **A state file** at `%LOCALAPPDATA%\linch\state.json`. Only `linch.exe` writes it, so there is a single writer. It lives on the Windows side because after a reboot WSL is not running yet, and the palette still has to list closed workspaces.

### Why Rust

The user asked for a compiled build and suggested Rust. Rust fits because:

- The `winvd` crate wraps the virtual desktop internals and is, as far as I know, the best-maintained library for them. Verify it supports the installed Windows build before committing to it.
- The result is one small executable with no runtime to install, and it starts fast, which matters because the Bash script calls it on every command.

For the palette UI, use whatever gets a borderless, always-on-top text box with a list working most reliably: `egui`/`eframe` is the first thing to try, raw Win32 controls are an acceptable fallback.

If `winvd` turns out not to work on this Windows build, stop and tell the user; the fallback is a C# tray app using the code from MScholtes' VirtualDesktop project.

### Build environment

Decide between cross-compiling from WSL (`x86_64-pc-windows-gnu` with mingw-w64) and using a Windows-side Rust toolchain called from WSL (`cargo.exe`). Try the cross-compile first because it keeps the repo and the build inside WSL. Install the binary to `%LOCALAPPDATA%\linch\bin\linch.exe`.

## Things to verify before relying on them

I wrote this spec from memory without access to this machine or to current documentation. Check each of these early:

- The Windows version and build (`cmd.exe /c ver`), and that `winvd` works on it.
- The current `winvd` API for: listing desktops, creating, naming, switching, removing, and moving a window to a desktop.
- The window class names for Windows Terminal (expected `CASCADIA_HOSTING_WINDOW_CLASS`) and Chrome (expected `Chrome_WidgetWin_1`).
- That `$WT_SESSION` is visible inside WSL.
- The Claude Code hook system: which event fires at session start and the JSON it passes on stdin. Read the current Claude Code docs for this. The session name comes from the user's existing script, `~/.claude/hooks/session-id.sh`.
- The Claude Code flag for resuming a specific session.
- That Win+Alt+Space can be registered as a global hotkey on this machine.

## State

Illustrative shape; adjust as needed.

```json
{
  "workspaces": [
    {
      "id": "b1f0...",
      "name": "xyz: project-9x",
      "project": "xyz",
      "session_name": "project-9x",
      "status": "live",
      "desktop_guid": "{...}",
      "distro": "Debian",
      "cwd": "/home/haoran/code/xyz",
      "git": {
        "remote": "git@github.com:elmo-software/xyz.git",
        "branch": "feature/abc",
        "pr_number": 223,
        "pr_url": "https://github.com/elmo-software/xyz/pull/223"
      },
      "claude_session_id": "…",
      "wt_session": "…",
      "terminal_hwnd": 123456,
      "chrome_hwnd": 234567,
      "urls": ["https://github.com/elmo-software/xyz/pull/223"],
      "tags": [],
      "last_active": "2026-11-25T10:00:00Z"
    }
  ]
}
```

Window handles do not survive a reboot or a closed window, so reconcile on every command and every time the palette opens:

- A handle that is no longer a valid window is cleared.
- A workspace whose desktop no longer exists, or whose terminal window is gone, becomes `closed`. Keep its record.
- Windows keeps desktops and their names across reboots, but not the windows. When restoring a workspace whose desktop still exists, reuse that desktop instead of creating a duplicate.

## Commands

### `linch [project] [session]`

Run from inside a terminal. Turns the current terminal window into a workspace.

1. Project name is the first argument, or the basename of the current directory if omitted.
2. Find the calling terminal window. The simplest method is to take the foreground window at the moment of the call and confirm it is a Windows Terminal window. If that proves unreliable, set a unique window title with an escape sequence and find the window by title.
3. Create a virtual desktop named `<project>` or `<project>: <session>`, move the terminal window to it, and switch to it.
4. Record the current directory, distro, git remote and branch, PR number and URL if `gh` is installed and finds one (use a short timeout), and the Claude session ID if known.

Running it again from a terminal that already belongs to a workspace updates and renames that workspace. It never creates a second desktop for the same terminal. This matters because the hook and a manual call will both happen.

### `linch browser <url>...`

Opens the URLs in the Chrome window belonging to the current workspace.

- If the workspace has no Chrome window: list existing Chrome windows, launch Chrome with `--new-window`, wait for the new window to appear, move it to the workspace's desktop, and record its handle.
- If it has one: bring that window to the front, then open the URL so it lands there as a tab. Confirm this behaves as expected.
- Record every URL opened this way. Tabs are not visible to Windows, so URLs opened by hand inside Chrome are not tracked. That is an accepted limitation; do not build a Chrome extension.

### `linch list`

Prints the tree, live workspaces first, then closed ones:

```
xyz  (/home/haoran/code/xyz)
  project-9x    PR #223    terminal + chrome
project2  (/home/haoran/code/project2)
  workspace-1              terminal
  workspace-2              terminal + chrome
closed
  oldproj: fix-login       PR #198
```

### `linch go <query>`

Switches to the best-matching workspace, restoring it if it is closed. Same matching as the palette.

### `linch close [query]`

Closes a workspace: closes its Chrome window, removes the desktop, and marks the record `closed`. Windows moves any remaining windows to the neighbouring desktop, so the calling terminal survives. Ask the user whether they also want an option that closes the terminal.

### `linch install-hook` and `linch doctor`

`install-hook` adds the Claude Code hook (below). `doctor` checks the binary, the daemon, the hotkey registration, the state file, and the hook, and reports each plainly.

### `linch.exe daemon`

Background process owning the hotkey and palette. Add it to Windows startup (Startup folder shortcut or the per-user Run key). Only one instance may run.

## The palette

Win+Alt+Space opens a small centred box, in the style of macOS Spotlight: a text field with a list of matches beneath it.

- If the hotkey cannot be registered, say which step failed so `linch doctor` can report it.
- Match what the user types against workspace name, project, session name, path, branch, PR number, URLs, and tags. Typing `Proj` should find `ProjectA` and `ProjectB`; typing `223` should find the workspace for PR #223. Simple fuzzy or substring matching is enough.
- Show live workspaces first, most recently active at the top, then closed ones, visibly marked as closed.
- Up/Down moves the selection, Enter or a mouse click activates it, Esc or losing focus dismisses the box.
- Activating a live workspace switches to its desktop and focuses its terminal.
- Activating a closed workspace restores it.
- It must open fast enough to feel instant. Keep the daemon resident; do not spawn a process per keypress.

## Restoring a closed workspace

1. Reuse the workspace's desktop if it still exists; otherwise create and name it. Switch to it.
2. Open a new terminal window at the saved directory, along the lines of `wt.exe -w new wsl.exe -d <distro> --cd <cwd>`. Capture the new window's handle the same way as for Chrome and make sure it is on the right desktop.
3. If the workspace has saved URLs, reopen them in a new Chrome window on that desktop.
4. Resuming the Claude Code session itself is optional and off by default. If the user turns it on, start Claude Code in the new terminal with the saved session ID.

## Claude Code hook

`linch install-hook` registers a session-start hook that runs `linch` so every new Claude Code session becomes a workspace automatically.

- The hook passes the project (from the current directory) and a session name, giving a desktop named `<project>: <session>`.
- The user wants readable session names like `project-9x`, and already has a script that extracts the session name: `~/.claude/hooks/session-id.sh`. Read that script first to learn what input it expects and what it prints, then call it from the hook; do not reimplement it. If the script is missing or returns nothing, fall back in this order: worktree directory name when in a non-main worktree, then branch name, then a short form of the session ID.
- The hook must never slow down or break a session: short timeouts, and always exit successfully even if `linch` fails.
- Editing the user's Claude Code settings must preserve everything already there.

## Stages

Stop after each stage, tell the user what to try, and wait for them.

**Stage 1: workspaces from the terminal.**
`linch [project] [session]` and `linch list`, with the state file and reconciliation.
Done when: running `linch` in a terminal creates a named desktop, moves that terminal there, and switches to it; running it again does not create a second desktop; `linch list` shows it; closing the terminal makes it show as closed.

**Stage 2: the palette.**
The daemon, the hotkey, searching and switching between live workspaces, and startup registration.
Done when: Win+Alt+Space opens the box from any desktop, typing filters the list, and Enter lands on the right desktop with the terminal focused.

**Stage 3: Claude Code hook.**
`linch install-hook`, session names, `linch doctor`.
Done when: `cd project; claude` in a fresh terminal produces a desktop named `<project>: <session>` with no other action.

**Stage 4: browser and restore.**
`linch browser`, `linch go`, `linch close`, and restoring closed workspaces from the palette.
Done when: after a reboot, Win+Alt+Space lists the previous workspaces, and choosing one brings back a terminal in the right directory and Chrome on the saved URLs, on a correctly named desktop.

## Out of scope for now

- A Chrome extension or any tab-level tracking.
- Container windows that visually join the terminal and Chrome.
- A UI for tags and groups. Keep the `tags` field in the state so this can be added later.
- Renaming the tool. "Linux Project Sync" and `linch` are working names.
