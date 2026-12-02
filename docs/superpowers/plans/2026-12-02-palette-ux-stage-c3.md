# Palette UX Stage C3 Implementation Plan: Move to as a cascade

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the search-box picker with a second panel, `Move to`, that cascades to the right of the window's actions panel (the palette widens), or, without room on the monitor, shifts both panels left over the list.

**Architecture:** The placement decision and the geometry of each arrangement are pure functions in `draw.rs` (unit-tested). `win32.rs` swaps `Mode::Pick` (search-box chip, list rows replaced) for `Mode::MoveTo`: a second panel child window with its own filter EDIT and its own drawn list of `pick_rows`. Everything Pick-only (chip, `PICK_CUE`, `Layout.chip`, `search_text` offset, `refill_pick`, `enter_pick`/`leave_pick`) is removed.

**Tech Stack:** Rust, `windows` crate (Win32 palette). Cross-compiled to `x86_64-pc-windows-gnu`; tests run through WSL interop.

**Spec:** `docs/superpowers/specs/2026-12-01-palette-ux-review-design.md`, Stage C "Move to workspace" (revised 2026-12-02). Mockup: https://claude.ai/artifact/KbcfrRMSHRqF1iQRb6j3xJ#page-round2, board 2B (`R2Cascade`), and step 1 (`R2Menu`).

## Global Constraints

- Work in `/home/haoran/haoran/linch-ux` (branch `feat/palette-ux`, equal to `master` at 27efcbf when this plan starts). Never run `cargo test -- --ignored`.
- Comments follow `~/.claude/rules/COMMENTS.md`: what the code does now; no history; doc ≤ 6 lines, code comment ≤ 4.
- Keep `CLAUDE.md` (`linchd.exe` line, `src/palette/` paragraph) and `README.md` (Palette section) true for every behaviour a task changes, in that task's commit.
- Palette rule: never call Win32 inside `with(|p| ..)`. All palette text goes through `draw_text` (never pass "" to `DrawTextW`).
- Panel width `PANEL_WIDTH` (258 px at 96 DPI, DPI-scaled); slide 150 ms, instant with animation effects off (as the actions panel).
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage only the files you changed.

## Review Focus

- Palette near the right edge of a monitor (or a monitor to the right of the primary one): never drawn past the work area — it shifts instead of widening. → Task 1 tests.
- Every way out of `Move to` (Esc, Left at filter start, Enter/click success and failure, blur, hotkey again, hide/show) restores the palette's width/position and the actions panel's place; no stuck second panel next open. → Task 2 manual list + reviewer check.
- The list underneath keeps its selection, expansion and scroll through `Move to` and back. → Task 2.
- Filter typing never reaches the search box; the search box is read-only and dimmed while panels are open. → Task 2.
- More workspaces than fit the panel: the `Move to` list scrolls with the selection and keeps a row of margin. → Task 2.

---

### Task 1: Cascade geometry

**Files:**
- Modify: `src/palette/draw.rs` (placement + layout, hints, tests)

**Interfaces:**
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq)] pub enum Cascade { Widen, Shift }` and `pub fn cascade(window: RECT, work: RECT, panel_width: i32) -> Cascade` — `Widen` when `window.right + panel_width <= work.right`, else `Shift`.
  - `layout(dpi, rows, panels: Panels)` where `#[derive(Clone, Copy, Debug, PartialEq)] pub enum Panels { None, One, Two(Cascade) }` replaces the `panel_open: bool` argument. `Layout` gains `panel: Option<RECT>` (the actions panel) and `move_to: Option<RECT>` (the second panel), both in client coordinates; `width` grows by one panel width for `Two(Widen)`. Geometry: `One` as today (panel at the right of the list area, rows narrowed beside it). `Two(Widen)`: search box, list area and actions panel exactly where `One` puts them; `move_to` one panel width to the right of the actions panel; footer spans the new width. `Two(Shift)`: width unchanged; `move_to` where `One` puts the actions panel; the actions panel one panel width further left; rows narrowed to the space left of it (never below 0 width). Remove `Layout.chip`, `chip_rect`, `chip_title_width`, `chip_text_width`, `chip_parts`, `PickChip`, `PICK_CUE`, `search_text`'s chip argument and their tests.
  - `HintMode::MoveTo` → `[("↑↓", "Select"), ("Enter", "Move"), ("←", "Back"), ("Esc", "Back")]`; `HintMode::Pick` removed.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn cascade_widens_when_there_is_room()        // window 100..740, work 0..1920, panel 258 → Widen; work right 998 exactly → Widen
#[test] fn cascade_shifts_at_the_right_edge()          // work right 997 → Shift; a monitor at x 1920..3840 with window 3100..3740 → Shift
#[test] fn layout_two_widen_adds_a_panel_to_the_right() // width == One width + 258 (96 dpi); panel == One's panel; move_to.left == panel.right
#[test] fn layout_two_shift_moves_the_actions_panel_left() // width == One width; move_to == One's panel rect; panel.right == move_to.left; rows.right <= panel.left
#[test] fn hints_move_to()
```

- [ ] **Step 2: Run** `cargo test --lib palette::draw` — Expected: FAIL.
- [ ] **Step 3: Implement** the interfaces above; `win32.rs` call sites pass `Panels::None`/`Panels::One` for now and keep compiling (Pick may be stubbed out of the build in this task only if Task 2 removes it — prefer leaving Pick working until Task 2).
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: palette layout for a cascading second panel`

### Task 2: The `Move to` panel

**Files:**
- Modify: `src/palette/win32.rs` (Mode, state, open/close, keys, clicks, paint, slide, placement; remove Pick), `src/palette/draw.rs` (`draw_move_to` panel painting, menu item chevron), `src/palette/mod.rs` (menu label), `README.md`, `CLAUDE.md`

**Interfaces:**
- Consumes: Task 1's `Cascade`, `cascade`, `Panels`, `Layout.panel`/`move_to`, `HintMode::MoveTo`; existing `pick_rows`, `pick_for`-style exclude logic, `move_request`, `switch`, `scroll_top`, icon/`draw_text` helpers.
- Produces: `Mode::MoveTo`; palette state `move_to: Option<MoveTo>` with `struct MoveTo { hwnd: i64, exclude: Option<Target>, cascade: Cascade, filter: String, rows: Vec<Entry>, selected: usize, top: usize, from_left: i32 /* palette x before widening/shift, to restore */ }`. Menu item label `Move to workspace` drawn with a trailing `›` chevron (icon font U+E76C, else `›`).

- [ ] **Step 1: Write failing tests** (pure helpers)

```rust
#[test] fn move_to_rows_filter_and_keep_selection_in_range() // filter "sal" → salary only, selected 0; empty filter → all, A–Z
#[test] fn move_to_back_returns_to_the_menu_on_move()       // back target: Menu with the MoveToWorkspace item selected
#[test] fn move_to_selection_scrolls_with_margin()          // reuses scroll_top over the panel's row heights
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Right or Enter on `MoveToWorkspace` in Menu mode opens `Move to`: compute `cascade(window rect, work area of the palette's monitor, scaled PANEL_WIDTH)`; for `Widen` grow the palette window by one panel width to the right (left edge fixed); for `Shift` keep its size; relayout with `Panels::Two(..)`; show a second panel child window (the `linch-panel` class) at `Layout.move_to`, sliding in from the right like the actions panel; show and focus a filter EDIT inside it (styled like the rename field, underline in the accent); first row selected. The actions panel stays visible with `Move to workspace` highlighted (not focused).
  - Keys in MoveTo: typing edits the filter and refreshes `rows` via `pick_rows`; Up/Down move the selection (no wrap, scroll margin); Enter or a click on a row → `switch(Request::MoveWindow{..}, Some(hwnd))`; Esc, or Left with the filter caret at 0 → close `Move to` (slide out, then restore width/position and `Panels::One`), Menu mode, `Move to workspace` selected.
  - `hide`/`show`/`reset_mode` drop `move_to` and restore the window's width/position before the next show.
  - Remove Pick mode entirely (state, chip, cue, `refill_pick`, `enter_pick`, `leave_pick`, `edits_query` cases) and its tests; the search box never acts as a picker.
  - Footer in MoveTo from `HintMode::MoveTo`.
  - Also fix the parked C2 nits: `run_item` reads the list handle out of `with` before calling `selected`; restore `selected`'s own doc line (the one left above `list_top`).
  - Docs: README Palette section and CLAUDE.md (`linchd.exe` line, palette paragraph) describe the cascade, its shift fallback, and drop the picker.
- [ ] **Step 4: Run** `cargo test` and `cargo build --release` — Expected: PASS, no warnings.
- [ ] **Step 5: Commit** `feat: Move to workspace cascades a second panel`

### Task 3: Build and hand over

- [ ] **Step 1:** `cargo build --release && cargo test && for t in tests/bash/test_*.sh; do bash "$t" | grep -c '^FAIL'; done` — Expected: all pass, 0 FAIL each.
- [ ] **Step 2:** Stop. Ask the user to install and try: Right on a Chrome window row → Right on Move to workspace (palette widens, second panel) → type, Enter; Esc back to actions; the same with the palette on the right edge of a monitor (panels shift left instead).
