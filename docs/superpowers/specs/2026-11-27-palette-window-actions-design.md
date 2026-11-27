# Palette window actions — design

## Intent

Workspaces start from a terminal today (`linch` or the Claude hook). Often
work starts in the browser instead: a GitHub PR to fix, a Jira ticket. The
user then makes a desktop, opens a terminal, `cd`s to the repo and starts
Claude, all by hand.

This adds, in the palette:

1. The current desktop's windows, listed under its row, each selectable.
2. A per-row menu on Right Arrow:
   - window row: **Open in new workspace** — new desktop, the window moved
     there, a terminal opened (in the repo, for a GitHub PR).
   - workspace row: **Rename**.
3. A setting for whose name wins when the Claude hook renames a workspace.

## Goals

- From a PR tab: hotkey, Down to the Chrome window, Right, Enter. The result
  is a desktop named for the PR, holding that Chrome window and a terminal in
  the repo's directory. Starting `claude` in that terminal joins this
  workspace (it does not create another).
- Rename any workspace from the palette.
- Naming precedence is configurable; default: names typed in the palette are
  never overwritten by the hook.

## Non-goals

- Window rows for desktops other than the current one (they would flood the
  list; window search already finds them).
- Tracking non-Chrome, non-terminal windows in state: they are moved, not
  recorded, and restore does not bring them back.
- Browsers other than Chrome (`chrome.exe`). Edge/Firefox windows are "any
  window": no GitHub/Jira detection.
- `linch go`, `linch list` and other CLI output are unchanged. No CLI for
  new-workspace or rename (could be added later).
- Moving a window into an existing workspace. A later "Move to workspace"
  menu item would cover it.
- Moving a single Chrome tab. Win32 cannot split a tab out, so the whole
  window (all its tabs) moves; `urls` records only the detected URL.

## Anti-goals

- Focus leaving the palette while a menu or the rename field is open (the
  palette hides on blur).
- A second desktop appearing when Claude starts in the terminal that
  "Open in new workspace" opened.

## Approaches

1. **Everything inside the palette window (picked).** Window rows are a new
   row kind in the existing list; Right Arrow switches the palette into a
   menu mode (list shows menu items) or a rename mode (label + the search box
   reused as the name field). One window, focus never leaves it. Cost: more
   code in `win32.rs`/`draw.rs`.
2. Native Win32 popup menu + rename dialog. Less drawing, but both take focus
   from the palette, which hides on blur; needs fragile exceptions and looks
   different. Rejected.
3. CLI first (`linch new --hwnd`, `linch rename`), palette calls them. Same
   palette work as 1 plus extra commands. Deferred.

## Design

### Palette list (no query)

```
┌──────────────────────────────────────────────────┐
│ ▏                                                │
│ Workspaces                                       │
│ ☑ linch: linch-09                   (highlighted)│
│     elmo-software/salary - Google Chrome         │
│   ➡ fix(api): … · Pull Request #242 · …          │
│     linch - Windows Terminal                     │
│   xyz: project-9x                                │
└──────────────────────────────────────────────────┘
```

- The palette records the foreground window in `show()` **before**
  `SetForegroundWindow` (it is the window the user was in).
- Under the current desktop's row (`Entry.current`), one row per window on
  that desktop, label `title - app` (as window search shows it). Applies to
  unmanaged desktops and live workspaces.
- The window that was foreground before the hotkey is marked with `➡`.
- Selection (highlighted background, as today) starts on the current
  desktop's row, not the first row.
- When the query is non-empty, window rows follow normal filtering: a window
  row shows when its label matches; the current desktop row stays above its
  matching windows. Other rows behave as window search does now (matched
  window shown as the subtitle).
- Enter on a window row switches nothing (it is on the current desktop) and
  focuses that window, hiding the palette.

### Menu mode (Right Arrow)

| Selected row | Menu |
|---|---|
| Window row (not the workspace's own terminal) | Open in new workspace |
| Window row that is the current workspace's terminal | none |
| Live or closed workspace | Rename |
| Unmanaged desktop | none (Right does nothing) |

- The list is replaced by the menu items; Up/Down select, Enter runs, Left
  returns to the list with the previous selection and query intact, Esc hides
  the palette (as today).
- Right Arrow in the search box: only opens the menu when the caret is at the
  end of the text (always true with an empty query); otherwise it moves the
  caret as normal.

### Rename mode

- A `Workspace name` label above the input; the search box becomes the name
  field, prefilled with the current name, all selected.
- Enter saves (blank or unchanged = no-op) and returns to the list; Left
  returns without saving **only when the caret is at position 0** (otherwise
  Left moves the caret). Esc hides the palette without saving.
- Save sends a new `Request::RenameWorkspace { id, name }`. The daemon sets
  `Workspace.name`, renames its desktop if it exists (never the first desktop,
  per the existing rule), and sets `name_source = manual`.

### Open in new workspace

New `Request::NewWorkspace { hwnd }` handled on the daemon worker. It refuses
a window that is already some live workspace's terminal or Chrome window
(the current workspace's Chrome window is allowed: it moves to the new one
and the old workspace's `chrome_hwnd` is cleared).

1. Work out name, cwd and URL from the window:
   - **GitHub PR** — window is Chrome (`is_chrome_window`) and the title
     matches `… · Pull Request #<n> · <org>/<repo> - Google Chrome`
     (verified on this machine 2026-11-27). Name `<repo> #<n>`; URL
     `https://github.com/<org>/<repo>/pull/<n>`. cwd: the most recently
     active workspace (any status) whose `git.pr_url` or `urls` hold this PR
     URL, else the most recently active whose `git.remote` is `<org>/<repo>`
     (normalise `git@github.com:o/r.git` and `https://github.com/o/r(.git)`).
     That may be a worktree on another branch; the user switches branch.
     A PR title can contain a Jira key; GitHub wins.
   - An existing workspace for the same PR is **not** reused: this always
     makes a new workspace.
   - **Jira issue** — window is Chrome and the title carries an issue key
     (expected `[LAB-1082] Summary - Jira`; **unverified**, check a real tab).
     Name `LAB-1082`; cwd home; no URL (the site's base URL is not in the
     title).
   - **Anything else** — name is the window title with the trailing
     ` - <App Name>` removed, trimmed, cut to 40 characters; cwd home.
2. Create the desktop (`create_desktop(name)`), move the window there.
3. Terminal:
   - if the window is a Windows Terminal (`CASCADIA_HOSTING_WINDOW_CLASS`)
     it becomes the workspace's terminal; none is opened.
   - otherwise open one as restore does (`wt.exe -w new wsl.exe [-d distro]
     [--cd cwd]`, reusing `restore`'s `open_window`), capture its hwnd, make
     sure it is on the new desktop. `--cd` is omitted when cwd is home/unknown.
     Distro: the most recently active workspace's, else omitted (WSL default).
4. Record a new live workspace: `project` = repo (GitHub) or the name,
   `terminal_hwnd`, `chrome_hwnd` (if Chrome), `urls` (the PR URL), `cwd`,
   `distro`, `name_source = detected`.
5. Switch to the desktop, focus the terminal; the palette's usual "switched
   to" toast shows.

Claude then attaches from that terminal: `pick_record` already matches on
`terminal_hwnd`, so it updates this record. Whether it renames is decided by
the naming setting.

### Naming setting

- `%LOCALAPPDATA%\linch\config.json` (under `$LINCH_HOME`):
  `{ "naming": "manual" }`. Missing file or bad value = `manual` (bad value
  logged). The daemon re-reads it on each attach/rename (it is tiny).
- `linch config naming <manual|set|latest>` writes it (Bash front end →
  `linch.exe config`); `linch config` prints the current value. The CLI
  writes the file directly; it is not state, so the single-writer rule for
  `state.json` is unaffected.
- `Workspace.name_source`: `hook` (attach / `linch` / `linch rename`),
  `detected` (Open in new workspace), `manual` (palette Rename). Missing in
  old state = `hook`.

| Mode | Hook attach/rename may overwrite a name whose source is |
|---|---|
| `manual` (default) | `hook`, `detected` |
| `set` | `hook` |
| `latest` | anything |

When the hook may not overwrite, it still updates the rest of the record
(cwd, git, session id, `session_name`); only `name` and the desktop name are
kept. A manual `linch [project] [session]` run in the terminal counts as the
user asking: it always renames, and sets `name_source = hook`.

`latest` relies on the hook calling rename only when the session name changes
(`scripts/linch` caches the last name), so a manual rename holds until then.

## Constraints

- All `WinSys` work stays on the daemon worker thread (winvd COM is per
  thread). The palette calls the daemon through `Dispatch`.
- The palette must stay foreground through menu/rename modes; it hides on
  `WA_INACTIVE`.
- Never rename or remove the first desktop.
- `state.json` stays backward compatible (`#[serde(default)]` on new fields).

## Left to the builder

- Row layout details (indent, `➡` glyph, menu item styling) in `draw.rs`.
- Whether window rows are `Entry`s of a new `EntryKind::Window` or expanded at
  draw time from `Entry.windows`; pick whichever keeps `filter` and
  selection simple.
- Which windows count (reuse `window_list`; exclude the palette and toast).
- Tests: title parsing (GitHub/Jira/other), remote normalisation, naming-mode
  table, `NewWorkspace`/`RenameWorkspace` against `FakeWinSys`, config
  parsing. Update `CLAUDE.md` layout notes.
