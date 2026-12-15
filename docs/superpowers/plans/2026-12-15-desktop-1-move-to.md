# Desktop 1 in `Move to` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The palette's `Move to` panel offers a **Desktop 1** row first; Enter moves the window to Windows' first desktop, switches there and focuses it.

**Architecture:** A new daemon request `MoveToFirstDesktop { hwnd }` handled in `src/move_window.rs` beside `move_window`. The palette marks the first desktop's entry (`Entry.first_desktop`), `pick_rows` puts it first, and `move_request` maps it to the new request. The toast and focus follow the existing `switched` reply path.

**Tech Stack:** Rust, `winvd`, Win32 (`windows` 0.58); tests via `FakeWinSys`.

**Spec:** `docs/superpowers/specs/2026-12-15-windows-sessions-and-apps-design.md` (section "Desktop 1 in `Move to`", stage 1).

## Global Constraints

- linch never renames or removes the first desktop; moving a window onto it is allowed.
- Same refusal as `move_window`: a live workspace's terminal can't be moved (error text `a workspace's own terminal can't be moved`).
- A Chrome window that moves leaves any workspace that recorded it (`chrome_hwnd` cleared).
- Row label is `desktop_label(0, d)`: "Desktop 1" while the first desktop is unnamed (it is on this machine), else its name.
- Build: `cargo build --release`; tests: `cargo test`. Stop after the stage for the user to test on the real desktop.

## Review Focus

1. A window already on Desktop 1 (listed under the Desktop 1 row via window search) gets no Desktop 1 row in its `Move to` panel. Test in Task 2 (`move_to_on_desktop_1_has_no_desktop_1_row`).
2. A renamed first desktop still shows first, under its own name. Test in Task 2 (`pick_rows_puts_first_desktop_first`, named case).
3. Moving a workspace's recorded Chrome window to Desktop 1 clears that `chrome_hwnd`, so `linch browser` no longer targets it. Test in Task 1 (`first_desktop_takes_chrome_out_of_its_workspace`).
4. The window closed between opening the panel and Enter: the request fails, state unchanged, no switch. Test in Task 1 (`first_desktop_refuses_a_gone_window`).
5. A query that matches no workspace but matches "desktop"/"1" still lists the Desktop 1 row alone. Test in Task 2 (`pick_rows_puts_first_desktop_first`, query case).

---

### Task 1: Daemon request `MoveToFirstDesktop`

**Files:**
- Modify: `src/move_window.rs` (new fn + tests)
- Modify: `src/ipc.rs:45-52` (new `Request` variant)
- Modify: `src/daemon.rs:169` (dispatch), `src/daemon.rs:784` (`describe`), daemon tests near `move_window_request_replies_switched_and_focus` (`src/daemon.rs:1400`)
- Modify: `src/client.rs:61` (long timeout) and test `long_requests_get_the_long_timeout` (`src/client.rs:184`)

**Interfaces:**
- Produces: `Request::MoveToFirstDesktop { hwnd: i64 }` (doc: "Moves window `hwnd` to Windows' first desktop and switches there.").
- Produces: `pub fn move_to_first_desktop(state: &mut State, ws: &impl WinSys, hwnd: i64) -> Result<String>` in `src/move_window.rs`, returning the first desktop's label (`crate::palette::desktop_label(0, &desktops[0])`).

- [ ] **Step 1: Write the failing tests** in `src/move_window.rs` tests (reuse `setup()`: Main is the first desktop, current is Main; first switch to `a` with `f.switch_to(&a)` where a test needs to see the switch):

```rust
#[test]
fn first_desktop_moves_switches_and_names_it() {
    let (f, mut s, main, a, _) = setup();
    f.add_window(702, "Notepad", &a);
    f.switch_to(&a).unwrap();
    let label = move_to_first_desktop(&mut s, &f, 702).unwrap();
    assert_eq!(label, "Main"); // fixture's first desktop is named
    assert_eq!(f.desktop_of_window(702), Some(main.clone()));
    assert_eq!(f.current(), Some(main));
}

#[test]
fn first_desktop_label_for_an_unnamed_desktop() {
    let f = FakeWinSys::new();
    let first = f.add_desktop("");
    let other = f.add_desktop("x");
    f.add_window(703, "Notepad", &other);
    let mut s = State::default();
    assert_eq!(move_to_first_desktop(&mut s, &f, 703).unwrap(), "Desktop 1");
    assert_eq!(f.desktop_of_window(703), Some(first));
}

#[test]
fn first_desktop_takes_chrome_out_of_its_workspace() {
    let (f, mut s, main, _, b) = setup();
    f.add_window(600, CHROME_CLASS, &b);
    s.workspaces[1].chrome_hwnd = Some(600);
    move_to_first_desktop(&mut s, &f, 600).unwrap();
    assert_eq!(f.desktop_of_window(600), Some(main));
    assert_eq!(s.workspaces[1].chrome_hwnd, None);
}

#[test]
fn first_desktop_refuses_a_live_workspaces_terminal() {
    let (f, mut s, _, _, b) = setup();
    let before = s.clone();
    let e = move_to_first_desktop(&mut s, &f, 101).unwrap_err();
    assert_eq!(e.to_string(), "a workspace's own terminal can't be moved");
    assert_eq!(s, before);
    assert_eq!(f.desktop_of_window(101), Some(b));
}

#[test]
fn first_desktop_refuses_a_gone_window() {
    let (f, mut s, _, a, _) = setup();
    f.switch_to(&a).unwrap();
    let before = s.clone();
    assert!(move_to_first_desktop(&mut s, &f, 999).is_err());
    assert_eq!(s, before);
    assert_eq!(f.current(), Some(a));
}
```

If `FakeWinSys` has no `switch_to`/`current` helpers under those names, use the ones the existing tests use (`f.current()` is used in `moves_window_to_target_desktop_and_switches`; `switch_to` is the `WinSys` method).

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib move_window::tests::first_desktop`
Expected: compile error, `move_to_first_desktop` not found.

- [ ] **Step 3: Implement `move_to_first_desktop`** in `src/move_window.rs`

Order: refuse a live workspace's terminal (same check and message as `move_window`; factor the check into a private helper both call); fail if `!ws.is_window(hwnd)` with `window {hwnd} is gone`; `let desktops = ws.desktops()?`, take `desktops[0]` (error if empty); `ws.move_window`; if `ws.is_chrome_window(hwnd)`, clear every `chrome_hwnd == Some(hwnd)`; `ws.switch_to`; return the label. Update the module doc comment to cover both functions.

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib move_window`
Expected: all PASS.

- [ ] **Step 5: Add the request, dispatch, timeout and log text**

- `src/ipc.rs`: `MoveToFirstDesktop { hwnd: i64 }` after `MoveWindow`.
- `src/daemon.rs` dispatch, mirroring `MoveWindow`: on Ok(label), focus the window (warn on failure, same text as `MoveWindow`'s), reply `switched(label, Some(hwnd))`.
- `describe`: `format!("move window {hwnd} to the first desktop")`.
- `src/client.rs`: add the variant to the 45 s group; add `Request::MoveToFirstDesktop { hwnd: 1 }` to the `long` array in `long_requests_get_the_long_timeout`.

- [ ] **Step 6: Daemon test** beside `move_window_request_replies_switched_and_focus`:

```rust
#[test]
fn move_to_first_desktop_request_replies_switched_and_focus() {
    let f = FakeWinSys::new();
    let (mut s, main, _, desk) = setup(&f);
    f.add_window(701, "Notepad", &desk);
    let r = h(&mut s, &f, Request::MoveToFirstDesktop { hwnd: 701 });
    assert!(r.ok, "{}", r.message);
    assert_eq!(r.focus_hwnd, Some(701));
    assert_eq!(f.desktop_of_window(701), Some(main.clone()));
    assert_eq!(r.switched_to, Some(/* first desktop's label in this fixture */));
}
```

Fill the expected label from the daemon test `setup` (the name of its first desktop, or "Desktop 1" if unnamed).

- [ ] **Step 7: Run all tests**

Run: `cargo test`
Expected: all PASS.

- [ ] **Step 8: Commit**

```bash
git add src/move_window.rs src/ipc.rs src/daemon.rs src/client.rs
git commit -m "feat: daemon moves a window to the first desktop"
```

---

### Task 2: `Move to` panel lists Desktop 1 first

**Files:**
- Modify: `src/palette/mod.rs` (`Entry`, `entries`, `pick_rows`, tests; every `Entry { .. }` literal in the file)
- Modify: `src/palette/win32.rs` (`MoveTo::for_row` exclude, `move_request`, tests; `Entry` literals)
- Modify: `src/palette/draw.rs` (`Entry` literals in tests only, if any)

**Interfaces:**
- Consumes: `Request::MoveToFirstDesktop { hwnd: i64 }` (Task 1).
- Produces: `Entry.first_desktop: bool` (`#[serde(default)]`, doc: "On an unmanaged row: Windows' first desktop."), set by `entries` for desktop index 0 when it is unmanaged.
- Produces: `pick_rows(entries, query, exclude)` keeps its signature; its result now starts with the first-desktop entry when that entry passes `filter(query)` and is not `exclude`, followed by the ranked live workspaces as today.

- [ ] **Step 1: Write the failing tests** in `src/palette/mod.rs`:

```rust
#[test]
fn entries_mark_the_first_desktop() {
    let state = State::default();
    let desktops = vec![desk("g0", ""), desk("g1", "Docs")];
    let e = entries(&state, &desktops);
    assert!(e.iter().find(|e| e.title == "Desktop 1").unwrap().first_desktop);
    assert!(!e.iter().find(|e| e.title == "Docs").unwrap().first_desktop);
}

#[test]
fn pick_rows_puts_first_desktop_first() {
    let state = State { workspaces: vec![ws("a", "Alpha", Status::Live, 1)], ..State::default() };
    let desktops = vec![desk("g0", ""), desk("g-a", "a"), desk("g2", "Docs")];
    let all = entries(&state, &desktops);
    assert_eq!(titles(&pick_rows(&all, "", None)), ["Desktop 1", "a"]);
    // Query matching only the desktop row.
    assert_eq!(titles(&pick_rows(&all, "1", None)), ["Desktop 1"]);
    assert_eq!(titles(&pick_rows(&all, "desk", None)), ["Desktop 1"]);
    // A named first desktop keeps its name and its place.
    let named = vec![desk("g0", "Main"), desk("g-a", "a")];
    let all = entries(&state, &named);
    assert_eq!(titles(&pick_rows(&all, "", None)), ["Main", "a"]);
}
```

Adjust `ws(...)` arguments to the helper's real signature (see `sample()` at `src/palette/mod.rs:623`). Existing `pick_rows_*` tests whose fixtures have an unmanaged first desktop (`pick_rows_from_a_plain_desktop_lists_all_live` uses `sample()`, whose first desktop is owned by `a`) must keep passing unchanged.

And in `src/palette/win32.rs` tests:

```rust
#[test]
fn move_to_on_desktop_1_has_no_desktop_1_row() {
    // A window listed under the first desktop's row excludes that row.
    let mut first = row(EntryKind::Unmanaged, Target::Desktop { guid: "g0".into() }, "Desktop 1");
    first.first_desktop = true;
    first.windows = vec![crate::palette::WindowHit { hwnd: 2, label: "n  ·  Notepad".into(), title: "n".into(), app: "Notepad".into() }];
    let all = [first];
    let mut view = Expansion::default();
    expand_row(&mut view, &all[0].target);
    let r = rows(&all, "", None, &view);
    let m = MoveTo::for_row(&r, 1, Cascade::Widen).unwrap();
    assert_eq!(m.exclude, Some(Target::Desktop { guid: "g0".into() }));
}
```

Extend `move_request_for_a_move_to_row`: a row with `first_desktop = true` maps to `Request::MoveToFirstDesktop { hwnd: 5 }`; the existing plain unmanaged "Docs" row still maps to `None`. Update `move_to_excludes_the_window_rows_parent`: `on_desktop.exclude` becomes `Some(Target::Desktop { guid: "g".into() })`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib palette`
Expected: compile error on `first_desktop`.

- [ ] **Step 3: Implement**

- `Entry.first_desktop` field; add `first_desktop: false` (or the right value) to every `Entry { .. }` literal in `src/palette/*.rs`.
- `entries`: `first_desktop: i == 0` on unmanaged entries.
- `pick_rows`: prepend the first-desktop entry (from `filter(entries, query)`, made bare like the others) unless it equals `exclude`; update its doc comment.
- `MoveTo::for_row`: `exclude` is the parent row's target whatever its kind (a plain desktop other than the first never appears in `pick_rows`, so only the first desktop's exclusion changes anything); update the field comment.
- `move_request`: `Target::Desktop { .. }` on a row with `first_desktop` → `Request::MoveToFirstDesktop { hwnd: m.hwnd }`; other desktop rows → `None`.
- `draw_move_to`'s empty note stays "No workspaces".

- [ ] **Step 4: Run the tests**

Run: `cargo test`
Expected: all PASS.

- [ ] **Step 5: Commit**

```bash
git add src/palette/
git commit -m "feat: Move to lists Desktop 1 first"
```

---

### Task 3: Docs, install, hand over

**Files:**
- Modify: `CLAUDE.md` (Layout: `src/move_window.rs` sentence and the `pick_rows` description in `src/palette/`)

- [ ] **Step 1: Update `CLAUDE.md`**: `src/move_window.rs` also handles `MoveToFirstDesktop { hwnd }` (palette `Move to` → Desktop 1: moves the window to Windows' first desktop, switches, focuses; same terminal refusal; a Chrome window leaves its workspace). `pick_rows` gives the first desktop's row (`Entry.first_desktop`) first, then live workspaces other than the window's own; the window's parent row (workspace or desktop) is excluded.

- [ ] **Step 2: Full check**

Run: `cargo build --release && cargo test && bash tests/bash/test_linch.sh`
Expected: build OK, all tests PASS.

- [ ] **Step 3: Commit**

```bash
git add CLAUDE.md
git commit -m "docs: Desktop 1 in Move to"
```

- [ ] **Step 4: Install**

Run: `bash scripts/install.sh`
Expected: ends with the ping reply (daemon started).

- [ ] **Step 5: Hand to the user** with this check: Win+Alt+Space → Down to a window under a workspace → Right → `Move to workspace` → the panel's first row is "Desktop 1" → Enter: you land on Desktop 1 with the window focused and the toast "Switched to Desktop 1". Then on Desktop 1, open the palette and confirm that window's `Move to` has no Desktop 1 row.
