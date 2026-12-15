# Windows sessions, Apps list and Desktop 1 — design

## Intent

The user now works on .NET projects too: Claude Code runs natively on
Windows, in PowerShell (usually admin) inside Windows Terminal. Those
sessions should get workspaces like WSL ones. Starting work should also not
need a terminal first: the palette should launch a terminal, Chrome or VS
Code straight onto a new desktop. And a window should be easy to send back
to Desktop 1.

linch is judged by key count (see the keystroke-first rule in project
memory): every new action is one key from where the user already is.

## Goals

1. **Windows Claude sessions.** Claude starting in a Windows Terminal tab on
   Windows (PowerShell, admin or not) attaches that terminal like the WSL
   hook does: new named desktop, renamed on each prompt, restorable after
   reboot by reopening the same WT profile in the same folder.
2. **Apps list in the palette.** On the main list, Left opens an Apps list;
   the search box filters it. Entries: every non-hidden Windows Terminal
   profile, **New Chrome window**, **VS Code**. Enter launches the app on a
   new desktop as a new workspace and switches there.
3. **A terminal becomes the controller.** A terminal launched from Apps is
   the workspace's terminal from the start; Claude starting in it reuses the
   workspace (renames it, no new desktop). A terminal opened by hand on an
   app-only desktop (Chrome, VS Code) joins that workspace as its terminal
   when Claude starts in it or `linch attach` runs there.
4. **Default terminal setting.** `config.json` key `terminal`: `wsl`
   (default) or a WT profile name. Set with
   `linch config terminal <wsl|profile name>`; `linch config` shows it.
5. **Desktop 1 in `Move to`.** The `Move to` panel gets a **Desktop 1** row.
   Enter moves the window there and follows it (switch + focus), as moving to
   a workspace does.

## Non-goals

- Restoring app-only workspaces. A Chrome- or VS Code-only workspace closes
  when its app window closes and is then forgotten (no Closed row).
- Restoring VS Code at all, or remembering its folder.
- Apps beyond WT profiles, Chrome and VS Code (no Start-menu search, no
  config list). The Apps list is built so more kinds can be added later.
- A separate "(Admin)" variant of a profile. Admin is whatever the WT
  profile says (`"elevate": true`); the user's "Windows PowerShell" profile
  already has it.
- Adopting a hand-opened terminal the moment it appears (rejected: linch
  doesn't know its folder or shell until something runs in it).
- A Settings screen in the palette (naming, marking, terminal, expiry). The
  user wants it, as its own design after this work lands; it will reuse
  the Apps list's mode switch.
- Changing the default terminal from the palette (rejected: a "Make
  default" action on an Apps row is a bad interface; the Settings screen
  will own it).
- Any `profile.ps1` integration. At most an optional `Set-Alias linch ...`.

## Anti-goals

- Hand-opened terminals on a desktop that already has a terminal must keep
  today's behaviour (Claude there gets its own new desktop).
- WSL workspaces and their restore must not change. Existing `state.json`
  must load unchanged.
- An elevated `linch.exe` (run by an admin Claude's hook) must never start
  the daemon: an elevated daemon would own the palette and the Run-key
  daemon would then fail on the pipe.

## Verified on this machine (2026-12-15)

- A non-elevated process can move an elevated WT window between desktops
  (`winvd`), post it messages, read its icon (`WM_GETICON`) and focus it.
  WT windows are owned by a non-elevated host even for admin tabs. Throwaway
  check: `examples/elevated_spike.rs` (not committed). linch needs no
  admin-specific handling for window work.
- Claude Code is installed natively: `C:\Users\haoran.un\.local\bin\claude.exe`.
  Its `%USERPROFILE%\.claude\settings.json` already runs other hooks through
  `sh` (Git Bash).
- WT settings: `%LOCALAPPDATA%\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json`
  (JSON with comments; `jq` rejects it). Default profile Debian. Profiles
  include "Windows PowerShell" (`"elevate": true`), "PowerShell" (pwsh),
  "Command Prompt", Azure Cloud Shell; some are hidden.
- WT sets `WT_PROFILE_ID` (profile GUID) and `WT_SESSION` in every tab
  (seen in WSL; assumed the same in PowerShell, to check in stage 2).
- VS Code (user install): `%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe`.
  Its windows are `Chrome_WidgetWin_1`; the process image tells them apart
  (as `WinSys::is_chrome_window` does for Chrome).
- `%USERPROFILE%\.claude\sessions\` exists but was empty while a Windows
  Claude session was running, so the WSL hook's "is this an interactive
  session" check (session files) may not carry over.

## Approaches (chosen with the user)

1. **Windows hook: Rust `linch.exe hook session-start|prompt`** (chosen)
   reads Claude's hook JSON from stdin and gathers the context itself.
   Rejected: running `scripts/linch` under Git Bash (needs `jq` and `/proc`,
   missing or unreliable there).
2. **Terminal model: extend** (chosen). A workspace's shell is either WSL
   (distro + Linux cwd, as today, the serde default) or a WT profile (GUID,
   name, Windows cwd). Restore of the latter: `wt.exe -w new -p <guid> [-d <cwd>]`.
   Rejected: treating every workspace as a WT profile (rewrites the working
   WSL restore).
3. **App-only workspaces: one optional app-window field** (chosen). A
   workspace is alive while its terminal exists, or, with no terminal,
   while its app window exists. Rejected: a separate record kind (every
   list, search and close path would need to know it).
4. **Apps list: a mode of the main list** (chosen). Left swaps the list's
   rows for app rows and the search box filters them. Rejected: a `Move to`
   style side panel (the main search box would not be the filter).

## Design

### State

- `Workspace` gains a shell description: WSL (today's `distro` + `cwd`) or
  WT profile (`guid`, `name`, Windows `cwd`, possibly empty). Old records
  read as WSL.
- `Workspace` gains `app_hwnd` (the app window an app-only workspace lives
  by) and its kind (Chrome, VS Code). A Chrome app window is also recorded
  as `chrome_hwnd`, so `linch browser` and the link handler use it.

### Liveness and closing

- The daemon tick: a live workspace with a terminal is unchanged. A live
  workspace with no terminal closes when its app window is gone or is no
  longer on the workspace's desktop (moved by linch or by hand). Closing an
  app-only workspace drops its record and removes its desktop if empty
  (never the first desktop).
- Palette **Close** on an app-only workspace sends `WM_CLOSE` to the app
  window, removes the desktop and drops the record.
- Once a terminal joins, the workspace is an ordinary one: the terminal
  keeps it alive, restore reopens the terminal and the recorded Chrome URLs.

### Attach (both hooks and manual `linch attach`)

`pick_record` order becomes:

1. the record owning this terminal (today);
2. **new:** a live workspace with no terminal whose desktop is the one this
   terminal is on: the terminal joins it;
3. a closed record for this Claude session (today);
4. the most recent closed record for this cwd (today).

When a terminal joins under rule 2 and a Closed record exists for the same
Claude session, that Closed record is merged in (its URLs added, its colour
and name kept if the joined workspace's name is `Detected`) and deleted, so
the session never has two rows. (Claude's call.)

Attach records the shell from its source: WSL hook/`linch attach` sets WSL
(distro, cwd); the Windows hook sets WT profile (from `WT_PROFILE_ID`, the
profile's name looked up in WT settings, cwd from the hook input).

### Windows hook (`linch.exe hook session-start|prompt`)

- Same behaviour as `hook_main` in `scripts/linch`: read the hook JSON
  (bounded, with a timeout), validate `session_id` and `cwd`, skip
  `source: compact`, skip when `WT_SESSION` is unset, read the foreground
  window first, resolve the name (session title, else session file name,
  else linked-worktree dir, else branch, else id prefix), attach with
  `--from-hook` on session start, rename-if-changed on prompt (cache under
  `%TEMP%\linch\`), print the `/color` system message on attach, log one
  line per run, never fail the hook (exit 0).
- Project and git info come from `git.exe` in the cwd; PR info from `gh`
  only if it is on PATH (else skipped).
- An elevated `linch.exe` connects to the daemon but never spawns it; if
  the daemon is not running it logs and exits 0.
- `linch install-hook` (run in WSL) also installs the two hooks into the
  Windows Claude settings when that file exists (backup first, same
  `is_linch` matching); `--remove` removes both; `linch doctor` checks both.
  The command runs under Git Bash `sh`, so the exe path must be quoted to
  survive it.
- `linch.exe attach` with no flags works from any Windows shell (gathers
  cwd, profile and git itself), for manual use in PowerShell.

### Apps list (palette)

- **Opening:** on the main list, Left with the caret at the start of the
  query collapses if the selected row has something to collapse (today);
  otherwise it opens Apps. The footer shows `← Apps` or `← Collapse` for
  what Left will do. Apps slides in from the left (mirror of the right-side
  panels; instant when animations are off).
- **In Apps:** the search box filters app rows (same ranking as the main
  list); Up/Down select; Enter launches; Right (with the caret at the end of
  the query, where it normally is) closes Apps and slides back to the
  workspace list; Esc does the same. Footer: `↑↓ Select`, `Enter Open`,
  `→ Back`, `Esc Back`.
- **Rows:** the default terminal (setting `terminal`) first, the other
  non-hidden profiles in WT's order, then **New Chrome window**, then **VS Code**.
- **Launch (daemon, new request):** create a desktop named after the app
  (profile name, "Chrome", "VS Code"), assign a colour, switch there,
  launch, wait for the new window and move it there (`open_window`), focus
  it, show the toast. Terminal: `wt.exe -w new -p <guid>` (no `-d`: the
  profile's own starting directory); the workspace records it as its
  terminal and the profile as its shell, `name_source = Detected` (so the
  Claude hook renames it under the default naming mode). Chrome:
  `--new-window`. VS Code: `Code.exe -n`.
- Elevated profiles are the exception: the user is moving their default
  PowerShell profile to non-admin. They must still work, but the common
  path is a non-elevated launch.
- An elevated profile shows a UAC prompt before its window appears, for as
  long as the user leaves it. The worker must not block on it (hooks, the
  tick and the palette all wait on the worker): the launch request returns
  once the desktop exists and the app is started, and the daemon tick
  adopts the new window when it appears, moving it to the desktop if
  needed. If no window appears within a deadline (UAC declined), the
  workspace is dropped and its empty desktop removed. Restore of an
  elevated profile follows the same pattern. (Builder's call: the
  deadline, and how pending launches are recorded.)
- A terminal launched from Apps that closes before anything attached from
  it (no Claude, no `linch attach`) is dropped like an app-only workspace:
  it has nothing to restore beyond a blank profile. (Claude's call.)

### Default terminal

- `config.json` `terminal`: `wsl` (default) or a WT profile name; an unknown
  profile is reported by `linch config` and `linch doctor` and treated as
  `wsl`. The daemon rereads it per request, like the other keys.
- Used wherever linch opens a terminal on its own: "Open in new workspace"
  on a non-terminal window (which keeps opening a terminal beside Chrome,
  in the PR's repo when there is one). `wsl` is today's behaviour:
  `wsl.exe` with the distro of the most recent WSL workspace, `--cd` the
  repo or `~`. A profile opens `wt.exe -w new -p <guid> [-d <cwd>]`, with
  the repo's Windows path when the PR's checkout is a Windows one, else no
  `-d`.
- The Apps list puts this terminal's row first.

### Desktop 1 in `Move to`

- First row of the `Move to` panel, always present, matched by typing
  "desktop" or "1"; label "Desktop 1" (the first desktop has an empty name).
- Enter moves the window to the first desktop, switches there and focuses
  it. Same refusals as today (a live workspace's terminal can't be moved). A
  Chrome window leaves any workspace that recorded it; an app-only
  workspace's app window leaving closes that workspace.

## Stages

Each stage ends with the user testing on the real desktop.

1. Desktop 1 in `Move to`.
2. Windows Claude hook: shell model, `linch.exe hook`, adoption-free attach
   from Windows, install-hook/doctor for the Windows settings, restore of
   WT-profile workspaces.
3. Apps list with WT profiles (palette mode, launch request); `terminal`
   setting.
4. Chrome and VS Code as app-only workspaces; terminal joins an app-only
   workspace (attach rule 2); liveness and Close for app-only workspaces.

## Left to the builder

- "Open in new workspace" stays as it is for Chrome (terminal beside it);
  only its terminal follows the `terminal` setting. (User's call.)
- Field names and serde layout for the shell and app-window fields.
- How to tell an interactive Windows Claude session from `claude -p` / SDK
  runs (session files looked empty; check what the hook input and
  `~/.claude` offer), as long as non-interactive runs never attach.
- Parsing WT's JSON-with-comments (unpackaged/preview WT installs may be
  ignored), and how `~`-form paths display for Windows cwds.
- The toast text for Desktop 1 and for app launches.
- Icons on app rows (app icon or letter tile).
- Timeouts for the UAC wait.
- Update `CLAUDE.md` (layout, verified facts) as each stage lands.
