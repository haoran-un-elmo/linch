# Palette UX Stage C1 Implementation Plan: collapsible list

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The palette lists desktops and workspaces only; each row shows its windows' app icons and expands on Right into window rows, collapses on Left, and a search that matched only through windows opens that row on its own.

**Architecture:** Which rows are expanded is palette UI state (`Expansion`, two `HashSet<Target>`s) kept in `win32.rs` and reset on every open. `palette::rows` (pure, `mod.rs`) builds the rows from entries, query and that state; small pure helpers decide what Right and Left do and which footer hints show. Icons are fetched per window on the palette's UI thread (`icons.rs`) and drawn by `draw.rs`.

**Tech Stack:** Rust, `windows` crate (owner-draw list box, `WM_GETICON`, `DrawIconEx`). Cross-compiled to `x86_64-pc-windows-gnu`; tests run through WSL interop.

**Spec:** `docs/superpowers/specs/2026-12-01-palette-ux-review-design.md`, Stage C — this plan covers rows, collapsed/expanded rows, keys on the list, searching, footer hints. Workspace actions (Rename/Close menu) and Move to workspace are Stage C2. Mockups: https://claude.ai/artifact/KbcfrRMSHRqF1iQRb6j3xJ

## Global Constraints

- Work in `/home/haoran/haoran/linch-ux` (branch `feat/palette-ux`, equal to `master` at a6b3ba6 when this plan starts). Never run `cargo test -- --ignored` as a whole; a single named ignored test only where a step says so.
- Comments follow `~/.claude/rules/COMMENTS.md`: what the code does now; no history; doc ≤ 6 lines, code comment ≤ 4.
- Keep `CLAUDE.md` (Layout → `src/palette/` paragraph, `linchd.exe` line) and `README.md` (Palette section) true for every behaviour a task changes, in that task's commit.
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage only the files you changed.
- Up to 6 icons on a collapsed row, then `+N`.

## Review Focus

- A row that matched the query by name AND through a window stays collapsed (name match wins). → Task 1 test.
- Left on a window row of a row the search auto-expanded collapses it and selects it; typing more re-opens auto-expansion. → Task 1 + Task 2 tests.
- Expanding or collapsing keeps the same entry selected (rows insert or vanish below it); collapsing from a window row selects its parent. → Task 2 test.
- Enter on a window row of another desktop's workspace lands on that desktop with that window focused. → Task 2 test of the request built.
- A window whose app gives no icon (or hangs) still shows a letter tile and never blocks the palette (≤ 20 ms per window). → Task 3.

---

### Task 1: Rows model

**Files:**
- Modify: `src/palette/mod.rs` (`Target` derives, `Expansion`, `rows`, new helpers, tests)

**Interfaces:**
- Produces:
  - `Target` additionally derives `Eq, Hash`.
  - `#[derive(Default, Clone, Debug)] pub struct Expansion { pub expanded: HashSet<Target>, pub collapsed: HashSet<Target> }`.
  - `pub fn rows(entries: &[Entry], query: &str, focused: Option<i64>, view: &Expansion) -> Vec<Entry>` — for each entry of `rank(entries, query)`: push it; then its window rows when `is_expanded`. A row in `view.expanded` lists all its windows; a row that is only auto-expanded lists the windows whose label holds every term missing from the entry's `search`. An entry with window rows below has `hit: None`. Window rows keep today's fields (`focused` = `Some(hwnd) == focused`). No special case for the current entry any more. Closed entries never get window rows.
  - `pub fn auto_expanded(e: &Entry, query: &str) -> bool` — a ranked query and some term is missing from `e.search` (so it matched only through windows).
  - `pub fn is_expanded(e: &Entry, query: &str, view: &Expansion) -> bool` — `!e.windows.is_empty() && e.kind != Closed && (view.expanded.contains(&e.target) || (auto_expanded(e, query) && !view.collapsed.contains(&e.target)))`.
  - `pub fn parent_of(rows: &[Entry], i: usize) -> Option<usize>` — for a window row, the index of the nearest non-window row above; `None` otherwise.
  - `#[derive(Clone, Copy, Debug, PartialEq)] pub enum RightAction { Expand, Actions, Nothing }`; `pub fn right_action(rows: &[Entry], i: usize, query: &str, view: &Expansion) -> RightAction` — window row: `Actions` if `menu_for` is non-empty else `Nothing`; collapsed row with windows (Live/Unmanaged): `Expand`; expanded Live or any Closed: `Actions`; else `Nothing`.
  - `pub fn collapses(rows: &[Entry], i: usize, query: &str, view: &Expansion) -> Option<usize>` — the row index Left collapses (itself if it is expanded, its parent if it is a window row), else `None`.

- [ ] **Step 1: Write failing tests** (`src/palette/mod.rs`; build entries with the existing test helpers, windows via `WindowHit`)

```rust
#[test] fn blank_query_lists_entries_only()              // current entry with windows → no window rows
#[test] fn expanded_entry_lists_all_its_windows()        // view.expanded has it → its 3 window rows follow it, in order
#[test] fn closed_entries_never_expand()                 // even if in view.expanded
#[test] fn query_matching_only_through_a_window_auto_expands_with_matching_windows() // "salary": linch (cwd no match, Chrome "elmo-software/salary #223") → linch + that one window row; hit None
#[test] fn query_matching_by_name_stays_collapsed()      // "salary": salary entry whose window also matches → no window rows
#[test] fn collapsed_overrides_auto_expansion()          // view.collapsed has linch → no window rows, hit Some(...)
#[test] fn right_action_per_row()                        // collapsed live with windows → Expand; expanded live → Actions; closed → Actions; expanded unmanaged → Nothing; unmanaged with no windows → Nothing; window row → Actions (own terminal → Nothing)
#[test] fn collapses_itself_or_parent()                  // expanded row → Some(i); its window row → Some(parent); collapsed row → None
#[test] fn parent_of_window_rows()
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL (missing items).
- [ ] **Step 3: Implement** the interfaces above. Update or remove the existing `rows` tests that pinned the current-entry window rows (say which in the report). `win32.rs` keeps compiling by passing `&Expansion::default()` until Task 2.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: palette rows expand per entry instead of listing the current desktop's windows`

### Task 2: Keys and footer

**Files:**
- Modify: `src/palette/win32.rs` (`Palette.expansion`, `show`, `refill`, `search_proc`, `activate`, `paint`, tests), `src/palette/draw.rs` (`hints`, tests)

**Interfaces:**
- Consumes: Task 1's `Expansion`, `rows`, `right_action`, `collapses`, `parent_of`, `is_expanded`.
- Produces: `Palette.expansion: Expansion`; `pub fn hints(mode: HintMode, right: RightAction, collapse: bool, has_query: bool) -> Vec<(&'static str, &'static str)>` (List: `↑↓ Select`, `Enter Open`, then `→ Expand` or `→ Actions` per `right` (none for `Nothing`), then `← Collapse` when `collapse`, then `Esc Clear`/`Esc Close`; other modes unchanged).

- [ ] **Step 1: Write failing tests**

```rust
// draw.rs
#[test] fn hints_list_follow_right_and_collapse() // (Expand,false,false) → [↑↓ Select, Enter Open, → Expand, Esc Close]; (Actions,true,true) → [.., → Actions, ← Collapse, Esc Clear]; (Nothing,false,false) → no arrow hints
// win32.rs (pure helpers)
#[test] fn expanding_keeps_selection_and_collapsing_a_window_row_selects_parent()
    // fn after_expand(sel) -> sel; fn after_collapse(rows, i, ..) -> parent index — whatever pure helper the implementation uses
#[test] fn window_row_activation_targets_its_parent_and_focuses_the_window()
    // fn activation(rows, i) -> (Target, Option<i64>): window row under workspace W → (W.target, Some(hwnd)); entry row → (its target, its hit hwnd)
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `show` resets `expansion`; `refill` (query change) clears `expansion.collapsed` and passes `&p.expansion` to `rows`.
  - `search_proc`, List mode: Right with the caret at the end → `right_action`: `Expand` inserts the row's target into `expanded` (removes it from `collapsed`) and refills keeping the selection; `Actions` → `open_panel()` (today's path); `Nothing` → default EDIT handling. Left with the caret at the start (`caret == (0, 0)`) → `collapses`: if the row is in `expanded` remove it, else insert into `collapsed`; refill and select the collapsed row; `None` → default handling.
  - `activate`: a window row sends `Request::Activate(parent target)` and focuses the window (`switch(req, Some(hwnd))`), so another desktop's window lands on its desktop; entry rows unchanged.
  - `paint`: footer from `hints(.., right_action(..), collapses(..).is_some(), has_query)` for the selected row; `move_selection` already invalidates the footer.
  - Docs: CLAUDE.md `linchd.exe` line and `src/palette/` paragraph (rows are desktops/workspaces; Right expands then opens actions; Left collapses; search auto-expands rows matched only through windows; window rows activate via their parent), README Palette section.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: Right and Left expand and collapse palette rows`

### Task 3: Icons and line 2

**Files:**
- Create: `src/palette/icons.rs` (`#[cfg(windows)]`)
- Modify: `src/palette/mod.rs` (module decl; pure `chips`), `src/palette/draw.rs` (`entry_row` line 2, `window_row` icon), `src/palette/win32.rs` (icon cache lifetime), `CLAUDE.md`

**Interfaces:**
- Produces:
  - `pub fn chips(count: usize) -> (usize, usize)` (mod.rs) — `(icons shown, the +N count)`: up to 6 shown, the rest counted.
  - `icons.rs`: `pub struct IconCache` with `pub fn get(&mut self, hwnd: i64) -> Option<HICON>` — `WM_GETICON` `ICON_SMALL2`, then `ICON_SMALL`, via `SendMessageTimeoutW(.., SMTO_ABORTIFHUNG, 20)`; else `GetClassLongPtrW` `GCLP_HICONSM`, then `GCLP_HICON`; caches the answer (including `None`) per hwnd; never destroys icons (they belong to their windows or classes). `pub fn clear(&mut self)`. The palette holds one cache, cleared in `show`.
  - Drawing: icons at 14 px (DPI-scaled) with `DrawIconEx`; without an icon, a 14 px rounded tile (`SELECTION` fill) with the app's first letter in `TEXT2`.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn chips_caps_at_six() // 0→(0,0), 3→(3,0), 6→(6,0), 8→(6,2)
#[test] #[ignore] fn real_window_icons() // read-only: lists window_list() and prints, per window, whether IconCache finds an icon and which source; asserts at least one icon found
```

- [ ] **Step 2: Run** `cargo test --lib chips_caps_at_six` — Expected: FAIL.
- [ ] **Step 3: Implement.** Line 2 of an entry row: collapsed with windows → chevron `›` (TEXT4), icons per `chips`, `+N` (TEXT4), then `  ·  <path>` for a workspace; expanded → chevron `⌄`, `N windows  ·  <path>` (`1 window`); a collapsed row with `hit` keeps today's `hit` text after the icons; Closed → path only, no chevron. Window rows draw their icon before the title (text starts after it). Chevrons: the `Segoe Fluent Icons`/`Segoe MDL2 Assets` glyphs if `draw.rs` already loads one, else the plain characters. Then run the ignored check on this machine once: `cargo test --lib real_window_icons -- --ignored --nocapture`, paste its output into the report, and add a one-line verified note to CLAUDE.md "Verified … on this machine" with the date and what was found.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: palette rows show their windows' app icons`

### Task 4: Build and hand over

- [ ] **Step 1:** `cargo build --release && cargo test && for t in tests/bash/test_*.sh; do bash "$t" | grep -c '^FAIL'; done` — Expected: all pass, 0 FAIL each.
- [ ] **Step 2:** Stop. Ask the user to install from the worktree and try: blank palette (rows only, icons), Right/Right/Left on a workspace, Left from a window row, typing a word that is only in a Chrome tab title, Enter on a window row of another workspace.
