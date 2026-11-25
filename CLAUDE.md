# CLAUDE.md

Guidance for Claude Code in this repository.

## What this is

`linch` (working name, "Linux Project Sync"): turns each Claude Code session into a Windows virtual desktop workspace (one Windows Terminal window + at most one Chrome window), reachable via a Win+Alt+Space palette and restorable after reboot.

Full brief: `linch-spec.md`. Read it before making design decisions.

## Architecture

- `linch` — Bash script in WSL (installs to `~/.local/bin/linch`). Gathers Linux-side context (cwd, git, Claude session, `$WT_SESSION`, `$WSL_DISTRO_NAME`) and calls `linch.exe`.
- `linch.exe` — Rust binary for Windows (installs to `%LOCALAPPDATA%\linch\bin\linch.exe`). Owns all window and virtual desktop work. Modes: one-shot subcommands, and `daemon` (hotkey + palette).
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
- Trap: a WSL caller (`wsl.exe -e linch.exe ...` or a pipe/command substitution) blocks until the detached child exits, even with null stdio and non-inheritable std handles. Daemon-starting clients must not be waited on by pipes; redirect to a file or background them.
- Fix for that trap (verified 2026-11-25): spawn via raw `CreateProcessW` with `bInheritHandles = FALSE` (`std::process::Command` always inherits). `linch.exe ping` cold-starts the daemon and returns in <0.5 s under `$(...)` and `| cat`; see `src/client.rs`.
- Running a debug `linch.exe` from the WSL filesystem costs ~2 s per process start (image load over `\\wsl.localhost`); a copy on `C:` starts in ~0.2 s. Time things from a `C:` copy.
- Windows binaries launched from WSL show Windows paths via `\\wsl.localhost\...`; `tasklist.exe /FO CSV /NH` is the reliable way to check a PID.
