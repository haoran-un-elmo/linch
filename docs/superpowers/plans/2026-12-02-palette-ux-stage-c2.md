# Palette UX Stage C2 Implementation Plan: actions

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Right on an expanded workspace offers Rename and Close (Close takes the terminal too); Right on a window offers Open in new workspace and Move to workspace…, which turns the palette into a workspace picker; Enter moves the window there and follows it.

**Architecture:** The daemon gains a by-id close and a `MoveWindow` request (new `src/move_window.rs`, unit-tested over the fake `WinSys`). The palette's menu gets two items (`Close`, `MoveToWorkspace`); picking a target is a new palette mode (`Mode::Pick`) whose rows come from a pure `pick_rows` in `mod.rs`.

**Tech Stack:** Rust, `windows` crate (Win32 palette). Cross-compiled to `x86_64-pc-windows-gnu`; tests run through WSL interop.

**Spec:** `docs/superpowers/specs/2026-12-01-palette-ux-review-design.md`, Stage C — "Workspace actions", "Window actions", "Move to workspace". Mockups: https://claude.ai/artifact/KbcfrRMSHRqF1iQRb6j3xJ

## Global Constraints

- Work in `/home/haoran/haoran/linch-ux` (branch `feat/palette-ux`, equal to `master` at b30c3f5 when this plan starts). Never run `cargo test -- --ignored`.
- New IPC fields `#[serde(default)]`, so older clients' requests still parse.
- Comments follow `~/.claude/rules/COMMENTS.md`: what the code does now; no history; doc ≤ 6 lines, code comment ≤ 4.
- Keep `CLAUDE.md` (Layout: `src/` module list, `src/client.rs` timeouts, `src/palette/` paragraph, `linchd.exe` line) and `README.md` (Palette section) true for every behaviour a task changes, in that task's commit.
- Palette rule: never call Win32 inside `with(|p| ..)`.
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage only the files you changed.
- Palette Close always closes the terminal (`all: true`); the CLI keeps `linch close` without `--all`.

## Rulings made while planning

- A closed workspace's Right goes straight to the rename panel (as today), not a one-item menu — saves a key; the spec's "On a closed workspace: `Rename`" reads either way.
- The Close item is a single line, `Close` (the mockup's grey sub-line is dropped; the spec lists only `Close`).
- After Close the palette stays open and refreshes its rows (the spec: "then refreshes the list").

## Review Focus

- Moving a workspace's Chrome window into a workspace that has none: the target records it and the old workspace forgets it. Into a workspace that already has a live Chrome: moved but not recorded; the old workspace still forgets it. → Task 1 tests.
- Moving a live workspace's own terminal is refused by the daemon too (not only hidden in the palette). → Task 1 test.
- The picker never lists the window's own workspace, closed workspaces or plain desktops; a window on a plain desktop can go to any live workspace. → Task 3 test.
- Esc in the picker returns to the window's actions with the list and query as they were. → Task 3 (manual check list).
- Closing the workspace you are on: the palette stays open, the list refreshes, the closed workspace shows under Closed. → Task 2 (manual check list).

---

### Task 1: Daemon: close by id, move a window

**Files:**
- Create: `src/move_window.rs`
- Modify: `src/ipc.rs` (`Request::Close` gains `id`, new `Request::MoveWindow`), `src/close.rs` (`pick` by id), `src/daemon.rs` (dispatch, `describe`), `src/client.rs` (45 s timeout list), `src/main.rs` (CLI `close` passes `id: None`), `src/lib.rs`, `CLAUDE.md`

**Interfaces:**
- Produces:
  - `Request::Close { hwnd: Option<i64>, query: Option<String>, all: bool, #[serde(default)] id: Option<String> }` — `close::close(state, ws, hwnd, query, id, all)`: `id` (a live workspace) wins over `query`, which wins over `hwnd`.
  - `Request::MoveWindow { hwnd: i64, id: String }` → `move_window::move_window(state: &mut State, ws: &impl WinSys, hwnd: i64, id: &str) -> Result<Workspace>`: refuses when `hwnd` is any live workspace's terminal (`"a workspace's own terminal can't be moved"`) or the target isn't live with a desktop; `ws.move_window(hwnd, guid)`; when `hwnd` is a Chrome window (`WinSys::is_chrome_window`), every workspace whose `chrome_hwnd == Some(hwnd)` forgets it, then the target records it if it has no live Chrome; `switch_to(guid)`. The daemon replies like `Activate` on a switch: `switched_to: Some(name)`, `focus_hwnd: Some(hwnd)`.

- [ ] **Step 1: Write failing tests** (fake `WinSys`)

```rust
// move_window.rs
#[test] fn moves_window_to_target_desktop_and_switches()
#[test] fn chrome_window_becomes_targets_chrome_and_leaves_old_workspace()
#[test] fn chrome_window_into_workspace_with_live_chrome_is_moved_not_recorded()
#[test] fn refuses_a_live_workspaces_terminal()
#[test] fn refuses_closed_or_unknown_target()
// close.rs
#[test] fn close_by_id_picks_that_workspace() // two live workspaces; id of the second → second closed, first untouched
// daemon.rs
#[test] fn move_window_request_replies_switched_and_focus() // focus_hwnd == Some(hwnd), switched_to Some(name)
// ipc.rs
#[test] fn close_without_id_still_parses() // {"cmd":"close","hwnd":null,"query":null,"all":false}
```

- [ ] **Step 2: Run** `cargo test --lib` — Expected: FAIL (missing items).
- [ ] **Step 3: Implement** the interfaces above. Log line for `MoveWindow` in `describe`: `move window <hwnd> to <id>`. CLAUDE.md: add `src/move_window.rs` to Layout; `Close` by id; `MoveWindow` in the client's 45 s list.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: daemon closes a workspace by id and moves a window to a workspace`

### Task 2: Workspace actions menu

**Files:**
- Modify: `src/palette/mod.rs` (`MenuItem::Close`, `menu_for`), `src/palette/win32.rs` (`panel_for`, `run_item`, refresh after close), `src/palette/draw.rs` (menu glyphs), `README.md`, `CLAUDE.md`

**Interfaces:**
- Consumes: Task 1's `Request::Close { id: Some(..), all: true, .. }`.
- Produces: `MenuItem::Close` (label `Close`); `menu_for`: Live workspace → `[Rename, Close]`; Closed → `[Rename]`; window rows unchanged (Task 3 adds an item). `panel_for`: items exactly `[Rename]` → rename panel directly (as today); otherwise the Menu panel (for a workspace: header `Workspace`, title its name). `run_item`: `Rename` → switches the open panel to the rename view in place (same slide position, field prefilled and selected, as Right does today on a workspace); `Close` → sends the close, closes the panel, re-requests `Entries` and refills (palette stays open; a failure beeps as other actions do).

- [ ] **Step 1: Write failing tests**

```rust
// mod.rs
#[test] fn live_workspace_menu_is_rename_and_close()
#[test] fn closed_workspace_menu_is_rename_only()
// win32.rs
#[test] fn panel_for_a_live_workspace_is_a_menu()        // replaces panel_for_a_workspace_renames_it_prefilled for live rows
#[test] fn panel_for_a_closed_workspace_renames_directly()
#[test] fn close_item_builds_a_close_all_request_for_the_workspace_id() // pure helper: request_for(MenuItem::Close, &row) → Request::Close { id: Some(id), all: true, hwnd: None, query: None }
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL.
- [ ] **Step 3: Implement.** Glyphs from the loaded icon font: Rename `U+E70F` (Edit), Close `U+E711` (Cancel); fall back to no glyph when the font is missing. README Palette: Right on an expanded workspace → Rename, Close (closes its terminal, Chrome and desktop); closed workspace → Rename. CLAUDE.md palette paragraph to match.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: workspace actions menu with Rename and Close`

### Task 3: Move to workspace picker

**Files:**
- Modify: `src/palette/mod.rs` (`MenuItem::MoveToWorkspace`, `menu_for`, `pick_rows`), `src/palette/win32.rs` (`Mode::Pick`, enter/leave, keys, Enter), `src/palette/draw.rs` (search-box prefix chip, footer hints), `README.md`, `CLAUDE.md`

**Interfaces:**
- Consumes: Task 1's `Request::MoveWindow { hwnd, id }`; Stage A `rank`; C1 `parent_of`.
- Produces:
  - `MenuItem::MoveToWorkspace` (label `Move to workspace…`); window rows (not a workspace's own terminal) → `[OpenInNewWorkspace, MoveToWorkspace]`.
  - `pub fn pick_rows(entries: &[Entry], query: &str, exclude: Option<&Target>) -> Vec<Entry>` — `rank(entries, query)` kept to `EntryKind::Live` entries whose target isn't `exclude`, each with `hit: None` and no window rows.
  - `Mode::Pick` and palette state `pick: Option<Pick>` with `struct Pick { hwnd: i64, title: String, app: String, exclude: Option<Target>, back_query: String, back_selection: usize }`.
  - Entering (Run on `MoveToWorkspace`): remember the query and selection, hide the panel at once (no slide), clear the search box (editable, focused), show `pick_rows` with row 0 selected, no group titles. The search box draws a prefix chip `Move <title> to` (window icon or app letter tile, title ellipsised to fit at most 280 px at 96 DPI) and its text starts after the chip.
  - Keys in Pick: typing filters `pick_rows`; Up/Down move; Enter (or a click) on a row sends `MoveWindow { hwnd, id }` via `switch(.., Some(hwnd))`; Esc → leave Pick: restore `back_query`, rows and `back_selection`, then reopen the window's menu panel. Left/Right: default editing.
  - Footer in Pick: `↑↓ Select`, `Enter Move`, `Esc Back`.

- [ ] **Step 1: Write failing tests**

```rust
// mod.rs
#[test] fn window_menu_offers_move_to_workspace()        // [OpenInNewWorkspace, MoveToWorkspace]; own terminal → []
#[test] fn pick_rows_lists_other_live_workspaces_only()  // excludes the window's workspace, closed ones, desktops; no hits/window rows
#[test] fn pick_rows_ranks_by_query()                    // "sal" → salary first
#[test] fn pick_rows_from_a_plain_desktop_lists_all_live() // exclude None
// draw.rs
#[test] fn hints_pick() // [↑↓ Select, Enter Move, Esc Back]
// win32.rs (pure helpers)
#[test] fn move_request_for_a_pick_row() // (Pick{hwnd:5,..}, row Workspace{id:"w"}) → Request::MoveWindow { hwnd: 5, id: "w" }
#[test] fn pick_exclude_is_the_window_rows_parent() // parent workspace target, or None under a plain desktop
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL.
- [ ] **Step 3: Implement** the interfaces above. README Palette: window actions and the picker (type to filter, Enter moves and follows, Esc back). CLAUDE.md palette paragraph: `Mode::Pick`, chip, `pick_rows`.
- [ ] **Step 4: Run** `cargo test` and `cargo build --release` — Expected: PASS, no warnings.
- [ ] **Step 5: Commit** `feat: move a window to another workspace from the palette`

### Task 4: Build and hand over

- [ ] **Step 1:** `cargo build --release && cargo test && for t in tests/bash/test_*.sh; do bash "$t" | grep -c '^FAIL'; done` — Expected: all pass, 0 FAIL each.
- [ ] **Step 2:** Stop. Ask the user to install from the worktree and try: Right, Right on a workspace → Rename and Close; Close on a scratch workspace (terminal closes, palette stays, row under Closed); Right on a Chrome window row → Move to workspace… → type, Enter (lands with Chrome focused, the target's Chrome); Esc from the picker returns to the menu.
