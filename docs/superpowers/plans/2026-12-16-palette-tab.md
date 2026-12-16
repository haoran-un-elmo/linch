# Palette Tab Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In the palette's main list, Tab (or Shift+Tab) moves the selection between the previous desktop's row and the current desktop's row, without switching.

**Architecture:** Pure helper `tab_target` in `src/palette/mod.rs` over `Entry.previous`/`Entry.current`; `search_proc` in `src/palette/win32.rs` handles `VK_TAB` in `Mode::List` beside Up/Down, using the same select/scroll/footer path as `move_selection`, and swallows the Tab `WM_CHAR`.

**Tech Stack:** Rust, Win32 (`windows` 0.58).

**Spec:** `docs/superpowers/specs/2026-12-16-palette-tab-design.md`

## Global Constraints

- Main list only (`Mode::List`); ignored while a side panel is open (the existing `panel_open` arms already swallow keys there).
- Tab never switches desktops and never edits the query.
- Shift+Tab = Tab.
- No footer change.
- Comments: what the code does now, no history; doc ≤ 6 lines.

## Review Focus

1. No `previous` row (fresh state, no history): Tab goes to `current`; neither listed: nothing. Test `tab_target_without_previous`.
2. A query filters out one target: Tab goes to the other; filters both: `None`. Test `tab_target_when_filtered`.
3. Selection on a window row or another row: Tab goes to `previous`. Test `tab_target_from_another_row`.
4. Window rows never count as targets even though they are listed between rows (`current`/`previous` are only set on non-window rows; assert anyway). Covered in `tab_target_from_another_row`.
5. The Tab character must not beep or reach the EDIT (manual check at handover).

---

### Task 1: Tab toggles the selection

**Files:**
- Modify: `src/palette/mod.rs` (`tab_target` + tests)
- Modify: `src/palette/win32.rs` (`search_proc`, a `tab_selection()` beside `move_selection`)
- Modify: `CLAUDE.md` (Architecture palette bullet and the `src/palette/` layout text: Tab)

**Interfaces:**
- Produces: `pub fn tab_target(rows: &[Entry], selected: Option<usize>) -> Option<usize>`: index of the `previous` row unless `selected` is already it, in which case the `current` row; a missing target falls back to the other; `None` when neither is listed. Only rows with `kind != EntryKind::Window` count.

- [ ] **Step 1: Write the failing tests** in `src/palette/mod.rs` (build rows with the existing `named(...)` helper and set `current`/`previous`):

```rust
#[test]
fn tab_target_toggles_previous_and_current() {
    let mut r = vec![named("a", EntryKind::Live, ""), named("b", EntryKind::Live, ""), named("c", EntryKind::Unmanaged, "")];
    r[0].current = true;
    r[2].previous = true;
    assert_eq!(tab_target(&r, Some(2)), Some(0));
    assert_eq!(tab_target(&r, Some(0)), Some(2));
}

#[test]
fn tab_target_from_another_row() {
    let mut r = vec![named("a", EntryKind::Live, ""), named("w", EntryKind::Window, ""), named("b", EntryKind::Live, "")];
    r[0].current = true;
    r[2].previous = true;
    assert_eq!(tab_target(&r, Some(1)), Some(2));
    assert_eq!(tab_target(&r, None), Some(2));
    r[1].previous = true; // a window row never counts
    r[2].previous = false;
    assert_eq!(tab_target(&r, Some(0)), Some(0));
}

#[test]
fn tab_target_without_previous() {
    let mut r = vec![named("a", EntryKind::Live, ""), named("b", EntryKind::Live, "")];
    r[1].current = true;
    assert_eq!(tab_target(&r, Some(0)), Some(1));
    assert_eq!(tab_target(&r, Some(1)), Some(1));
    r[1].current = false;
    assert_eq!(tab_target(&r, Some(0)), None);
}

#[test]
fn tab_target_when_filtered() {
    let mut r = vec![named("a", EntryKind::Live, "")];
    r[0].previous = true; // current filtered out
    assert_eq!(tab_target(&r, Some(0)), Some(0));
    assert_eq!(tab_target(&[], None), None);
}
```

- [ ] **Step 2: Run** `cargo test --lib tab_target` → compile error (`tab_target` missing).

- [ ] **Step 3: Implement** `tab_target`; then in `win32.rs` add `unsafe fn tab_selection()` that reads `p.shown`, the list's selection and the footer like `move_selection`, sets `LB_SETCURSEL` to `tab_target(...)` when it is `Some`, calls `apply_scroll_margin()` and invalidates the footer. In `search_proc`: `(Some(VK_TAB), Mode::List) => tab_selection(),` beside Up/Down, and extend the beep-swallowing `WM_CHAR` arm to `0x09`. Update `CLAUDE.md` (palette: "Tab moves the selection between the previous and the current desktop's rows").

- [ ] **Step 4: Run** `cargo test` → all PASS (`tests/daemon_ipc.rs` may fail on a cold first run; re-run once).

- [ ] **Step 5: Commit** — `feat: Tab toggles the palette selection between current and most recent`

- [ ] **Step 6 (controller):** `bash scripts/install.sh`; hand to the user: Win+Alt+Space, Tab, Tab, then Enter; also type a letter first, and open a panel and press Tab (nothing happens, no beep).
