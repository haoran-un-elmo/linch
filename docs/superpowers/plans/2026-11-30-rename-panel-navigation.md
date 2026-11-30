# Rename Panel Navigation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the palette's Rename panel fully keyboard-navigable (‹ Back, field, Rename button) and make Esc step back from any side panel instead of hiding the palette.

**Architecture:** The Rename view gains a focus spot (`RenameFocus`) stored in `PanelView::Rename`, painted by `draw.rs`. Key handling for both panel modes goes through one pure function, `panel_key`, in `win32.rs`; the Win32 procs only translate its `PanelAction`. Back and the button are painted, like menu items; when either has focus the palette window holds keyboard focus (as in Menu mode), otherwise the rename EDIT does.

**Tech Stack:** Rust, `windows` 0.58 (Win32 GDI, EDIT control), cross-compiled to `x86_64-pc-windows-gnu`.

**Spec:** `docs/superpowers/specs/2026-11-30-rename-panel-navigation-design.md`

## Global Constraints

- Work in worktree `/home/haoran/haoran/linch.worktrees/rename-panel-nav`, branch `rename-panel-nav`.
- Build `cargo build --release`; test `cargo test` (Windows `.exe`s via WSL interop). Never run `cargo test -- --ignored`.
- Panel width stays 258 px (`PANEL_WIDTH`); all geometry DPI-scaled with `scale`/`self.px`.
- Focus must never leave the palette window (it hides on `WA_INACTIVE`).
- No native `BUTTON` controls.
- List mode keys unchanged; Esc on the list still hides.
- Comments follow the user's rules: what, not history; no "previously/no longer".

## Review Focus

1. Typing a letter while Back or the button has focus: ignored, no text change, no beep. (Task 2 test `panel_key_ignores_other_keys_off_the_field`.)
2. Clicking into the field while Back or the button has focus: the view's focus follows to `Field` (button/Back highlight clears, hints switch). Win32 only; Task 3 manual check.
3. Failed save from the button (daemon refuses): beeps, panel stays, focus stays on the button. `save_rename` already stays; Task 2 must not move focus before calling it.
4. Esc in the search box while a panel is open (search box should not have focus then, but `search_proc` still handles it): closes the panel, does not hide. Task 2.
5. Keys pressed during the slide-in apply at once: `panel_key` has no dependence on `Slide`. Task 3 manual check.

---

### Task 1: Rename view focus, layout and drawing (`draw.rs`)

**Files:**
- Modify: `src/palette/draw.rs` (constants ~lines 38, 57-63; `hints` ~124; `PanelView` ~237; geometry fns after `rename_field` ~204; `draw_panel` Rename arm ~479; tests ~837-930)
- Modify: `src/palette/win32.rs` (`panel_for` ~817 and its tests ~1236-1246: add `focus: RenameFocus::Field`; `paint` ~496: map hint modes)

**Interfaces:**
- Produces:
  - `pub enum RenameFocus { Back, Field, Button }` (`Clone, Copy, Debug, PartialEq`), in `draw.rs`.
  - `PanelView::Rename { desktop: bool, focus: RenameFocus }`.
  - `pub fn rename_back(panel: RECT, dpi: u32) -> RECT` and `pub fn rename_button(panel: RECT, dpi: u32) -> RECT`.
  - `HintMode` variants: `List`, `Menu`, `Rename(RenameFocus)` (replaces bare `Rename`).

- [ ] **Step 1: Write failing tests** in `draw.rs` tests:

```rust
#[test]
fn hints_menu() {
    assert_eq!(hints(HintMode::Menu, true), [("Enter", "Run"), ("←", "Back"), ("Esc", "Back")]);
}

#[test]
fn hints_rename_follow_focus() {
    assert_eq!(hints(HintMode::Rename(RenameFocus::Field), false), [("Enter", "Save"), ("↑↓", "Move"), ("Esc", "Back")]);
    assert_eq!(hints(HintMode::Rename(RenameFocus::Back), false), [("Enter", "Back"), ("↓", "Name"), ("Esc", "Back")]);
    assert_eq!(hints(HintMode::Rename(RenameFocus::Button), false), [("Enter", "Save"), ("↑", "Name"), ("Esc", "Back")]);
}

#[test]
fn rename_parts_stack_inside_the_panel() {
    let panel = rect(382, 56, 640, 56 + 210);
    let (back, field, button) = (rename_back(panel, 96), rename_field(panel, 96), rename_button(panel, 96));
    assert!(back.bottom <= field.top && field.bottom < button.top);
    assert_eq!(button.right, panel.right - 12);
    assert_eq!((button.right - button.left, button.bottom - button.top), (88, 32));
    for r in [back, field, button] {
        assert!(r.left > panel.left && r.right <= panel.right && r.top > panel.top && r.bottom <= panel.bottom - 12, "{r:?}");
    }
}
```

Replace the old `hints_menu` / `hints_rename` tests. In `layout_with_panel_min_height` change `>= 170` to `>= 210`.

- [ ] **Step 2: Run, expect compile failure** — `cargo test --lib palette::draw` → errors: `RenameFocus`, `rename_back`, `rename_button` not found.

- [ ] **Step 3: Implement.**
  - Rename layout constants (offsets from panel top, 96-dpi px): header `(10, 32)`, divider `40`, `RENAME_BACK: (46, 70)`, `RENAME_LABEL: (76, 92)`, `RENAME_FIELD_TOP: 96` (height 36), `RENAME_NOTE: (140, 158)`, `RENAME_BUTTON_TOP: 166`, `RENAME_BUTTON: (88, 32)` (width, height), right edge at `panel.right - PANEL_PAD`. `PANEL_MIN_HEIGHT = 210`.
  - `rename_back`: full inner width (`PANEL_PAD` in from each side, like `rename_field`), `RENAME_BACK` rows.
  - `draw_panel` Rename arm: Back row filled `SELECTION` with `SELECTION_RADIUS` when `focus == Back`, text `"‹ Back"` in `title_font`, `TEXT2`, left-aligned at `MENU_GLYPH_LEFT` inside the row. Button: rounded fill `FIELD` (unfocused) or `SELECTION` plus a `UNDERLINE`-px `accent` bar along its bottom (focused); label `"Rename"`, `title_font`, `TEXT`, centred. Label, field and note move to the new constants; note still only when `desktop`.
  - `hints`: the values in the Step 1 tests.
  - `win32.rs`: `panel_for` builds `PanelView::Rename { desktop, focus: RenameFocus::Field }` (update its two test asserts to include `focus: RenameFocus::Field`); `paint` maps `Mode::Rename` to `HintMode::Rename(focus)` read from `p.panel`'s view (default `Field` if absent).

- [ ] **Step 4: Run** `cargo test` → all pass.

- [ ] **Step 5: Commit** — `git commit -am "feat: draw back row and rename button in the rename panel"`

---

### Task 2: Panel keys and Esc steps back (`win32.rs`)

**Files:**
- Modify: `src/palette/win32.rs` (`search_proc` ~404, `rename_proc` ~433, `keys_to` ~462, `window_proc` `WM_KEYDOWN` ~344, `menu_key` ~987; new fns near `leaves_rename` ~595; tests module)

**Interfaces:**
- Consumes: `RenameFocus`, `PanelView::Rename { desktop, focus }` from Task 1.
- Produces:
  - `enum PanelAction { Move { down: bool }, Run, Focus(RenameFocus), Save, Back, Edit, Ignore }` (`Clone, Copy, Debug, PartialEq`).
  - `fn panel_key(mode: Mode, focus: RenameFocus, key: VIRTUAL_KEY, at_start: bool) -> PanelAction` — pure. `focus` is ignored in `Menu`; `at_start` is whether the field's caret is a bare caret at 0 (`leaves_rename`).
  - `unsafe fn set_rename_focus(focus: RenameFocus)` — sets the view's focus, `SetFocus` to `p.rename` for `Field` else `p.hwnd`, invalidates the panel window, `repaint_chrome()`.

- [ ] **Step 1: Write failing tests:**

```rust
use RenameFocus::{Back, Button, Field};

#[test]
fn panel_key_menu() {
    assert_eq!(panel_key(Mode::Menu, Field, VK_UP, false), PanelAction::Move { down: false });
    assert_eq!(panel_key(Mode::Menu, Field, VK_DOWN, false), PanelAction::Move { down: true });
    assert_eq!(panel_key(Mode::Menu, Field, VK_RETURN, false), PanelAction::Run);
    assert_eq!(panel_key(Mode::Menu, Field, VK_LEFT, false), PanelAction::Back);
    assert_eq!(panel_key(Mode::Menu, Field, VK_ESCAPE, false), PanelAction::Back);
}

#[test]
fn panel_key_rename_moves_between_spots() {
    assert_eq!(panel_key(Mode::Rename, Field, VK_UP, false), PanelAction::Focus(Back));
    assert_eq!(panel_key(Mode::Rename, Field, VK_DOWN, false), PanelAction::Focus(Button));
    assert_eq!(panel_key(Mode::Rename, Back, VK_DOWN, false), PanelAction::Focus(Field));
    assert_eq!(panel_key(Mode::Rename, Button, VK_UP, false), PanelAction::Focus(Field));
    assert_eq!(panel_key(Mode::Rename, Back, VK_UP, false), PanelAction::Ignore);
    assert_eq!(panel_key(Mode::Rename, Button, VK_DOWN, false), PanelAction::Ignore);
}

#[test]
fn panel_key_rename_enter_left_esc() {
    assert_eq!(panel_key(Mode::Rename, Field, VK_RETURN, false), PanelAction::Save);
    assert_eq!(panel_key(Mode::Rename, Button, VK_RETURN, false), PanelAction::Save);
    assert_eq!(panel_key(Mode::Rename, Back, VK_RETURN, false), PanelAction::Back);
    assert_eq!(panel_key(Mode::Rename, Back, VK_LEFT, false), PanelAction::Back);
    assert_eq!(panel_key(Mode::Rename, Field, VK_LEFT, true), PanelAction::Back);
    assert_eq!(panel_key(Mode::Rename, Field, VK_LEFT, false), PanelAction::Edit);
    assert_eq!(panel_key(Mode::Rename, Button, VK_LEFT, false), PanelAction::Ignore);
    for focus in [Back, Field, Button] {
        assert_eq!(panel_key(Mode::Rename, focus, VK_ESCAPE, false), PanelAction::Back);
    }
}

#[test]
fn panel_key_ignores_other_keys_off_the_field() {
    let a = VIRTUAL_KEY(b'A' as u16);
    assert_eq!(panel_key(Mode::Rename, Field, a, false), PanelAction::Edit);
    assert_eq!(panel_key(Mode::Rename, Back, a, false), PanelAction::Ignore);
    assert_eq!(panel_key(Mode::Rename, Button, a, false), PanelAction::Ignore);
    assert_eq!(panel_key(Mode::Menu, Field, a, false), PanelAction::Ignore);
}
```

- [ ] **Step 2: Run, expect compile failure** — `cargo test --lib palette::win32` → `panel_key` / `PanelAction` not found.

- [ ] **Step 3: Implement `panel_key`** per the spec's key table; `Mode::List` returns `Ignore`.

- [ ] **Step 4: Run** the four tests → PASS.

- [ ] **Step 5: Wire it up.**
  - `rename_proc` `WM_KEYDOWN`: `panel_key(Mode::Rename, RenameFocus::Field, key, leaves_rename(caret(hwnd)))`; `Edit` → old proc; others → `apply_panel_action`. Keep swallowing `WM_CHAR` 0x0D/0x1B.
  - Rename `menu_key` to `panel_window_key(key)`: in `Menu` or `Rename` mode, `panel_key(mode, current focus, key, false)` → `apply_panel_action`. This is the handler for `WM_KEYDOWN` on the palette window, which holds focus in Menu mode and when Back/Button have focus.
  - `unsafe fn apply_panel_action(a: PanelAction)`: `Move` → today's menu selection step; `Run` → `run_item(selected)`; `Focus(f)` → `set_rename_focus(f)`; `Save` → `save_rename()`; `Back` → `close_panel()`; `Edit`/`Ignore` → nothing.
  - `keys_to`: `Mode::Rename` → `p.rename` when the view's focus is `Field`, else `p.hwnd`.
  - `search_proc`: `(Some(VK_ESCAPE), false)` → `close_panel()`; `(Some(VK_ESCAPE), true)` → `hide()`.
  - Update doc comments on `search_proc`, `rename_proc`, the key handler and the module header (`//!` lines 1-10) to the new keys.

- [ ] **Step 6: Run** `cargo test` → all pass; `cargo build --release` → no warnings added.

- [ ] **Step 7: Commit** — `git commit -am "feat: keyboard focus between back, name and rename; Esc steps back from panels"`

---

### Task 3: Mouse, focus sync, docs, install and manual check

**Files:**
- Modify: `src/palette/win32.rs` (`click_panel` ~1019, `rename_proc`)
- Modify: `CLAUDE.md` (Architecture `linchd.exe` line 15; Layout `src/palette/` entry)

**Interfaces:**
- Consumes: `rename_back`, `rename_button` (Task 1); `set_rename_focus`, `close_panel`, `save_rename` (Task 2).
- Produces: `fn rename_hit(client: RECT, dpi: u32, x: i32, y: i32) -> Option<RenameFocus>` — `Some(Back)` / `Some(Button)` for a point in those rects, else `None`.

- [ ] **Step 1: Write failing test:**

```rust
#[test]
fn rename_hit_finds_back_and_button() {
    let client = RECT { left: 0, top: 0, right: 258, bottom: 210 };
    let (back, button) = (rename_back(client, 96), rename_button(client, 96));
    assert_eq!(rename_hit(client, 96, back.left + 1, back.top + 1), Some(RenameFocus::Back));
    assert_eq!(rename_hit(client, 96, button.left + 1, button.top + 1), Some(RenameFocus::Button));
    assert_eq!(rename_hit(client, 96, 1, 1), None);
}
```

- [ ] **Step 2: Run, expect compile failure**, then implement `rename_hit` using `contains`, and run → PASS.

- [ ] **Step 3: Wire clicks and focus sync.**
  - `click_panel`: in `Mode::Rename`, compute the panel client rect as Menu does; `Some(Back)` → `close_panel()`, `Some(Button)` → `save_rename()`.
  - `rename_proc`: on `WM_SETFOCUS`, set the view's focus to `Field`, invalidate the panel window and `repaint_chrome()` (do not call `SetFocus`), then pass to the old proc. This covers a click into the field while Back/Button had focus.

- [ ] **Step 4: Update `CLAUDE.md`:** line 15 palette keys become "… Right opens a side panel with the row's actions or rename (Up/Down move between ‹ Back, name and Rename; Esc steps back to the list), Esc on the list or blur hides". In the `src/palette/` Layout entry, replace the Menu/Rename key description with the same behaviour.

- [ ] **Step 5: Run** `cargo test` and `bash tests/bash/test_linch.sh` → all pass.

- [ ] **Step 6: Commit** — `git commit -am "feat: click back or rename in the rename panel"`

- [ ] **Step 7: Install** — `bash scripts/install.sh` → ends with `daemon: pong`. Then hand to the user for a manual check (cannot be automated): Win+Alt+Space → workspace row → Right → Up (Back highlights) → Down ×2 (button) → Enter saves; Esc from field/Back/button returns to the list; Esc on the list hides; Esc in a window row's actions menu returns to the list; click Back, click Rename, click into the field after Up; type letters on Back (nothing happens).
