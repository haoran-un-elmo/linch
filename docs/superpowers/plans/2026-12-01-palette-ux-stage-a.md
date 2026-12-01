# Palette UX Stage A Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fewer keystrokes in the palette: A–Z live workspaces, previous desktop preselected, ranked search, Esc clears the query, one-row scroll margin.

**Architecture:** Ordering, ranking and selection are pure functions in `src/palette/mod.rs` (unit-tested). The daemon worker (`src/daemon.rs`) tracks the previous desktop in `State` and marks it on palette entries. Win32 glue (`src/palette/win32.rs`, `draw.rs`) only calls the pure functions; Esc and scroll logic get small pure helpers there.

**Tech Stack:** Rust, `windows` crate (Win32 list box), serde. Cross-compiled to `x86_64-pc-windows-gnu`; tests run through WSL interop.

**Spec:** `docs/superpowers/specs/2026-12-01-palette-ux-review-design.md` (Stage A section)

## Global Constraints

- Build/test from the worktree `/home/haoran/haoran/linch-ux`: `cargo test` (default target is Windows; test paths are Windows paths). Never run `cargo test -- --ignored`.
- New `State` fields: `#[serde(default)]` so existing `state.json` files load.
- Comments follow `~/.claude/rules/COMMENTS.md`: describe what the code does now; no history; doc ≤ 6 lines, code comment ≤ 4.
- Keep `CLAUDE.md` (Layout → `src/palette/` paragraph) and `README.md` (Palette section) true for every behaviour a task changes, in that task's commit.
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- Whitespace-only query (`"   "`) is a blank query: groups and headers shown, previous desktop preselected, Esc hides. → Task 1 and Task 3 tests.
- Previous desktop no longer exists (removed, or a workspace closed since): selection falls back to the current row, then row 0. → Task 2 test.
- Old `state.json` without the new fields loads, and the daemon restarting keeps the previous desktop. → Task 2 test.
- Multi-term query where one term only hits a window title: entry still listed, ranked below title hits. → Task 1 test.
- List shorter than the view, or selection on first/last row: scroll top unchanged / no margin forced past the ends. → Task 4 test.

---

### Task 1: A–Z live workspaces and ranked matching

**Files:**
- Modify: `src/palette/mod.rs` (`entries`, new `rank`, `rows`, `starts_group`, tests)
- Modify: `src/daemon.rs` (`go`, its tests)
- Modify: `src/palette/draw.rs:600` (`draw_row`), `src/palette/win32.rs:386,849` (callers of `starts_group`)

**Interfaces:**
- Produces: `pub fn rank(entries: &[Entry], query: &str) -> Vec<Entry>`; `pub fn starts_group(entries: &[Entry], i: usize, ranked: bool) -> bool`; `pub fn is_ranked(query: &str) -> bool` (true when the query has a non-whitespace char).

- [ ] **Step 1: Write failing tests in `src/palette/mod.rs` tests**

```rust
#[test] fn live_workspaces_are_alphabetical() // desktops order [zeta, alpha] → live rows "alpha", "zeta"
#[test] fn rank_prefers_title_prefix_over_word_start_over_substring_over_search_over_window() {
    // titles: "xdoc" (substring), "my-doc" (word start), "doc-intel" (prefix),
    // "other" with cwd containing "doc" (search), "plain" with a window titled "doc.txt" (window)
    // rank(.., "doc") titles == ["doc-intel", "my-doc", "xdoc", "other", "plain"]
}
#[test] fn rank_ties_go_workspaces_desktops_closed_then_az() // desktop "Docs", live "docs-b", closed "docs-a", live "docs-a"
    // → ["docs-a"(live), "docs-b", "Docs", "docs-a"(closed)]
#[test] fn rank_sums_terms() // "sal fix": "salary: fix-login" (0+1) before "salary" whose branch has "fix" (0+3)
#[test] fn rank_blank_or_whitespace_keeps_order() // rank(e, "   ") == filter(e, "")
#[test] fn rank_drops_entries_missing_a_term()
#[test] fn starts_group_is_false_when_ranked()
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL (`rank` not found, live order wrong).

- [ ] **Step 3: Implement**
  - `entries`: sort live by `alphabetical(&a.name, &b.name)` only; drop the `position` closure; update the doc comment.
  - `rank`: `filter(entries, query)`, then when `is_ranked(query)` a stable sort by `(score, kind_order, alphabetical(title))`. Kind order: Live 0, Unmanaged 1, Closed 2. Score = sum over lowercased terms of the best tier: 0 title starts with term; 1 term occurs at a word start in title (preceded by a char that is not alphanumeric); 2 title contains; 3 `search` contains; 4 a window label contains.
  - `rows`: iterate `rank(entries, query)` instead of filtering each entry; window-row logic unchanged.
  - `starts_group(.., ranked)`: `false` when `ranked`. `draw_row` gains `ranked: bool`; win32 passes `is_ranked(&query)` (store it on `Palette` in `refill`, as `ranked: bool`, set alongside `shown`).
  - `daemon::go`: first entry of `palette::rank(&entries, query)`.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS. Fix existing tests that assumed desktop order for live rows or first-in-list `go` results (update their expectations to the new order; don't delete them).

- [ ] **Step 5: Docs and commit.** CLAUDE.md `src/palette/` paragraph and README Palette section: live rows A–Z; typing ranks best match first (name prefix, word start, name, other fields, window titles), headers hidden; `linch go` uses the same ranking.

```bash
git add -A src CLAUDE.md README.md
git commit -m "feat: rank palette matches and list live workspaces A–Z"
```

### Task 2: Preselect the previous desktop

**Files:**
- Modify: `src/state.rs` (`State` fields, `see_desktop`)
- Modify: `src/daemon.rs` (worker `serve` and `tick`, `Request::Entries` handler)
- Modify: `src/palette/mod.rs` (`Entry.previous`, `mark_previous`, `initial_selection`)

**Interfaces:**
- Consumes: `rank`, `rows` from Task 1.
- Produces: `State.seen_desktop: Option<String>`, `State.previous_desktop: Option<String>` (serde default); `impl State { pub fn see_desktop(&mut self, guid: &str) }`; `Entry.previous: bool` (serde default); `pub fn mark_previous(entries: &mut [Entry], state: &State, guid: &str)`.

- [ ] **Step 1: Write failing tests**

```rust
// state.rs
#[test] fn see_desktop_moves_last_seen_to_previous() // see "a", see "b" → previous Some("a"), seen Some("b"); see "b" again → unchanged
#[test] fn old_state_without_desktop_fields_loads() // JSON without the keys → both None
// palette/mod.rs
#[test] fn mark_previous_marks_desktop_or_live_workspace_not_closed()
#[test] fn initial_selection_prefers_previous_then_current_then_zero() // blank query; "  " counts as blank; non-blank → 0
// daemon.rs (fake WinSys)
#[test] fn entries_mark_previous_desktop() // switch A→B via fake, Request::Entries → entry for A has previous
#[test] fn tick_tracks_a_manual_switch_as_previous() // worker: tick on A, fake switch_to(B), tick → state.previous_desktop == A, saved state has it
```

- [ ] **Step 2: Run** `cargo test` — Expected: FAIL (fields/functions missing).

- [ ] **Step 3: Implement**
  - `see_desktop`: if `seen_desktop != Some(guid)`, `previous_desktop = seen_desktop.take()`, `seen_desktop = Some(guid)`.
  - Worker: a method `fn see_current_desktop(&mut self)` reading `self.ws.current_desktop()` (ignore errors) and calling `see_desktop`; call it in `serve` before `handle` and after it, and in `tick` after `sync`. The existing `self.state != before` check then saves it.
  - `mark_previous`: same desktop match as `mark_current` (share one private helper); closed and window entries never previous. `Request::Entries` calls it when `state.previous_desktop` is set.
  - `initial_selection`: blank query → first non-window row with `previous`, else first non-window row with `current`, else 0.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS.

- [ ] **Step 5: Docs and commit.** CLAUDE.md: replace "selection starts on the current row" with "selection starts on the previous desktop's row (`State.previous_desktop`, tracked by the worker per request and tick), else the current row"; README Palette: "Opens with the desktop you were on before selected, so hotkey + Enter goes back."

```bash
git commit -am "feat: palette preselects the previous desktop"
```

### Task 3: Esc clears the query first

**Files:**
- Modify: `src/palette/win32.rs` (`search_proc`, new helper, tests)
- Modify: `src/palette/draw.rs` (`hints`, tests)

**Interfaces:**
- Produces: `fn list_escape(query: &str) -> ListEscape` with `enum ListEscape { Clear, Hide }` (win32.rs, private); `pub fn hints(mode: HintMode, has_actions: bool, has_query: bool)`.

- [ ] **Step 1: Write failing tests**

```rust
// win32.rs
#[test] fn escape_clears_a_query_then_hides() // "abc" → Clear; "" → Hide; "  " → Clear
// draw.rs
#[test] fn hints_list_esc_follows_query() // List, has_query true → last hint ("Esc", "Clear"); false → ("Esc", "Close")
```

- [ ] **Step 2: Run** `cargo test --lib palette::` — Expected: FAIL.

- [ ] **Step 3: Implement.** `search_proc` `(Some(VK_ESCAPE), true)`: `Clear` → `SetWindowTextW(search, w!(""))` (its `EN_CHANGE` refills the list); `Hide` → `hide()`. `list_escape` returns `Clear` for any non-empty text (whitespace included, so the box really empties). `hints` List variants take `has_query`; `paint` passes whether the search text is non-empty; `refill` invalidates the footer rect so the hint updates as you type.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS.

- [ ] **Step 5: Docs and commit.** README/CLAUDE.md: "Esc clears the query; on an empty query it hides."

```bash
git commit -am "feat: Esc clears the palette query before hiding"
```

### Task 4: One-row scroll margin

**Files:**
- Modify: `src/palette/win32.rs` (`move_selection`, `show_rows`, new helper, tests)

**Interfaces:**
- Consumes: `row_height(dpi, kind, titled)` from `draw.rs`; `starts_group(.., ranked)` from Task 1.
- Produces: `fn scroll_top(selection: usize, top: usize, heights: &[i32], view: i32) -> usize` (private, pure).

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn scroll_top_keeps_a_row_above_and_below() {
    let h = [10; 20]; // view 80 = 8 rows
    assert_eq!(scroll_top(5, 5, &h, 80), 4);   // moving up onto the top row: show the one above
    assert_eq!(scroll_top(7, 0, &h, 80), 1);   // row 8 below must be fully visible
    assert_eq!(scroll_top(0, 3, &h, 80), 0);   // first row: no margin above
    assert_eq!(scroll_top(19, 0, &h, 80), 12); // last row: no margin below
    assert_eq!(scroll_top(3, 0, &h[..5], 80), 0); // all rows fit
}
#[test] fn scroll_top_handles_taller_group_rows() // heights [20,10,10,20,10,...], view 50: selection 2 from top 0 → top such that row 3 (20 px) fully fits
```

- [ ] **Step 2: Run** `cargo test --lib palette::win32` — Expected: FAIL.

- [ ] **Step 3: Implement.** `scroll_top`: `want_top = selection.saturating_sub(1)`; if `top > want_top` return `want_top`. Else let `want_bottom = min(selection + 1, len - 1)`; advance `top` until rows `top..=want_bottom` fit in `view` (sum of heights ≤ view) or `top == want_top`. Apply with `LB_GETTOPINDEX`/`LB_SETTOPINDEX` after every `LB_SETCURSEL` in `move_selection` and in `show_rows` (after `relayout`, so `p.layout.rows` height is the view); heights from `row_height(dpi, kind, starts_group(&p.shown, i, p.ranked))`.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS.

- [ ] **Step 5: Docs and commit.** CLAUDE.md palette paragraph: "the list keeps one row of margin above and below the selection when scrolling."

```bash
git commit -am "feat: keep a row of scroll margin around the palette selection"
```

### Task 5: Install and hand over for desktop testing

- [ ] **Step 1:** `cargo build --release && bash tests/bash/test_linch.sh` — Expected: build OK, all `ok`.
- [ ] **Step 2:** Stop. Ask the user to install from the worktree (`bash scripts/install.sh`) and try: hotkey + Enter goes back; typing `doc`-style queries; Esc twice; scrolling through a long list.

### Task 6: Previous desktop skips gone and closed desktops

Added after review (user decision 2026-12-01): after closing a workspace, hotkey + Enter goes back to the desktop before it.

**Files:**
- Modify: `src/state.rs` (replace `seen_desktop`/`previous_desktop` with a history; tests)
- Modify: `src/daemon.rs` (`Request::Entries` handler ~line 145; worker `see_current_desktop` doc; tests ~1065-1127)

**Interfaces:**
- Consumes: `mark_previous(entries, state, guid)`, `initial_selection` from Task 2 (unchanged).
- Produces: `State.desktop_history: Vec<String>` (`#[serde(default)]`, most recent first, the current desktop at index 0, no duplicates, at most `DESKTOP_HISTORY = 10` entries); `State::see_desktop(&mut self, guid: &str)` (moves or inserts `guid` at the front, truncates); `State::previous_desktop(&self, desktops: &[DesktopInfo]) -> Option<&str>`: the first history entry after index 0 that is in `desktops` and is not the `desktop_guid` of a closed workspace. `seen_desktop` and `previous_desktop` fields are removed (an old `state.json` carrying them still loads: serde ignores unknown fields).

- [ ] **Step 1: Write failing tests**

```rust
// state.rs
#[test] fn see_desktop_keeps_a_deduped_capped_history() // see a,b,a → ["a","b"]; 12 distinct → len 10, newest first
#[test] fn previous_desktop_skips_gone_and_closed_desktops() // history [c,b,a]; desktops {a,c}: b gone → Some("a"); b present but a closed workspace's desktop_guid → Some("a"); only current left → None
#[test] fn old_state_with_seen_and_previous_fields_loads() // JSON with "seen_desktop"/"previous_desktop" keys → loads, history empty
// daemon.rs (fake WinSys): rewrite the Task 2 daemon tests on the history, plus
#[test] fn closing_the_previous_workspace_falls_back_to_the_one_before() // visit A, B (workspace), C; close B's workspace (desktop removed); Request::Entries marks A previous
```

- [ ] **Step 2: Run** `cargo test --lib state:: daemon::` — Expected: FAIL.

- [ ] **Step 3: Implement** the fields and methods above; `Request::Entries` calls `mark_previous` with `state.previous_desktop(&d)` (the desktops it already listed). Update doc comments, CLAUDE.md (`State.previous_desktop` mention → desktop history) and the spec's Default selection line if wording differs.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git commit -am "feat: previous desktop skips removed and closed desktops"
```
