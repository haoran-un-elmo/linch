# Palette Window Search Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Enter on a palette row matched through a window focuses that window, not just its desktop.

**Architecture:** Commit `1c869f9` (branch `window-search`) already searches rows by window title/app and shows the matched window. This plan carries each window's hwnd through to the matched `hit`, and has the palette focus it after the switch, falling back to today's focus target. No IPC change.

**Tech Stack:** Rust, `windows` crate, `winvd`. Cross-compiled to `x86_64-pc-windows-gnu`; tests run as Windows `.exe`s via WSL interop.

**Spec:** `docs/superpowers/specs/2026-11-27-window-search-design.md`

## Global Constraints

- Work in worktree `/home/haoran/haoran/linch.worktrees/window-search`, branch `window-search`.
- Build: `cargo build --release`. Tests: `cargo test`. Never run `cargo test -- --ignored` wholesale (it touches real desktops); a single named read-only ignored test is fine.
- The daemon log may record window counts and timings, never window titles.
- Comments follow `~/.claude/rules/COMMENTS.md`: no change history, terse.

## Review Focus

1. Window list fails (winvd/COM error): palette must still open with normal rows, no window matches. → Task 1 test `entries_survive_window_list_failure`.
2. Matched window closed between palette open and Enter: focus must fall back to the worker's window, then the shell, else Windows follows the old foreground window back to the previous desktop. → Task 2 test `focus_candidates_order`.
3. Live workspace without `desktop_guid`: gets no windows, no panic. → Task 1 test `workspace_without_desktop_gets_no_windows`.
4. Query term in both search text and a window: no `hit`, detail line unchanged. → covered by existing `window_titles_and_apps_match_and_name_the_hit` (`docs` case); keep it.
5. Untitled windows: never listed, never a hit. → Task 1 test `untitled_windows_are_skipped`.

---

### Task 1: Carry window hwnds into palette entries

**Files:**
- Modify: `src/winsys/mod.rs` (`WindowInfo`), `src/winsys/real.rs` (`window_list`), `src/winsys/fake.rs` (`window_list`, new `fail_window_list`)
- Modify: `src/palette/mod.rs` (`WindowHit`, `Entry.windows`, `Entry.hit`, `add_windows`, `filter`, tests)
- Modify: `src/palette/draw.rs:201` (detail line uses `hit.label`)
- Modify: `src/daemon.rs` (test only)

**Interfaces:**
- Produces:
  - `WindowInfo { hwnd: i64, desktop_guid: String, title: String, app: String }`
  - `pub struct WindowHit { pub hwnd: i64, pub label: String }` in `src/palette/mod.rs`, derives `Serialize, Deserialize, Clone, Debug, PartialEq`; `label` is `"{title}  ·  {app}"` (original case).
  - `Entry.windows: Vec<WindowHit>`, `Entry.hit: Option<WindowHit>` (both `#[serde(default)]`).
  - `FakeWinSys::fail_window_list(&self, fail: bool)`: while set, `window_list` errs.

- [ ] **Step 1: Update tests first**

In `src/palette/mod.rs` tests: `win(...)` takes an hwnd; in `window_titles_and_apps_match_and_name_the_hit` assert
`got[0].hit == Some(WindowHit { hwnd: 1, label: "Meet - abc-defg-hij - Google Chrome  ·  chrome".into() })` for `meet` (Meet window hwnd 1). Add:

```rust
#[test]
fn workspace_without_desktop_gets_no_windows() {
    let (mut s, d) = sample();
    s.workspaces[1].desktop_guid = None; // "b"
    let mut all = entries(&s, &d);
    add_windows(&mut all, &s, &[win(2, "g-b", "Huddle", "slack")]);
    assert!(filter(&all, "slack").is_empty());
}

#[test]
fn untitled_windows_are_skipped() {
    let (s, d) = sample();
    let mut all = entries(&s, &d);
    add_windows(&mut all, &s, &[win(3, "x1", "", "slack")]);
    assert!(filter(&all, "slack").is_empty());
}
```

In `src/daemon.rs` tests add `entries_carry_windows` (FakeWinSys window on CF desktop with `set_title(…, "Meet - x")`, `set_process(…, "chrome.exe")`; the CF entry's `windows` is `[WindowHit { hwnd, label: "Meet - x  ·  chrome" }]`) and `entries_survive_window_list_failure` (`f.fail_window_list(true)`; `r.ok`, same three titles as `entries_lists_workspaces_and_desktops`, every `windows` empty).

- [ ] **Step 2: Run, expect compile failure** — `cargo test --lib` fails on `WindowHit`/`fail_window_list` missing.

- [ ] **Step 3: Implement** — add `hwnd` to `WindowInfo` and fill it in real and fake `window_list`; `add_windows` builds `WindowHit`s; `filter` matches on lowercased `label`s and sets `hit` to the chosen `WindowHit` (same choice rule as now); `draw.rs` shows `e.hit.as_ref().map_or(&e.detail, |h| &h.label)`; fake `window_list` returns `Err` when `fail_window_list` is set.

- [ ] **Step 4: Run** `cargo test` — expect all pass.

- [ ] **Step 5: Commit** `feat: carry window handles into palette matches`

### Task 2: Enter focuses the matched window

**Files:**
- Modify: `src/palette/win32.rs` (`activate`, `focus_after_switch`, new `focus_candidates`, test)
- Modify: `CLAUDE.md` (Layout: palette search note)

**Interfaces:**
- Consumes: `Entry.hit: Option<WindowHit>` from Task 1.
- Produces: `fn focus_candidates(hit: Option<i64>, worker: Option<i64>, shell: i64) -> Vec<i64>` — `[hit, worker, shell]` in that order, dropping `None`, `0` and duplicates.

- [ ] **Step 1: Write the failing test** in `win32.rs` tests:

```rust
#[test]
fn focus_candidates_order() {
    assert_eq!(focus_candidates(Some(7), Some(3), 9), [7, 3, 9]);
    assert_eq!(focus_candidates(None, Some(3), 9), [3, 9]);
    assert_eq!(focus_candidates(Some(3), Some(3), 0), [3]);
    assert_eq!(focus_candidates(None, None, 0), Vec::<i64>::new());
}
```

- [ ] **Step 2: Run** `cargo test --lib focus_candidates_order` — expect compile failure.

- [ ] **Step 3: Implement** `focus_candidates`; `activate` takes the row's `hit.hwnd` along with its target; `focus_after_switch(hit, resp.focus_hwnd)` tries each candidate with `RealWinSys.focus_window` until one succeeds, logging each failure. Update its doc comment.

- [ ] **Step 4: Run** `cargo test` and `cargo build --release` — expect pass, no warnings.

- [ ] **Step 5: Update CLAUDE.md** Layout bullet for `src/palette/`: rows also match the titles/apps of their desktop's windows (`WinSys::window_list`); a window-matched row shows that window and Enter focuses it.

- [ ] **Step 6: Commit** `feat: focus the matched window on Enter`

### Task 3: Manual check (user)

- [ ] Run `bash scripts/install.sh` from the worktree; user types `slack`, Enter → Slack desktop with Slack focused; minimised Meet window → restored and focused.
