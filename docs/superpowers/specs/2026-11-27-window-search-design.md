# Palette window search — design

## Intent

Find a desktop by what is open on it. Typing `slack` or `meet` in the palette
should land on the desktop with Slack or Google Meet (in Chrome), with that
window focused. Trialled on branch `window-search`; the user confirmed it
works well.

## Goals

- Unmanaged desktop and live workspace rows match the titles and app names
  (executable without `.exe`) of the windows on their desktop.
- A row matched only through a window shows that window (`title  ·  app`)
  as its second line.
- Enter on such a row switches to the desktop and focuses the matched window.

## Non-goals

- No row per window and no second list (Right Arrow stays unused): one row
  per desktop keeps 5 Chrome and 5 Terminal windows from flooding the list.
- Background Chrome tabs: Chrome reports only the active tab's title.
- `linch go <query>` (CLI) is unchanged: it matches only the normal search
  text, as today.
- Closed workspaces have no windows and never match by window.

## Approaches

1. **Window text on existing rows (picked).** Each row carries its desktop's
   windows; search matches them. No list pollution, no new UI.
2. Each window as its own row. Rejected: 10+ near-identical Chrome/Terminal
   rows.
3. Right Arrow toggles to a per-desktop app list. Rejected: a second mode to
   learn; typing `slack` is faster than browsing.

## Design

- `WinSys::window_list()` returns every user-visible window as
  `WindowInfo { hwnd, desktop_guid, title, app }` in one pass (real: one
  `EnumWindows`, one desktop lookup per window; windows whose lookup fails are
  skipped). Measured 15 windows in ~100 ms including first COM init.
- `Request::Entries` calls it after building entries and attaches windows via
  `palette::add_windows`. A failure is a warning; entries still return. The
  daemon log records the window count and time, never titles.
- `Entry.windows: Vec<WindowHit { hwnd, label }>`; `filter` sets
  `Entry.hit: Option<WindowHit>` when some query term is found only in the
  windows: the first window holding all such terms, else any of them.
- `draw.rs` shows `hit.label` in place of `detail`.
- `win32::activate`: after a successful `Activate`, focus `hit.hwnd` if set,
  else `resp.focus_hwnd` as today. `focus_window` restores a minimised window.
  No IPC change: the palette already focuses after the switch.

## Left to the builder

- Tests: `filter`/`add_windows` (fake windows), daemon `Entries` returning
  windows from `FakeWinSys`, and the read-only ignored `real_window_list_prints`.
- Update CLAUDE.md (layout notes on palette search and `window_list`).
