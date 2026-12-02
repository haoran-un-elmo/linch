# Palette and CLI keystroke review: design

Outcome of a UX review optimising for keystrokes. Three stages; each stops for testing on the real desktop.

## Stage A: palette list

- **Order.** Blank query: groups as now (Desktops, Workspaces, Closed), each A–Z, case-insensitive. Live workspaces change from Windows desktop order to A–Z. Windows' first desktop stays on top of Desktops.
- **Default selection.** Blank query: the row for the *previous desktop*: the most recently visited desktop, other than the current one, that still exists and is not a closed workspace's (so after closing a workspace, it is the desktop before that one). Plain desktop or live workspace. Falls back to the current row, then row 0. Window rows are never "previous".
- **Previous desktop tracking.** The daemon worker reads the current desktop before and after each request and on every 1 s tick, and keeps the last 10 distinct desktops visited, most recent first, in `state.json` (so a daemon restart keeps them).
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
- **Manual attach keeps Claude context.** An attach without a Claude session id keeps the workspace's existing `claude_session_id`. A non-hook attach where the user typed a project or session sets `name_source = manual`; one with neither typed leaves the name open to the hook (`hook`).
- **Explicit attach.** Attaching is `linch attach [project [session]]`. Plain `linch` prints usage (exit 0). An unknown first word is an error (exit 2): `linch: unknown command "code". To attach it as a project: linch attach code`, plus ` Did you mean "close"?` when it is a near miss of a subcommand. `linch -- <project>` is removed. The Claude hook is unaffected (it attaches inside the script).

## Stage C: collapsible palette and actions

Approved 2026-12-01. Mockups: https://claude.ai/artifact/KbcfrRMSHRqF1iQRb6j3xJ

- **Rows are desktops and workspaces only.** Groups (Desktops, Workspaces, Closed) and order as in Stage A. Window rows no longer appear under the current entry by default.
- **Collapsed row.** Line 1: title (and tag). Line 2: a collapse chevron, one app icon per window on that desktop (up to 6, then `+N`), then the path for a workspace. Closed workspaces have no windows: no chevron or icons.
- **Expanded row.** Its windows are listed under it as window rows (icon, title, app; tree lines as today), line 2 reads `N windows · <path>`. Every row opens collapsed when the palette opens.
- **Keys on the list** (Left and Right act on the list only with the caret at that end of the query, as Right does today):
  - Right on a collapsed row with windows: expand. Right on an expanded workspace, or a closed workspace: open its actions. Right on a window row: open its actions. Right on an expanded plain desktop: nothing.
  - Left on an expanded row: collapse. Left on a window row: select its parent row and collapse it. Left on a collapsed row: nothing.
  - Down/Up walk through window rows like any row. Enter on a window row focuses that window.
  - Footer hint names what Right does now: `→ Expand` or `→ Actions`, plus `← Collapse` on an expanded row or window row.
- **Searching.** Ranked flat list as in Stage A. A workspace or desktop that matched only through its windows (some term found only in window labels) expands by itself and lists just the windows holding those terms. One that matched by name stays collapsed. Clearing the query restores the rows the user had expanded.
- **Workspace actions.** `Rename`, `Close`. On a closed workspace: `Rename`. Rename opens the existing rename panel. Close sends `Close` for that workspace with `all: true` (its terminal closes too; the palette has no terminal-sparing close, `linch close` without `--all` keeps it), then refreshes the list.
- **Window actions.** `Open in new workspace` (as today), `Move to workspace ›`. A live workspace's own terminal gets neither.
- **Move to workspace** (revised 2026-12-02, mockup: round 2, board 2B). The window menu's item reads `Move to workspace ›`. Right or Enter on it opens a second panel, `Move to`, to the right of the actions panel: the palette widens by one panel width, keeping its left edge. When the widened palette would cross the right edge of its monitor's work area, the palette keeps its width and both panels shift left by one panel width over the list instead (2A-style, drawer further left). The `Move to` panel has a filter field (typing filters, same ranking) above the live workspaces other than the window's own; the first is selected. Up/Down select, Enter or a click moves the window to that workspace's desktop, switches there and focuses the window. Left at the start of the filter, or Esc, closes the `Move to` panel (the palette shrinks, or the panels shift back) and returns to the actions with `Move to workspace` selected. The search box is not a picker. A Chrome window becomes the target's recorded Chrome if it has none (and stops being its old workspace's).

## Held

- Simplifying the rename panel (drop Back/button focus cycling, F2 inline rename).
- Per-project default colours. Claude Code has no documented way to set or store a session colour (checked 2026-12-01: settings, CLI flags, hook outputs), so the `/color <family>` hint stays.
