# linch

Linux Project Sync. Turns each Claude Code session into a Windows virtual desktop workspace: one Windows Terminal window plus at most one Chrome window. Reach any workspace with a Win+Alt+Space palette, and restore closed ones after a reboot.

Built for a terminal-first setup: Windows 11, Windows Terminal running WSL2, Claude Code inside.

## How it works

- **`linch`**: Bash script in WSL. Gathers Linux-side context (cwd, git remote and branch, current PR, Claude session, `$WT_SESSION`, `$WSL_DISTRO_NAME`) and calls `linch.exe`.
- **`linch.exe`**: Rust client for Windows. Talks to the daemon over the named pipe `\\.\pipe\linch`.
- **`linchd.exe`**: background daemon. Owns all window and virtual desktop work, the Win+Alt+Space hotkey and the palette. Started at logon (Run key `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `linch`) or on demand by any client call.
- **State**: `%LOCALAPPDATA%\linch\state.json`, written only by the daemon. Kept on the Windows side so the palette can list closed workspaces before WSL starts.

A workspace is one virtual desktop named `<project>` or `<project>: <session>`. One workspace per session; two worktrees of the same project are two workspaces.

## Requirements

- Windows 11 24H2, build 26100.2605 or later (needed by the `winvd` crate).
- WSL2 with Windows Terminal. Chrome at its default install path.
- `~/.local/bin` on your WSL `PATH`.
- To build: Rust via rustup, with target `x86_64-pc-windows-gnu`, and `mingw-w64` (apt) for the linker.
- Optional: `gh` (PR detection), `jq`.

## Install

Run the installer from a checkout of this repo, inside WSL. It needs `scripts/` even when you don't build.

### From source

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install mingw-w64
bash scripts/install.sh
```

### From prebuilt binaries

No Rust needed. Put `linch.exe` and `linchd.exe` in one folder (for example, copied from `target/x86_64-pc-windows-gnu/release/` on a machine that built them), then pass its WSL path:

```bash
bash scripts/install.sh --prebuilt /mnt/c/Users/me/Downloads/linch
```

### What the installer does

Builds a release (skipped with `--prebuilt`), stops any running daemon, copies `linch.exe` and `linchd.exe` to `%LOCALAPPDATA%\linch\bin\`, registers the Run key, installs `~/.local/bin/linch` and `~/.local/bin/linch-open`, then starts the daemon. Safe to re-run; re-run it to upgrade.

Optional extras:

```bash
linch install-hook      # Claude Code hooks: attach and name workspaces automatically
linch install-browser   # open links in the current workspace's Chrome window
linch doctor            # check the install
```

Undo either with `--remove`.

## Usage

Run from inside a Windows Terminal window:

| Command | What it does |
| --- | --- |
| `linch` | Print usage. |
| `linch attach [project [session]]` | Attach this terminal to a workspace (new desktop if needed). Project defaults to the repo name. A typed project or session marks the name as yours; plain `linch attach` leaves it open to the Claude hook. Any other first word is refused (`linch lsit` suggests `list`). |
| `linch list` | List live and closed workspaces. |
| `linch go <query>` | Switch to the first matching workspace or desktop; restores closed ones. |
| `linch browser <url...>` | Open URLs as tabs in this workspace's Chrome window. |
| `linch close [--all] [query]` | Close the workspace's Chrome window and desktop. `--all` closes the terminal too. |
| `linch config [naming manual\|set\|latest]` | How the Claude hook's names compete with names you set. |
| `linch config marking accent\|wallpaper\|none` | How a workspace's colour is shown (see [Colours](#colours)). |
| `linch color [--session <id>]` | Print this workspace's colour as `#RRGGBB <family> <name>`, for status-line scripts. |
| `linch status` | Daemon PID, hotkey status, state path. |
| `linch doctor` | Check binary, daemon, hotkey, startup, state, hook, browser handler, terminal. |

### Palette

Press **Win+Alt+Space**.

Opens with the desktop you were on before selected, so hotkey + Enter goes back.

- Rows are desktops and workspaces. A row with windows shows their app icons (up to 6, then +N) after a chevron; expanded, it lists the windows under it. Live workspaces are listed A–Z. Type to filter workspaces, desktops and their windows; the best match comes first (name prefix, word start, name, other fields, window titles) and the group headers hide. Up/Down to move, Enter or click to switch.
- Right expands a row to show its windows (Left collapses it, or from a window row selects its row). Searching expands rows that matched only through a window. Enter on a window row, or on a row that matched through a window, switches to its desktop and focuses that window.
- Right on an expanded workspace, a closed workspace or a window row opens a side panel (a row with no windows counts as expanded): **Open in new workspace** and **Move to workspace ›** on a window (not on a workspace's own terminal); **Rename** and **Close** (closes its terminal, Chrome and desktop; the palette stays open) on a live workspace; a closed workspace goes straight to Rename. In Rename, Up/Down move between ‹ Back, the name and the Rename button; Enter renames. Left or Esc goes back: from a Rename picked in the menu to the menu, else to the list.
- **Move to workspace ›** (Right or Enter) opens a second panel, **Move to**, right of the window's actions: the palette widens by one panel, or, at the right edge of a monitor, keeps its size and both panels shift left over the list. Type to filter the other live workspaces, Up/Down to move; Enter or click moves the window there, switches to it and focuses the window. Left at the start of the filter, or Esc, goes back to the window's actions.
- Esc clears the query; on an empty query it hides. Clicking away also hides it.

### Colours

Each workspace gets its own colour from a 20-colour pool grouped into Claude Code's 8 `/color` families. `linch list` shows its name. `linch config marking` picks how it shows on screen:

- `accent` (default): the Windows accent colour (taskbar, window borders) follows the workspace on the current desktop, and goes back to your own accent elsewhere and when the daemon stops.
- `wallpaper`: a solid wallpaper per desktop.
- `none`: not shown.

With the hook installed, a new Claude session is told which `/color <family>` matches its workspace.

### Closing and restoring

Closing a terminal closes its workspace: the desktop is removed and the workspace is listed as closed. Activating a closed workspace restores it: a new terminal in the same distro and directory, and Chrome with its recorded URLs. A closed workspace is forgotten after 7 days (`closed_ttl_days` in `config.json`; 0 keeps them).

## Files

All in `%LOCALAPPDATA%\linch\` (override with `$LINCH_HOME`):

- `state.json`: workspaces.
- `config.json`: settings (`linch config`): `naming`, `marking`, `closed_ttl_days`.
- `daemon.log`: daemon log.
- `wallpapers\`: generated wallpapers (`wallpaper` marking).
- `bin\`: installed binaries.

Override the pipe with `$LINCH_PIPE`. Stop the daemon with `linch.exe shutdown`.

## Development

```bash
cargo build --release                 # default target x86_64-pc-windows-gnu
cargo test                            # unit tests + named-pipe IPC tests (fake desktops)
bash tests/bash/test_linch.sh         # Bash front end, stub linch.exe
```

More Bash tests live in `tests/bash/`. `cargo test -- --ignored` touches real virtual desktops (creates and removes a `linch-test` desktop); run it only on purpose.

See `CLAUDE.md` for source layout and verified platform notes, and `linch-spec.md` for the design brief.
