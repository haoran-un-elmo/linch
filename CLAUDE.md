# CLAUDE.md

Guidance for Claude Code in this repository.

## What this is

`linch` (working name, "Linux Project Sync"): turns each Claude Code session into a Windows virtual desktop workspace (one Windows Terminal window + at most one Chrome window), reachable via a Win+Alt+Space palette and restorable after reboot.

Full brief: `linch-spec.md`. Read it before making design decisions.

## Architecture

- `linch` — Bash script in WSL (installs to `~/.local/bin/linch`). Gathers Linux-side context (cwd, git, Claude session, `$WT_SESSION`, `$WSL_DISTRO_NAME`) and calls `linch.exe`.
- `linch.exe` — Rust binary for Windows (installs to `%LOCALAPPDATA%\linch\bin\linch.exe`). Owns all window and virtual desktop work. Modes: one-shot subcommands, and `daemon` (the daemon in the foreground, with the palette and Win+Alt+Space hotkey).
- `linchd.exe` — GUI-subsystem daemon (same dir as `linch.exe`): Win+Alt+Space hotkey + palette (type to filter, Up/Down, Enter/click activates, Right opens a side panel with the row's actions or rename, Esc/blur hides). The client spawns it if present. Started at logon via Run key `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `linch`.
- State — `%LOCALAPPDATA%\linch\state.json`. Single writer: `linch.exe`.

## Working rules

- Build in stages (see spec "Stages"). Stop after each stage so the user can test on the real desktop.
- User has ADHD: short check-ins, one question at a time.
- Verify Windows/winvd/Claude Code behaviour on this machine; don't trust the spec's assumptions.

## Tooling

Verified 2026-11-25 on this machine:

- Windows 11, build 26200.9974. Debian 13 (trixie) in WSL2.
- Rust 1.100.0 via rustup (`rustup update stable` to refresh).
- Cross-compile from WSL: target `x86_64-pc-windows-gnu`, linker `x86_64-w64-mingw32-gcc` (apt `mingw-w64`).
- Build: `cargo build --release --target x86_64-pc-windows-gnu`. The `.exe` runs directly from WSL via interop.
- `winvd` 0.0.49 (needs Win11 24H2 26100.2605+). Read-only spike (list desktops, names, GUIDs) works on this build.
- Also present: `gh`, `jq`, `wt.exe`, Chrome at `C:\Program Files\Google\Chrome\Application\chrome.exe`.
- `$WT_SESSION` and `$WSL_DISTRO_NAME` are visible inside WSL.
- Spike (`examples/spike.rs`, 2026-11-25): all `desktops` checks PASS (create, rename, move window, switch, remove, count restored; CF/Salary/Documents untouched). Desktop 1 has an empty name `""`. winvd prints `Retry the function after ComNotInitialized` once on first call; harmless.
- Foreground check: `spike fg` reports the class of `GetForegroundWindow()`; needs manual run from Windows Terminal (expect `CASCADIA_HOSTING_WINDOW_CLASS`). Not verified from an unattended session.
- Daemon spawn: `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB` with null stdio works (no BREAKAWAY fallback needed). Child survives parent exit and killing the whole `wsl.exe` tree.
- Daemon spawn uses raw `CreateProcessW` with `bInheritHandles = FALSE` (`src/client.rs`). Trap: spawning with `std::process::Command` (always inherits handles) makes a WSL caller's pipe or `$(...)` block until the daemon exits. With the current spawn, clients can be piped and substituted freely (`linch.exe ping` cold-starts the daemon in <0.5 s under `$(...)` and `| cat`).
- Running a debug `linch.exe` from the WSL filesystem costs ~2 s per process start (image load over `\\wsl.localhost`); a copy on `C:` starts in ~0.2 s. Time things from a `C:` copy.
- Windows binaries launched from WSL show Windows paths via `\\wsl.localhost\...`; `tasklist.exe /FO CSV /NH` is the reliable way to check a PID.
- `winvd::get_desktop_by_window` always fails with `WindowNotFound` for some UWP core windows (Settings, Windows Input Experience). `windows_on_desktop` skips only that error; any other lookup error, or every lookup failing, fails the call (desktop kept).
- While the workstation is locked, `GetForegroundWindow()` is the lock screen (`Windows.UI.Core.CoreWindow`), so `linch` refuses to attach. Unattended end-to-end runs must target the window by hwnd (`linch.exe attach --hwnd=N ...`) instead of relying on focus.
- Removing the current desktop leaves the view on the previous desktop (Windows picks it, not linch).
- GDI faces (checked 2026-11-27 with `GetTextFaceW`): `Segoe UI Variable Text`, `Segoe Fluent Icons` and `Segoe MDL2 Assets` are installed. Weight 600 on `Segoe UI Variable Text` (or `Segoe UI`) gives Bold (700); semibold needs the face `Segoe UI Variable Text Semibold` (`Segoe UI Semibold`). An unknown face silently maps to Arial, so `draw.rs` compares the selected face before using one.
- No comctl32 v6 manifest, so the EDIT ignores `EM_SETCUEBANNER` (returns 0, checked 2026-11-27); the palette's search box paints its cue itself (`win32.rs` `paint_cue`).
- `Chrome_WidgetWin_1` is shared by Chromium/Electron apps (seen 2026-11-26: Claude desktop, VS Code, Slack beside Chrome). `WinSys::is_chrome_window` also requires the owning process image to be `chrome.exe` (`QueryFullProcessImageNameW`); read-only check: `cargo test --lib real_chrome_windows_are_chrome_exe -- --ignored --nocapture`.

Verified 2026-11-27 on this machine:

- Accent: uxtheme `GetUserColorPreference` (by name) and `SetUserColorPreference` (ordinal 122 only, undocumented); struct `{start, accent}` COLORREFs. Set applies in ~15-30 ms; taskbar and window borders change (ColorPrevalence on). Windows derives its own start colour from a set accent, so the checks that decide whether the accent on screen is linch's (`capture_own`, `restore_own`) compare only the accent field; the apply check in `follow` compares the whole pair. Chrome follows the accent only when its own "use device colours" setting is on. Safe ignored round-trip check (writes the current accent back unchanged): `cargo test --lib real_accent_round_trips -- --ignored --nocapture`.
- Wallpaper is locked by IT here (ManageEngine UEMS, `NoChangingWallPaper = 1`): `winvd` `set_wallpaper` returns Ok and reads back, but nothing shows. Wallpaper mode is untested on this machine.

## Build, test, install

- `cargo build --release` — default target is `x86_64-pc-windows-gnu` (`.cargo/config.toml`).
- `cargo test` — unit tests plus `tests/daemon_ipc.rs` (real named pipe, fake `WinSys`). Test binaries are Windows `.exe`s run through WSL interop, so test paths are Windows paths.
- `cargo test -- --ignored` — touches the real virtual desktops (creates, renames and removes a `linch-test` desktop). Run only on purpose.
- `bash tests/bash/test_linch.sh` — tests the Bash front end against a stub `linch.exe`.
- `bash tests/bash/test_hook.sh`, `bash tests/bash/test_install_hook.sh`, `bash tests/bash/test_doctor.sh` — tests for `linch hook`, `linch install-hook` and `linch doctor` (stub exe, temp Claude dir).
- `bash tests/bash/test_open.sh`, `bash tests/bash/test_install_browser.sh` — tests for `linch-open` and `linch install-browser` (stub `reg.exe`/`cmd.exe` via `$LINCH_REG`/`$LINCH_CMD`, temp `HOME`). Never run `linch install-browser` for real in tests: it edits HKCU and `~/.zshrc`/`~/.bashrc`.
- `bash scripts/install.sh` — builds release, stops the old daemon, copies `linch.exe` and `linchd.exe` to `%LOCALAPPDATA%\linch\bin\`, registers the Run key, installs `~/.local/bin/linch` and `~/.local/bin/linch-open`, then pings (starting the daemon). Safe to re-run.
- Runtime files in `%LOCALAPPDATA%\linch\` (override with `$LINCH_HOME`): `state.json`, `config.json`, `daemon.log`. Pipe `\\.\pipe\linch` (override with `$LINCH_PIPE`).
- `linch.exe status` prints `daemon pid N, hotkey: <registered Win+Alt+Space | failed: reason>, state: <path>`. `linch go <query>` activates the first palette match.
- `linch.exe shutdown` stops the daemon; any other client call starts it on demand.
- `linch config marking accent|wallpaper|none` sets how a workspace's colour is shown (`config.json`, default `accent`). `linch color [--session <claude session id>]` prints `#RRGGBB <family> <name>` for the calling workspace (for status-line scripts).

## Layout

- `scripts/linch` — Bash front end (`@LINCH_EXE@` is filled in by the installer; `$LINCH_EXE` overrides it).
- `scripts/install.sh` — installer. `scripts/linch-open` — `$BROWSER` shim (`@LINCHD_EXE@` filled in by the installer): runs `linchd.exe open <url>` in the background, else Chrome.
- `src/main.rs` — CLI (`attach`, `fg`, `list`, `go`, `status`, `browser`, `close`, `config`, `color`, `daemon`, `shutdown`, `ping`); reads the foreground window first. `scripts/linch` calls `fg` before any git/gh work and passes the result as `attach --hwnd=N` (and `browser`/`close --hwnd=N`). The hook's attach adds `--from-hook`.
- `src/client.rs` — pipe client (reply timeout 10 s; 45 s for `Go`/`Activate`/`Restore`/`Browser`/`Close`/`Open`/`NewWorkspace`, which may launch or close windows), daemon spawn, and `open_link` (the `linchd.exe open` client: falls back to plain Chrome only if the daemon is unreachable or replies not ok, never on a reply timeout). `src/daemon.rs` — pipe server, log, and the worker thread that alone owns the `WinSys` and state (winvd COM objects are per-thread); it serves requests via `Dispatch` and closes dead terminals every 1 s. Until a startup `reconcile` succeeds (Explorer may not be ready at logon) it retries `reconcile` instead, which also removes the empty desktops of closed workspaces (never the first desktop: linch never removes or renames it, and a workspace on it is released, its `desktop_guid` cleared).
- `src/config.rs` — `config.json` in the linch home (`naming`: `manual` default, `set`, `latest`): how the Claude hook's rename competes with other names, via `hook_may_rename` against `Workspace.name_source` (`hook`, `detected`, `manual`). `marking` (`accent` default, `wallpaper`, `none`): how a workspace's colour is shown. `linch config [naming <mode>|marking <mode>]` reads/writes it directly (no daemon); the daemon rereads it per request. Manual `linch` runs always rename.
- `src/ipc.rs` — one JSON line each way per connection. `src/state.rs` — `state.json` model, atomic save.
- `src/workspace.rs` — attach, reconcile, close dead terminals, rename (`rename_workspace`: any workspace by id via `Request::RenameWorkspace`; sets `name_source = manual`; renames its desktop only if it survives and is not the first). `src/restore.rs` — restore a closed workspace (desktop reused or recreated, `wt.exe -w new wsl.exe -d <distro> --cd <cwd>`, Chrome `--new-window <urls>`); `Activate`/`Go` on a closed workspace restore it. Blocks the worker up to 10 s for the terminal window and 20 s for Chrome's. `src/browser.rs` — `linch browser`: focuses the calling workspace's live Chrome window and opens the URLs there as tabs, else (no window, or focus refused) opens a new Chrome window on its desktop; records the URLs. `Open` (link handler) does the same for the live workspace on the current desktop, else launches Chrome plainly; once Chrome is launched it replies ok even if the window was not tracked (`restore::Launched`), so the client does not open the link twice. `linchd.exe open` takes the URL from the raw command line (a `"` in `%1` would split it). URLs not starting with an ASCII letter or digit (Chrome switches, paths) are refused, and skipped on restore. `src/close.rs` — `linch close [--all] [query]`: `WM_CLOSE` to the workspace's Chrome window, removes its desktop (no waiting: Windows moves what is left to a neighbour), marks it closed; the terminal is kept and recorded in `State.detached_hwnds` (hook attaches from it are ignored until a manual `linch`; the tick drops it once the window is gone), with `--all` it is closed too (and still detached, in case its close prompt is cancelled). `src/detect.rs` — pure window-title detection: GitHub PR / Jira issue pages in Chrome (name, project, url, `org/repo`), else a title trimmed to 40 chars; `repo_of_remote`, `pick_cwd` (local checkout for a PR). `src/new_workspace.rs` — `NewWorkspace { hwnd }` (palette "new workspace from window"): the window gets a new desktop named from its title via `detect` (`name_source = Detected`), a Chrome window is recorded as the workspace's Chrome with its PR URL, a terminal window as its terminal, any other window gets a `wt.exe` terminal opened (cwd: `pick_cwd` for a PR, else `~`; distro of the most recent workspace); refuses a live workspace's terminal, takes a Chrome window from its old workspace; replies `switched` and focuses the terminal. `src/naming.rs` — desktop names. `src/list.rs` — `linch list` rendering. `src/paths.rs` — file and pipe locations.
- Colours: `src/colour.rs` — 20-colour pool in Claude's 8 `/color` families; assignment avoids colours already in use; stored in `Workspace.color`; `linch list` shows the colour name. `Entry.color` (palette entries, dark value) is drawn by the palette (`draw.rs`: squares, tree lines, accent). `src/accent.rs` — marking `accent`: the daemon sets the Windows accent to the colour of the workspace on the current desktop, else the user's own (`State.own_accent`, `set_accent`); checked after every request and every 1 s tick; restored on shutdown and when leaving accent mode. `src/wallpaper.rs` — marking `wallpaper`: solid BMPs in `<LINCH_HOME>/wallpapers/`, set per desktop via winvd. The session-start hook prints `{"systemMessage":"linch: /color <family>"}` through fd 3 (`scripts/linch` dispatch keeps the real stdout on fd 3 and silences everything else).
- `src/palette/` — palette entries/matching (`mod.rs`; rows also match the titles/apps of their desktop's windows via `WinSys::window_list`; a window-matched row shows that window and Enter focuses it; `rows` lists the current desktop's windows as rows under its row (tree lines), the window that was foreground at the hotkey marked by a semibold title and `<App>*`, which `show` reads before taking the foreground; selection starts on the current row), Win32 window and hotkey (`win32.rs`; modes: List; Right with the caret at the end of the query slides a side panel over the right of the list (rows narrowed beneath it, selection kept on the target row, list area at least 170 px): Menu on a window row (`Open in new workspace` → `NewWorkspace`; the palette window itself takes Up/Down/Enter/Left), Rename on a workspace row (the panel's own EDIT, prefilled and selected; Enter sends `RenameWorkspace`, blank/unchanged = no-op; Left at caret 0 goes back); the search box is read-only and dimmed while it is open. The slide is 150 ms ease-out on a 16 ms `WM_TIMER`, instant when Windows animation effects are off (`SPI_GETCLIENTAREAANIMATION`); keys switch modes at once and the slide only follows. The panel is its own child window (`linch-panel`, off-screen buffered paint) moved each frame over the rows, which narrow only once it is fully open; the rename EDIT is a sibling above it, disabled while it slides out. Both are children of the palette, so it stays foreground throughout; `hide`/`show` reset to List), painting (`draw.rs`, colours from `theme.rs`: true black, DWM rounded corners and border, search field with accent underline (current workspace's colour, else the Windows accent), rows with workspace squares, key-hint footer whose `→ Actions` shows only when the selected row has a menu, the side panel `draw_panel`), the "switched to" toast every desktop switch shows (`toast.rs`). `src/bin/linchd.rs` — GUI daemon entry point; `linchd.exe open <url>` is the link handler client instead (Windows default browser via `linch install-browser`, and `$BROWSER` via `scripts/linch-open`).
- `src/winsys/` — `WinSys` trait; `real.rs` (winvd + Win32), `fake.rs` (in-memory, for tests).
- `examples/spike.rs` — platform spike. `spike desktops` creates and removes desktops; don't run it casually.
