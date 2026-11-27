# Palette and Toast Restyle Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restyle the palette (list, side panel menu, rename) and the switch toast to the approved true-black design with workspace colour squares.

**Architecture:** Pure, tested helpers (theme tokens and colour maths, row parts, panel geometry and slide timing, footer hints) feed the existing owner-drawn Win32 palette; the side panel replaces the menu/rename modes' list-swap with an overlay; the daemon worker resolves the toast's colour and path.

**Tech Stack:** Rust, `windows` 0.58 (GDI, DWM, Controls), `winvd`.

**Spec:** `docs/superpowers/specs/2026-11-27-palette-restyle-design.md`

## Global Constraints

- Worktree `/home/haoran/haoran/linch.worktrees/palette-restyle`, branch `palette-restyle`. Never commit to `master`.
- `cargo test`, `cargo build --release` (Windows `.exe` via WSL interop). Never `cargo test -- --ignored`, never `scripts/install.sh`, never start/stop the real daemon.
- GDI only: fills, 1 px lines, `RoundRect`, text, DWM attributes, timer redraw. No fades, blur, translucency.
- Win32 never inside `with(...)`; the palette stays the foreground window in every mode.
- Tokens exactly: background `#000000`, border `#3A3A3A`, field `#171717`, selection `#262626`, panel `#0D0D0D`, divider `#2A2A2A`, panel edge `#2E2E2E`, text `#F2F2F2`, text 2 `#B0B0B0`, text 3 `#A8A8A8`/`#9D9D9D`, text 4 `#8F8F8F`, closed title `#9D9D9D`.
- Copy exactly: cue banner `Search workspaces and windows`; groups `Desktops`, `Workspaces`, `Closed`; tags `Current`, `PR #<n>`, `Restore`; panel `<App> window`, `Open in new workspace`, `Rename workspace`, `Workspace name`, `Also renames the desktop.`; toast `Switched to`; footer hints per spec.
- Comments per `~/.claude/rules/COMMENTS.md`. Update `CLAUDE.md` palette notes in the task that changes them.
- Sequencing (spec): if `workspace-colours` is merged into `master`, rebase onto `master` first and use its `Entry.color` / `colour::on_desktop`; otherwise add `Entry.color: Option<u32>` (`#[serde(default)]`, always `None`) and an `on_desktop`-shaped lookup returning `None`.

## Review Focus

1. **Rename field with a long name or many characters** — field scrolls, Left at caret 0 only; covered by Task 3's `leaves_rename` reuse and a test that the panel EDIT gets the existing name.
2. **Palette with zero or one rows opening the panel** — list area grows to the panel's minimum height; Task 3 `layout_with_panel_min_height` test.
3. **Keys during the slide** — Up/Down/Enter/Left act at once; Task 3 test that `slide_offset` never blocks (pure) plus manual check.
4. **Animation effects off** — panel appears at once; Task 3 `slide_offset` with `animate = false`.
5. **Colours that fail contrast (navy, maroon, forest, violet)** — lightened text; Task 1 `colour_text` tests.

---

### Task 1: Theme tokens, colour maths and row parts (model)

**Files:**
- Create: `src/palette/theme.rs`
- Modify: `src/palette/mod.rs` (`WindowHit`, `Entry`, `workspace_entry`, `add_windows`, `mark_current`), `src/lib.rs` or `src/palette/mod.rs` module list
- Test: unit tests in both files

**Interfaces:**
- Produces (`src/palette/theme.rs`): `pub const` tokens as `u32` `0xRRGGBB` with the Global Constraints names (`BACKGROUND`, `BORDER`, `FIELD`, `SELECTION`, `PANEL`, `DIVIDER`, `PANEL_EDGE`, `TEXT`, `TEXT2`, `TEXT3`, `TEXT3B` = `0x9D9D9D`, `TEXT4`, `CLOSED_TITLE`); `pub fn blend(fg: u32, bg: u32, t: f64) -> u32`; `pub fn contrast(a: u32, b: u32) -> f64` (WCAG); `pub fn colour_text(colour: u32, fill: u32) -> u32` (lighten toward white in 0.05 steps of `blend(0xFFFFFF, colour, t)` until `contrast >= 4.5`); `pub fn faded(colour: u32) -> u32` = `blend(colour, BACKGROUND, 0.45)`.
- Produces (`mod.rs`): `WindowHit { hwnd, label, title: String, app: String }` (`title`/`app` `#[serde(default)]`; `label` unchanged `title  ·  app` for search); `pub fn window_parts(title: &str, exe: &str) -> (String, String)` → (display title, friendly app); `Entry.color: Option<u32>` (only if not already present), `Entry.pr: Option<u32>`, `Entry.path: String` (both `#[serde(default)]`); `pub fn short_path(cwd: &str) -> String`; `pub fn tag(e: &Entry) -> Option<String>`.

Rules:
- `window_parts`: app map `chrome`→`Chrome`, `WindowsTerminal`→`Terminal`, `Code`→`VS Code`, `slack`→`Slack`, else the exe stem. Strip a trailing ` - <long>` only when it matches: Chrome `Google Chrome`, VS Code `Visual Studio Code`, Slack `Slack`.
- `short_path`: `/home/<user>` or `/home/<user>/…` → `~` / `~/…`; other paths unchanged.
- `tag`: current live → `Current`; closed → `Restore`; else `pr` → `PR #<n>`; else `None`. Desktops/windows/menu → `None`.

- [ ] **Step 1: Failing tests:**
  - `colour_text_keeps_passing_colours`: `colour_text(0x4C8DF6, 0x000000) == 0x4C8DF6`.
  - `colour_text_lightens_navy`: `colour_text(0x3355B5, 0x000000) == 0x5C77C4`; result `contrast(.., 0) >= 4.5`.
  - `colour_text_lightens_all_failing_pool_colours`: for `0xA8323A, 0x2D7D46, 0x3355B5, 0x7B5CD6` on black, result ≥ 4.5 and ≠ input.
  - `contrast_known_values`: `contrast(0x9D9D9D, 0) ≈ 7.74`, `contrast(0x8F8F8F, 0) ≈ 6.49` (±0.01).
  - `window_parts_cases`: (`"Fix login · Pull Request #242 · org/salary - Google Chrome"`, `"chrome"`) → (`"Fix login · Pull Request #242 · org/salary"`, `"Chrome"`); (`"linch"`, `"WindowsTerminal"`) → (`"linch"`, `"Terminal"`); (`"a - Visual Studio Code"`, `"Code"`) → (`"a"`, `"VS Code"`); (`"x - Notepad"`, `"notepad"`) → (`"x - Notepad"`, `"notepad"`).
  - `short_path_cases`: `/home/haoran/haoran/linch` → `~/haoran/linch`; `/home/haoran` → `~`; `/mnt/c/x` unchanged.
  - `tag_cases` (current live, closed, live with pr 242, unmanaged).
  - `add_windows_fills_title_and_app`.
- [ ] **Step 2:** `cargo test --lib palette` — FAIL.
- [ ] **Step 3:** Implement; `workspace_entry` sets `pr`, `path = short_path(cwd)`; `mark_current` unchanged semantics.
- [ ] **Step 4:** `cargo test` — PASS.
- [ ] **Step 5:** Commit `feat: palette theme tokens, colour text and row parts`.

### Task 2: List restyle (window, search box, rows, footer)

**Files:**
- Modify: `src/palette/draw.rs`, `src/palette/win32.rs`, `CLAUDE.md`
- Test: `src/palette/draw.rs` tests, pure helpers in `win32.rs`

**Interfaces:**
- Consumes: Task 1 tokens, `colour_text`, `faded`, `tag`, `WindowHit.title/app`, `Entry.color/path/focused`.
- Produces: `draw::accent(entries: &[Entry], system: u32) -> u32` (current entry's `color`, else `system`); `draw::hints(mode: HintMode, has_actions: bool) -> &'static [(&'static str, &'static str)]` with `pub enum HintMode { List, Menu, Rename }`; layout constants `PAD 8`, `SEARCH_HEIGHT 40`, `GAP 8`, `GROUP_HEIGHT 28`, `ROW_HEIGHT 44`, `SHORT_ROW_HEIGHT 32`, `FOOTER_HEIGHT 32`; `Layout` gains `footer: RECT`.

Behaviour (spec "Window", "Rows"):
- Window: drop `WS_BORDER`; `DwmSetWindowAttribute` `DWMWA_WINDOW_CORNER_PREFERENCE` = `DWMWCP_ROUND` and `DWMWA_BORDER_COLOR` = `BORDER` (ignore errors on older builds). Background `BACKGROUND`.
- Search: `FIELD` fill, 4 px radius, magnifier glyph, `EM_SETCUEBANNER`, 2 px underline in `accent`. Font: try `Segoe UI Variable Text`, fall back to `Segoe UI` (check the face GDI actually selected).
- Rows per the spec table: squares 12×12 radius 3 at x 10 (filled live, 2 px outline closed, none when `color` is `None` or plain desktop); tree lines at x 16 in `faded(color)` else `DIVIDER`, last window row's line stops at mid-row, 8 px tick; window app label right-aligned, focused = title semibold + `<App>*` in `colour_text(color or accent, row fill)`; right tags from `tag`; selection `SELECTION` fill radius 4 inset 4; ellipsis before the right label; group titles 12 px semibold `TEXT4`.
- Accent `system` value: `DwmGetColorizationColor` read in `show()` (fallback `0x4C8DF6`). Current workspace title semibold; plain desktop detail reads `Desktop`; closed titles `CLOSED_TITLE`; workspace detail = `Entry.path`.
- Footer: `DIVIDER` top line, kbd outlines `BORDER`, hints from `hints(...)`; `→ Actions` omitted when the selected row's `menu_for` is empty.
- Mode/menu/rename behaviour unchanged in this task (Task 3 replaces them).

- [ ] **Step 1: Failing tests:** `accent_prefers_current_workspace_colour`, `accent_falls_back_to_system`; `hints_list_with_and_without_actions` (exact strings: `("↑↓","Select"),("Enter","Open"),("→","Actions"),("Esc","Close")`, the third omitted without actions); `hints_menu` (`Enter Run`, `← Back`, `Esc Close`), `hints_rename` (`Enter Save`, `← Back (at start)`, `Esc Close`); `layout_has_footer_below_list` (footer height 32 at 96 DPI, window height = list bottom + 32 + 8).
- [ ] **Step 2:** `cargo test --lib palette` — FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test` and `cargo build --release` — PASS, no warnings.
- [ ] **Step 5:** Commit `feat: restyle palette list on true black`.

### Task 3: Side panel (menu and rename) with slide

**Files:**
- Modify: `src/palette/win32.rs`, `src/palette/draw.rs`, `CLAUDE.md`
- Test: pure helpers in those files

**Interfaces:**
- Consumes: Task 2 `hints`, tokens; existing `menu_for`, `MenuItem`, `rename_to`, `leaves_rename`, `opens_menu`, `Request::{NewWorkspace, RenameWorkspace}`.
- Produces: `PANEL_WIDTH = 258`, `PANEL_MIN_HEIGHT = 170` (96 DPI); `fn panel_rect(list: RECT, dpi: u32, offset: i32) -> RECT` (right-aligned, shifted right by `offset`); `fn slide_offset(elapsed_ms: u32, width: i32, opening: bool, animate: bool) -> Option<i32>` (`None` = finished; 150 ms ease-out; `animate == false` → finished at once); `layout` gains a `panel_open: bool` that applies `PANEL_MIN_HEIGHT` to the list area.

Behaviour (spec "Side panel", "Settled after review"):
- Right (List mode, `opens_menu`, non-empty `menu_for`): keep the list showing and its selection on the target row; list rows lay out to `640 − 258`; panel slides in from the right (timer ~16 ms, `SPI_GETCLIENTAREAANIMATION`).
- Panel fill `PANEL`, 1 px `PANEL_EDGE` left border. Window target: header `<App> window` (TEXT3), title 14 px semibold ellipsis, `DIVIDER`, item `Open in new workspace` with a new-desktop glyph, selection `SELECTION`. Workspace target: `Rename workspace`, label `Workspace name`, a second EDIT child (36 px, `FIELD`, 2 px accent underline, prefilled, all selected) with focus, note `Also renames the desktop.`.
- Search box read-only and dimmed while open. Keys: menu — Up/Down/Enter, Left/Esc; rename — Enter saves (`rename_to`), Left only at caret 0 (`leaves_rename` on the panel EDIT), Esc hides. Left/cancel/Save slide the panel out, then restore List mode with query and selection.
- Input during the slide acts at once (the timer only moves the offset).

- [ ] **Step 1: Failing tests:** `panel_rect_right_aligned_and_offset` (96 DPI, list 0..640: offset 0 → left 382, right 640; offset 258 → left 640); `slide_offset_finishes_after_150ms`, `slide_offset_eases_out` (offset at 75 ms < width/2 when opening), `slide_offset_without_animation_is_immediate`; `layout_with_panel_min_height` (one row + `panel_open` → list height ≥ 170).
- [ ] **Step 2:** `cargo test --lib palette` — FAIL.
- [ ] **Step 3:** Implement (replace the old menu/rename list-swap; keep `Request` usage and focus/see-through behaviour of `activate`).
- [ ] **Step 4:** `cargo test`, `cargo build --release` — PASS, no warnings.
- [ ] **Step 5:** Commit `feat: palette side panel for actions and rename`.

### Task 4: Toast restyle and data

**Files:**
- Modify: `src/palette/toast.rs`, `src/palette/draw.rs` (`toast_size`), `src/daemon.rs` (`Worker::serve`), `CLAUDE.md`
- Test: `src/daemon.rs` or `src/palette/mod.rs` pure helper tests; `tests/daemon_ipc.rs` unchanged behaviour

**Interfaces:**
- Consumes: Task 1 tokens, `short_path`; `colour::on_desktop` (or the Sequencing stand-in).
- Produces: `toast::notify(name: &str, colour: Option<u32>, path: Option<&str>)`; `pub fn toast_info(state: &State, guid: &str) -> (Option<u32>, Option<String>)` (colour and `short_path(cwd)` of the live workspace on `guid`; `(None, None)` for a plain desktop).

Behaviour (spec "Toast"): 320 × 82, `BACKGROUND`, rounded corners + `BORDER` via DWM; 14 px square (if colour) at left; `Switched to` 12 px TEXT3B; name 18 px semibold; path 12 px TEXT3B (omitted when `None`, height shrinks to fit). The worker gets the current desktop guid after a switch and calls `toast_info`.

- [ ] **Step 1: Failing tests:** `toast_info_for_workspace_desktop` (live workspace cwd `/home/u/x` on `g1` → `(colour, Some("~/x"))` — with the stand-in, colour `None`), `toast_info_for_plain_desktop` → `(None, None)`, `toast_info_ignores_closed_workspaces`.
- [ ] **Step 2:** `cargo test` — FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test`, `cargo build --release` — PASS.
- [ ] **Step 5:** Commit `feat: restyle switch toast with colour and path`.

### Hand-off (controller)

Install (`bash scripts/install.sh`) and have the user check on the real desktop: list look, squares/tree, `Chrome*`, panel slide and Left back, rename in panel, toast, Segoe UI Variable actually used, rounded corners.
