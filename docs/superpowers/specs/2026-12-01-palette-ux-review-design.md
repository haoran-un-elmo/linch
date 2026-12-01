# Palette and CLI keystroke review: design

Outcome of a UX review optimising for keystrokes. Three stages; each stops for testing on the real desktop.

## Stage A: palette list

- **Order.** Blank query: groups as now (Desktops, Workspaces, Closed), each A–Z, case-insensitive. Live workspaces change from Windows desktop order to A–Z. Windows' first desktop stays on top of Desktops.
- **Default selection.** Blank query: the row for the *previous desktop* (the desktop the user was on before the current one), plain desktop or live workspace. Falls back to the current row, then row 0. Closed workspaces and window rows are never "previous".
- **Previous desktop tracking.** The daemon worker reads the current desktop before and after each request and on every 1 s tick. When it differs from the last one seen, the last one seen becomes the previous desktop. Both GUIDs persist in `state.json` (so a daemon restart keeps them).
- **Ranking.** Non-blank query: one flat list, best match first, group headers hidden. Per term (lowercased), best tier of:
  0. title starts with the term
  1. the term starts a word in the title (preceded by a non-alphanumeric character)
  2. title contains the term
  3. the entry's other search text contains it (project, path, branch, PR, URLs, tags)
  4. one of its desktop's window labels contains it

  An entry's score is the sum over terms; an entry with any unmatched term is dropped (as today). Ties: Workspaces, Desktops, Closed, then A–Z. Window rows stay listed under the current entry. `linch go <query>` activates the first entry of the same ranking.
- **Esc.** On the list with a non-empty query, Esc clears the query; with an empty query it hides the palette. Footer hint reads `Esc Clear` / `Esc Close` to match.
- **Scroll margin.** Whenever the selection changes (Up/Down, list refill, opening), the list scrolls so at least one row above and one row below the selection are fully visible, unless the selection is the first or last row. One row, not 1.5: the list box scrolls by whole rows. Shows that more rows exist past the edge.

## Stage B: state and CLI

- **Closed workspaces expire.** Dropped from `state.json` once closed for more than `closed_ttl_days` days (`config.json`, default 7; no CLI or UI yet). The clock starts at a new `closed_at` timestamp set when a workspace becomes closed; records without it use `last_active`.
- **Manual `linch` keeps Claude context.** An attach without a Claude session id keeps the workspace's existing `claude_session_id`. A non-hook attach sets `name_source = manual`.
- **Typo guard.** `linch <word>` (one argument, not a subcommand) within edit distance 2 of a subcommand is refused: `linch: did you mean "list"? To use "lsit" as a project: linch -- lsit`, exit 2.

## Stage C: palette actions

- **Workspace actions menu.** Right on a live workspace opens a menu: `Rename`, `Close`, `Close with terminal`. On a closed workspace: `Rename`. Rename opens the existing rename panel. Close and Close with terminal send `Close` for that workspace (`all` false/true), then refresh the list.
- **Move to workspace.** A window row's menu adds `Move to workspace…` after `Open in new workspace`. It turns the list into a target picker: search box editable, rows = live workspaces other than the window's own, same ranking, Enter moves the window to that workspace's desktop, switches there and focuses the window. Esc steps back to the menu. A Chrome window becomes the target's recorded Chrome if it has none (and stops being its old workspace's). A live workspace's own terminal is not offered the action (as with `Open in new workspace`).

## Held

- Simplifying the rename panel (drop Back/button focus cycling, F2 inline rename).
- Per-project default colours. Claude Code has no documented way to set or store a session colour (checked 2026-12-01: settings, CLI flags, hook outputs), so the `/color <family>` hint stays.
