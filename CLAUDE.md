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
