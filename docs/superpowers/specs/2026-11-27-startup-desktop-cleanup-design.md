# Startup desktop cleanup — design

Date: 2026-11-27. Size: small change.

## Intent

After a reboot, every workspace's terminal is gone, so the daemon's startup
`reconcile` marks them closed. It keeps their desktops, so Win+Tab shows a row
of blank linch desktops. That is clutter. Remove them at startup. Closed
workspaces stay in the palette and restore as today: restore creates a fresh
desktop when the old one is gone (`ensure_desktop`).

Separately, guard the first desktop ("Desktop 1") so linch can never remove or
rename it, whatever bug or bad `state.json` might come along.

## Goals

- On the first successful startup sync (`reconcile`), remove the desktop of
  every closed workspace if that desktop still exists and holds no windows.
  Clear its `desktop_guid` and keep the record.
- Linch never removes or renames the first desktop (index 0).

## Non-goals

- No change to the palette. Desktop 1 stays listed and navigable.
- No ongoing cleanup of empty closed-workspace desktops after startup. The
  1 s tick behaves as today.
- No cleanup of desktops linch did not create, or that are not recorded on a
  workspace.

## Anti-goals

- Removing a desktop that has any window on it.
- Touching Desktop 1 in any way except switching to it.
- A failed removal blocking startup or the tick.

## Constraints

- Explorer may not be ready at logon. The cleanup belongs to the same step that
  waits for that: it runs only inside a `reconcile` that has read the desktops.
- `windows_on_desktop` already fails (rather than reporting empty) when every
  window lookup fails, so an Explorer that is not ready keeps the desktop.
- Removing the current desktop is fine: Windows moves the view to a neighbour.
- A daemon restart (e.g. `scripts/install.sh`) also runs `reconcile`. Same rule
  applies; live workspaces are untouched.
- The user does not auto-start Chrome or use "continue where you left off", so
  no logon app-restore race needs a delay.

## Approaches

- **A. One cleanup per daemon start (picked).** Smallest change, matches the
  problem (blanks only build up across reboots).
- B. Ongoing cleanup from the 1 s tick. Rejected: can remove a desktop the user
  is looking at right after they empty it by hand; more than was asked.
- Cleaning with a 60 s delay after startup was considered to dodge logon
  app-restore. Dropped: the user's setup restores nothing, and the first
  successful sync already waits for Explorer.

## Decided

- Cleanup lives in `reconcile` (`src/workspace.rs`). Removal failure for one
  workspace is logged and does not fail the sync; that workspace keeps its
  `desktop_guid`.
- First-desktop guard lives in the `WinSys` layer: `remove_desktop` and
  `rename_desktop` refuse index 0 in `real.rs`, and `fake.rs` mirrors it so
  tests can see it. The guard is by position, not name: renaming Desktop 1
  does not lift it.
- Update `CLAUDE.md` where it says the startup `reconcile` never removes
  desktops, and the `sync`/`reconcile` doc comments.

## Left to the builder

- How `reconcile` reports a removal failure to the daemon log.
- Test shape (fake `WinSys`): empty closed desktop removed; desktop with a
  window kept; first desktop never removed or renamed; failed removal keeps the
  record's `desktop_guid` and the sync still succeeds.
