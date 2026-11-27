# Workspace Colours Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give every workspace a lasting colour, carried on palette entries (for the palette restyle to draw), shown as the Windows accent colour while its desktop is on screen, and as a `/color` hint for Claude Code.

**Architecture:** A 20-colour pool (`src/colour.rs`) with clash-avoiding assignment stored on `Workspace.color`. The daemon worker, which alone owns `WinSys`, runs a "marking" step after every request and every 1 s tick: in `accent` mode it sets the accent via uxtheme (`src/accent.rs`), in `wallpaper` mode it sets per-desktop wallpapers (`src/wallpaper.rs`). Mode is a new `marking` field on the existing `Config` (`src/config.rs`), re-read like `naming`.

**Out of this branch:** drawing the band in `src/palette/draw.rs` and `src/palette/toast.rs`. A palette/toast restyle owns those files and draws from `Entry.color` and `colour::on_desktop`. Do not edit `draw.rs` or `toast.rs`.

**Tech Stack:** Rust (`x86_64-pc-windows-gnu`), `windows` 0.58, `winvd` 0.0.49, Bash front end.

**Spec:** `docs/superpowers/specs/2026-11-27-workspace-colours-design.md`

## Global Constraints

- No new crate dependencies. The BMP writer and the tie-break hash are hand-written.
- Colour work never fails a request or the tick: errors are logged (once per distinct message), the request's response is unchanged.
- Palette and toast stay dark: they always use a colour's `dark` value.
- The accent is never set while `State.own_accent` is `None`.
- `cargo test` must pass after every task; `cargo test -- --ignored` is never run by an implementer (it touches real desktops), except the one accent test named in Task 4, which is safe (it writes the current value back).
- Hook message text is exactly `linch: /color <family>`.
- Comments follow `~/.claude/rules/COMMENTS.md` (what and why, no history, budget 6/4 lines).

## Review Focus

1. Daemon killed without `Shutdown` while a workspace colour is on screen: the next start must not save that colour as the user's accent (Task 5 test `crash_leftover_is_not_taken_as_own`).
2. User changes the accent in Settings while linch runs: it becomes `own_accent` and comes back off workspace desktops (Task 5 test `follow_picks_up_user_change_as_own`).
3. The uxtheme call fails (ordinal 122 missing on some build): requests still succeed, the error is logged once across ticks (Task 5 test `accent_failure_is_logged_once_and_requests_succeed`).
4. A `state.json` written before this feature (no `color`, `own_accent`, `set_accent`) loads and every workspace gets a colour at start (Task 1 tests `old_state_without_colours_loads`, `start_assigns_missing_colours`).
5. `config.json` with a typo (`"marking": "Accent"`) or an old file with only `naming`: a bad value gives defaults plus a warning (existing `load_checked` behaviour); a file without `marking` keeps its `naming` and defaults `marking` to `accent` (Task 3 tests `bad_marking_value_falls_back_with_warning`, `file_without_marking_keeps_naming`).

---

### Task 1: Colour pool, assignment and storage

**Files:**
- Create: `src/colour.rs` (register in `src/lib.rs`)
- Modify: `src/state.rs` (`Workspace.color`), `src/workspace.rs` (`attach`), `src/daemon.rs` (`Worker::start`), every `Workspace { .. }` literal (`src/{client,browser,list,workspace,daemon,close,restore}.rs`, `src/palette/mod.rs`: add `color: None`)
- Test: `src/colour.rs`, `src/state.rs`, `src/workspace.rs`, `src/daemon.rs` (unit tests)

**Interfaces:**
- Produces:
  - `pub struct Colour { pub name: &'static str, pub family: &'static str, pub dark: u32, pub light: u32 }` (`0xRRGGBB`), with `pub fn value(&self, light: bool) -> u32`.
  - `pub const POOL: [Colour; 20]` — the spec's table, in table order.
  - `pub fn by_name(name: &str) -> Option<&'static Colour>`
  - `pub fn of(w: &Workspace) -> Option<&'static Colour>` (unknown name → `None`)
  - `pub fn on_desktop(state: &State, guid: &str) -> Option<&'static Colour>` — colour of the workspace whose `desktop_guid == guid`, preferring a live one.
  - `pub fn choose(state: &State, id: &str) -> &'static Colour`
  - `pub fn assign_missing(state: &mut State)`
  - `Workspace.color: Option<String>` (`#[serde(default)]`).

- [ ] **Step 1: Write the failing tests** in `src/colour.rs`:
  - `pool_has_20_unique_names_in_the_8_claude_families`: 20 distinct names; families are exactly `red blue green yellow purple orange pink cyan`; blue, green, purple, cyan have 3 entries, the rest 2.
  - `choose_prefers_the_unused_family`: 7 live workspaces coloured `red orange gold green cyan blue purple` → `choose(..).family == "pink"`.
  - `choose_prefers_an_unused_shade`: 8 live workspaces with `red orange gold green cyan blue purple pink` → chosen name is none of those 8.
  - `closed_workspaces_do_not_count`: the 7 live from above plus a closed `pink` → still `"pink"`.
  - `unknown_colour_name_counts_as_none`: a live workspace with `color: Some("mauve")` → `of(..) == None`, and it does not count in `choose`.
  - `choose_is_stable_for_an_id`: same state and id twice → same name.
  - `twenty_live_workspaces_get_twenty_colours`: push 20 live workspaces one by one, each `color = choose(..)` → 20 distinct names.
  - `assign_missing_keeps_existing_and_fills_live_first`: one live coloured `teal` keeps it; uncoloured live and closed get colours; the live ones are assigned before the closed (an uncoloured live workspace never shares a family with `teal` while families remain).
  - `on_desktop_prefers_live`: a closed and a live workspace on the same guid → the live one's colour.
- [ ] **Step 2: Run** `cargo test --lib colour` — expect compile failure (module missing).
- [ ] **Step 3: Implement `src/colour.rs`.** `choose`: count families and names among live workspaces (`of(w)`), take the families with the minimum count, then within the picked family the shades with the minimum count. Break each tie with an FNV-1a 32-bit hash of `id`: `ties[hash % ties.len()]` for the family, `ties[(hash >> 16) % ties.len()]` for the shade. `assign_missing`: live (most recently active first), then closed (same order), each `choose` seeing earlier assignments.
- [ ] **Step 4: Add `color: Option<String>` to `Workspace`** and `color: None` to every literal; `state.rs` test `old_state_without_colours_loads`: a JSON workspace without `color` loads with `color == None`; extend `full_workspace()` with `color: Some("teal".into())`.
- [ ] **Step 5: Assign on attach.** In `attach`, after the record is picked and before it is stored: `if colour::of(&w).is_none() { w.color = Some(colour::choose(state, &w.id).name.into()) }`. Tests in `workspace.rs`: `attach_assigns_a_colour` (new workspace gets `Some`), `attach_keeps_existing_colour` (reused record coloured `navy` stays `navy`).
- [ ] **Step 6: Assign at start.** In `Worker::start`, call `colour::assign_missing(&mut state)` after `reconcile`, before the save. Test in `daemon.rs`: `start_assigns_missing_colours` (state file with two uncoloured workspaces → both coloured in the saved file).
- [ ] **Step 7: Run** `cargo test` — all pass.
- [ ] **Step 8: Commit** `feat: give every workspace a colour from a 20-colour pool`.

### Task 2: Colour on palette entries

**Files:**
- Modify: `src/palette/mod.rs` (`Entry.color`, `workspace_entry`, other `Entry` literals)
- Test: `src/palette/mod.rs`

**Interfaces:**
- Consumes: `colour::of`, `Colour::dark` (Task 1).
- Produces: `Entry.color: Option<u32>` (`#[serde(default)]`, dark `0xRRGGBB`): `Some` for `EntryKind::Live` and `EntryKind::Closed` workspace entries with a colour; `None` for `Unmanaged`, `Window` and `Menu` entries. The palette restyle draws from it; this task draws nothing.

- [ ] **Step 1: Write the failing test** `workspace_entries_carry_their_colour`: a live workspace coloured `teal` → its entry `color == Some(0x1C8A9C)`; a closed one coloured `navy` → `Some(0x3355B5)`; an unmanaged desktop entry → `None`; window entries added for the live workspace (via the existing window-row path) → `None`.
- [ ] **Step 2: Run** `cargo test --lib palette` — expect failure.
- [ ] **Step 3: Implement.** Set `color` in `workspace_entry` from `colour::of(w).map(|c| c.dark)`; `None` in every other `Entry` construction. Do not edit `draw.rs` or `toast.rs`.
- [ ] **Step 4: Run** `cargo test` — all pass.
- [ ] **Step 5: Commit** `feat: carry workspace colour on palette entries`.

### Task 3: `marking` in the config

**Files:**
- Modify: `src/config.rs` (existing: `Config { naming }`, `load`, `load_checked`, `save`), `src/main.rs` / `scripts/linch` only if `linch config` prints or sets fields generically (follow the existing `naming` pattern for showing it; a setter `linch config marking <mode>` mirrors `linch config naming <mode>`)
- Test: `src/config.rs`

**Interfaces:**
- Produces:
  - `#[serde(rename_all = "lowercase")] pub enum Marking { #[default] Accent, Wallpaper, None }` (derives like `NamingMode`, including `clap::ValueEnum`), with `as_str`.
  - `Config.marking: Marking` (`#[serde(default)]`).
  - Read through the existing `config::load_checked(home)`; no new loader.

- [ ] **Step 1: Write the failing tests:** `reads_each_marking` (`"accent"`, `"wallpaper"`, `"none"`), `file_without_marking_keeps_naming` (`{"naming":"latest"}` → naming `Latest`, marking `Accent`, no warning), `bad_marking_value_falls_back_with_warning` (`{"marking":"Accent"}` → default config, `Some(warning)`), `save_then_load_round_trips_marking`.
- [ ] **Step 2: Run** `cargo test --lib config` — expect failure.
- [ ] **Step 3: Implement** the field, the enum and the `linch config marking <mode>` setter following the `naming` path end to end (CLI, IPC/daemon handling if `naming` goes through the daemon, Bash usage).
- [ ] **Step 4: Run** `cargo test` and `bash tests/bash/test_linch.sh` — pass.
- [ ] **Step 5: Commit** `feat: marking setting in config.json`.

### Task 4: Accent, light mode and wallpaper in `WinSys`

**Files:**
- Modify: `src/state.rs` (`Accent`), `src/winsys/mod.rs` (trait), `src/winsys/real.rs`, `src/winsys/fake.rs`, the other `WinSys` impls (`Flaky` in `src/workspace.rs` tests, `Shared` in `tests/daemon_ipc.rs`: delegate)
- Test: `src/winsys/fake.rs`, `src/winsys/real.rs` (one `#[ignore]` test)

**Interfaces:**
- Produces:
  - In `state.rs`: `#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)] pub struct Accent { pub start: u32, pub accent: u32 }` (`0xRRGGBB`).
  - `WinSys` methods:
    - `fn accent(&self) -> anyhow::Result<Accent>;` — the user's accent pair now on screen.
    - `fn set_accent(&self, a: Accent) -> anyhow::Result<()>;`
    - `fn light_mode(&self) -> bool;` — `SystemUsesLightTheme == 1`; `false` if unreadable.
    - `fn set_wallpaper(&self, guid: &str, path: &str) -> anyhow::Result<()>;`
  - `FakeWinSys` helpers: `set_user_accent(Accent)` (changes the on-screen accent without recording a set), `accent_sets() -> Vec<Accent>`, `set_light_mode(bool)`, `fail_accent(bool)` (both accent calls fail), `wallpapers() -> Vec<(String, String)>` (guid, path). Default on-screen accent: `Accent { start: 0x74633B, accent: 0x847545 }`.

- [ ] **Step 1: Write the failing fake tests:** `fake_set_accent_is_recorded_and_read_back`, `fake_user_accent_change_is_not_a_set`, `fake_fail_accent_fails_both_calls`.
- [ ] **Step 2: Run** `cargo test --lib winsys` — expect compile failure.
- [ ] **Step 3: Implement the trait, fake and real.** Real `accent`/`set_accent`: `LoadLibraryW("uxtheme.dll")`; `GetUserColorPreference` by name and `SetUserColorPreference` by ordinal `122`, signatures `extern "system" fn(*mut Pref, BOOL) -> HRESULT` / `fn(*const Pref, BOOL) -> HRESULT` with `#[repr(C)] struct Pref { start: COLORREF, accent: COLORREF }`; Get passes `FALSE`, Set passes `TRUE`; convert `0xRRGGBB` ↔ `COLORREF` (`draw::rgb` exists for one direction). A missing export is an error, not a panic. Real `light_mode`: `RegGetValueW(HKCU, "Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme", RRF_RT_REG_DWORD)`. Real `set_wallpaper`: the existing guid→`winvd::Desktop` lookup, then `Desktop::set_wallpaper(path)`.
- [ ] **Step 4: Add `#[ignore]` test `real_accent_round_trips`** in `real.rs`: read `accent()`, `set_accent` the same value, read again → equal. Run it once: `cargo test --lib real_accent_round_trips -- --ignored --nocapture` — PASS, with no visible change.
- [ ] **Step 5: Run** `cargo test` — all pass.
- [ ] **Step 6: Commit** `feat: accent colour, light mode and wallpaper in WinSys`.

### Task 5: Accent follows the desktop

**Files:**
- Create: `src/accent.rs` (register in `src/lib.rs`)
- Modify: `src/state.rs` (`own_accent`, `set_accent`), `src/daemon.rs` (`Worker` fields, `start`, `serve`, `tick`)
- Test: `src/accent.rs`, `src/daemon.rs`

**Interfaces:**
- Consumes: `colour::on_desktop`, `Colour::value` (Task 1); `Marking`, `config::load_checked` (Task 3); `Accent`, `WinSys::{accent, set_accent, light_mode, current_desktop}` (Task 4).
- Produces:
  - `State.own_accent: Option<Accent>`, `State.set_accent: Option<Accent>` (both `#[serde(default)]`).
  - `pub fn capture_own(state: &mut State, ws: &impl WinSys) -> Result<Accent>` — reads the accent; if it differs from `set_accent`, stores it as `own_accent`; returns it.
  - `pub fn follow(state: &mut State, ws: &impl WinSys, applied: &mut Option<(String, bool)>) -> Result<()>`
  - `pub fn restore_own(state: &mut State, ws: &impl WinSys) -> Result<()>` — `capture_own`; if the accent on screen equals `set_accent` and differs from `own_accent`, sets `own_accent`.
  - Worker fields `applied: Option<(String, bool)>`, `last_mark_err: Option<String>`; `fn mark(&mut self, marking: Marking)`.

`follow` algorithm (the order matters for the "never lose the user's accent" anti-goal):

```
guid = current_desktop()?, light = light_mode()
if *applied == Some((guid, light)) { return Ok(()) }
current = capture_own(state, ws)?
target = on_desktop(state, guid).map(|c| Accent { start: c.value(light), accent: c.value(light) })
         .or(state.own_accent)
if let Some(t) = target { if t != current { set_accent(t)?; state.set_accent = Some(accent()?) } }
*applied = Some((guid, light))
```

- [ ] **Step 1: Write the failing tests** in `accent.rs` (fake `WinSys`, a workspace coloured `teal` on desktop D, an unmanaged desktop U):
  - `follow_sets_the_workspace_colour_on_its_desktop`: current D → last set `Accent { 0x1C8A9C, 0x1C8A9C }`; `own_accent == Some(0x74633B/0x847545)`.
  - `follow_restores_own_accent_off_workspace_desktops`: D then U → last set is the own accent.
  - `follow_does_nothing_when_desktop_and_mode_are_unchanged`: two calls on D → one set.
  - `follow_uses_the_light_value_in_light_mode`: light mode on D → `0x136B78`; toggling mode on the same desktop sets again.
  - `follow_picks_up_user_change_as_own`: on U, `set_user_accent(X)`, move to D then U → `own_accent == X`, last set is X.
  - `crash_leftover_is_not_taken_as_own`: state with `own_accent = O`, `set_accent = teal pair`, teal on screen → after `follow` on U, `own_accent == O` and last set is O.
  - `restore_own_puts_back_the_users_accent`: after `follow` on D, `restore_own` → last set is the own accent.
  - `restore_own_leaves_a_user_change_alone`: teal set, then `set_user_accent(X)` → `restore_own` makes no set; `own_accent == X`.
  - `never_sets_without_a_known_own_accent`: `fail_accent(true)` → `follow` errs, no set.
- [ ] **Step 2: Run** `cargo test --lib accent` — expect compile failure.
- [ ] **Step 3: Implement `accent.rs`** and the two `State` fields (extend `full_workspace` round-trip state).
- [ ] **Step 4: Wire into the worker.** `serve` already loads the config per request (`config::load_checked`); `tick` loads it the same way (sharing the existing once-per-distinct-warning logging). `mark(marking)`: `Accent` → `accent::follow`; `Wallpaper`/`None` → if the marking changed away from `Accent` since the last call (track the last marking; at start treat it as unknown) `restore_own`, so switching the setting at runtime puts the user's accent back. On `Err`, log once per distinct message (`last_mark_err`), clear it on success. Call `mark` in `serve` after handling every request except `Shutdown`, and in `tick`, both before the "state changed → save" check. On `Shutdown` with `Accent`, `restore_own` before the save.
- [ ] **Step 5: Worker tests** in `daemon.rs`: `tick_follows_a_manual_switch` (fake `switch_to` outside linch, `tick` → workspace colour set), `shutdown_restores_own_accent`, `marking_none_restores_a_leftover_linch_accent_on_first_tick`, `switching_marking_to_none_at_runtime_restores_own_accent`, `marking_none_never_sets_the_accent` (requests and ticks → no sets), `accent_failure_is_logged_once_and_requests_succeed` (`fail_accent`, two ticks and a `List` → `List` ok, one log line).
- [ ] **Step 6: Run** `cargo test` — all pass.
- [ ] **Step 7: Commit** `feat: Windows accent colour follows the workspace desktop`.

### Task 6: Wallpaper mode

**Files:**
- Create: `src/wallpaper.rs` (register in `src/lib.rs`)
- Modify: `src/daemon.rs` (`mark`, Worker field)
- Test: `src/wallpaper.rs`, `src/daemon.rs`

**Interfaces:**
- Consumes: `colour::of`, `Colour::value` (Task 1); `Marking::Wallpaper` (Task 3); `WinSys::{set_wallpaper, light_mode, desktops}` (Task 4); `Worker::mark` (Task 5).
- Produces:
  - `pub fn bmp(rgb: u32) -> Vec<u8>` — 8×8 24-bit uncompressed BMP, solid colour.
  - `pub fn ensure(state: &State, ws: &impl WinSys, dir: &Path, done: &mut HashSet<(String, bool)>) -> Result<()>` — for each workspace with a colour whose `desktop_guid` is in `ws.desktops()`, if `(guid, light)` is not in `done`: write `dir/<name>-<dark|light>.bmp` if missing, `set_wallpaper(guid, path)`, insert into `done`. The first failing desktop's error is returned after trying the rest.
  - Worker field `wallpapers_done: HashSet<(String, bool)>`; `dir` = `state_path.parent()/wallpapers`.

- [ ] **Step 1: Write the failing tests:** `bmp_is_a_solid_8x8_24bit_image` (starts `BM`, length `54 + 8*8*3`, width/height 8 at offsets 18/22, bpp 24 at 28, first pixel bytes `[B, G, R]`), `ensure_sets_each_coloured_desktop_once`, `ensure_resets_on_mode_change` (light toggled → set again with `-light.bmp`), `ensure_skips_workspaces_without_a_desktop`.
- [ ] **Step 2: Run** `cargo test --lib wallpaper` — expect compile failure.
- [ ] **Step 3: Implement** `wallpaper.rs`; in `mark`, `Wallpaper` → `wallpaper::ensure`, same error logging as accent. Worker test `wallpaper_mode_never_touches_the_accent`.
- [ ] **Step 4: Run** `cargo test` — all pass.
- [ ] **Step 5: Commit** `feat: wallpaper marking mode`.

### Task 7: `linch color` and the colour in `linch list`

**Files:**
- Modify: `src/ipc.rs` (`Request::Color`), `src/daemon.rs` (`handle`, `describe`), `src/main.rs` (`Cmd::Color`), `src/list.rs` (colour column), `scripts/linch` (dispatch, usage, reserved names comment)
- Test: `src/daemon.rs`, `src/list.rs`, `tests/bash/test_linch.sh`

**Interfaces:**
- Consumes: `colour::of`, `colour::on_desktop` (Task 1).
- Produces:
  - `Request::Color { claude_session_id: Option<String> }` → `Response::ok("#RRGGBB <family> <name>")` (dark value, uppercase hex) for the workspace with that `claude_session_id`, else the one on the current desktop; `Response::err("no workspace")` if none or uncoloured.
  - `linch.exe color [--session <id>]`; Bash `linch color ...` execs it.

- [ ] **Step 1: Write the failing tests:** `daemon.rs` `color_by_claude_session`, `color_falls_back_to_current_desktop`, `color_without_a_workspace_is_an_error`; `list.rs`: the existing render test expectation gains the colour name; `test_linch.sh`: `linch color --session abc` passes `color --session abc` to the stub.
- [ ] **Step 2: Run** `cargo test` and `bash tests/bash/test_linch.sh` — expect failures.
- [ ] **Step 3: Implement.** `Color` does not need `sync`. `list::render` shows the colour name after the session label (blank if none).
- [ ] **Step 4: Run** both test commands — pass.
- [ ] **Step 5: Commit** `feat: linch color, and colour names in linch list`.

### Task 8: `/color` hint from the session-start hook

**Files:**
- Modify: `scripts/linch` (hook dispatch keeps the real stdout on fd 3; `hook_main` session-start branch)
- Test: `tests/bash/test_hook.sh`

**Interfaces:**
- Consumes: `linch.exe color --session <id>` (Task 7), whose second field is the family.
- Produces: on a successful session-start attach, one line on the hook's stdout: `{"systemMessage":"linch: /color <family>"}`. Nothing else ever reaches stdout; a failed `color` call prints nothing.

- [ ] **Step 1: Write the failing tests** in `test_hook.sh`: `session-start prints the /color hint` (stub `color` replies `#1C8A9C cyan teal` → stdout is exactly that JSON line with `cyan`), `no hint when color fails`, `prompt hook stays silent`.
- [ ] **Step 2: Run** `bash tests/bash/test_hook.sh` — expect failures.
- [ ] **Step 3: Implement.** In the `hook)` dispatch, `exec 3>&1 >/dev/null 2>&1` instead of `exec >/dev/null 2>&1`, so the child inherits fd 3; in `hook_main` after a successful attach, call `color --session "$id"`, take field 2, and `printf '{"systemMessage":"linch: /color %s"}\n' "$family" >&3` only if it matches `^[a-z]+$`. Update the dispatch comment.
- [ ] **Step 4: Run** all Bash suites (`test_linch.sh`, `test_hook.sh`, `test_install_hook.sh`, `test_doctor.sh`) — pass.
- [ ] **Step 5: Commit** `feat: session-start hook suggests the workspace's /color`.

### Task 9: Docs, install and on-desktop check

**Files:**
- Modify: `CLAUDE.md`

- [ ] **Step 1: Update `CLAUDE.md`.** Tooling: the verified accent facts (uxtheme Get by name / Set ordinal 122, 15–30 ms, taskbar and borders, Chrome needs "device colours"), wallpaper locked by IT here (`set_wallpaper` returns Ok, shows nothing). Build/Layout: `config.json` `marking` (and `linch config marking`), `linch color`, `src/colour.rs`, `src/accent.rs`, `src/wallpaper.rs`, the hook's fd 3, `Entry.color` for the palette restyle.
- [ ] **Step 2: Run** `cargo test` and all Bash suites — pass.
- [ ] **Step 3: Commit** `docs: workspace colours in CLAUDE.md`.
- [ ] **Step 4: Hand to the user for the on-desktop check** (do not install yourself): `bash scripts/install.sh`, then check (b) accent changes on a palette switch and within ~1 s of Win+Ctrl+arrow; (c) Desktop 1 shows the user's own accent; (d) `linch.exe shutdown` restores it; (e) a new Claude session shows `linch: /color <family>`; if (e) does not show, report it — the spec's fallback is `linch color` only.
