# Palette Window Actions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** List the current desktop's windows in the palette, and add a Right Arrow menu with "Open in new workspace" (window rows) and "Rename" (workspace rows), plus a configurable naming precedence.

**Architecture:** Pure logic (config, title detection, row building, menus) lives in testable modules; the daemon worker gains `NewWorkspace` and `RenameWorkspace` requests run against `WinSys`; the palette (`win32.rs`) gains a mode (list / menu / rename) inside its one window.

**Tech Stack:** Rust, `windows` 0.58, `winvd` 0.0.49, serde; Bash front end.

**Spec:** `docs/superpowers/specs/2026-11-27-palette-window-actions-design.md`

## Global Constraints

- Worktree: `/home/haoran/haoran/linch.worktrees/palette-window-actions`, branch `palette-window-actions`. Never commit to `master`.
- Build/test: `cargo build --release`, `cargo test` (Windows `.exe`s via WSL interop; test paths are Windows paths). Never run `cargo test -- --ignored` except the read-only tests named in this plan.
- All `WinSys` calls run on the daemon worker thread; the palette reaches it only through `Dispatch` (`focus_window` excepted, as today).
- Never rename or remove the first desktop (`is_first_desktop`).
- New `state.json` fields use `#[serde(default)]`; old files must load.
- Comments: per `~/.claude/rules/COMMENTS.md` — one doc comment per item, no change history, function doc ≤ 6 lines.
- Copy, exactly: menu items `Open in new workspace`, `Rename`; rename label `Workspace name`; config modes `manual`, `set`, `latest`.
- Update `CLAUDE.md` (Layout, Build/test notes) in the task that adds each file/command.

## Review Focus

1. **Claude starting in the new workspace's terminal** — the hook's attach must update the new record (same `terminal_hwnd`), never create a second desktop. Test in Task 4.
2. **Old `state.json` / missing or corrupt `config.json`** — loads, `name_source` = `hook`, mode = `manual`. Tests in Tasks 1.
3. **Window closed between palette open and Enter** — `NewWorkspace` on a dead hwnd fails cleanly, creates no desktop. Test in Task 4.
4. **Arrow keys while editing text** — Right with the caret mid-query and Left mid-name move the caret, never switch mode. Pure helper tests in Task 6.
5. **Current desktop with no titled windows, or query matching only window rows** — no orphan window rows, current row shown above matches, selection valid. Tests in Task 5.

---

### Task 1: Naming setting and name source

**Files:**
- Create: `src/config.rs`
- Modify: `src/lib.rs`, `src/paths.rs`, `src/state.rs`, `src/workspace.rs` (`attach`, `rename_session`), `src/daemon.rs` (`handle`, `Worker::serve`), `src/main.rs`, `scripts/linch`, `CLAUDE.md`
- Test: unit tests in `src/config.rs`, `src/workspace.rs`; `tests/bash/test_linch.sh`

**Interfaces:**
- Produces:
  - `config::NamingMode { Manual, Set, Latest }` — serde `lowercase`, `Default = Manual`.
  - `config::Config { naming: NamingMode }` (serde default per field).
  - `config::load(home: &Path) -> Config` — missing or unparsable file → default (never errors).
  - `config::save(home: &Path, c: &Config) -> anyhow::Result<()>` — same tmp+rename as `state::save`.
  - `paths::config_path_in(home: &Path) -> PathBuf` = `home/config.json`.
  - `state::NameSource { Hook, Detected, Manual }` — serde `lowercase`, `Default = Hook`; `Workspace.name_source: NameSource` with `#[serde(default)]`.
  - `config::hook_may_rename(mode: NamingMode, source: NameSource) -> bool`.
  - `attach(state, ws, req, now, naming: NamingMode)` and `rename_session(state, ws, id, session_name, naming: NamingMode)` — new last parameter.
  - `daemon::handle(..., naming: NamingMode, ...)` — new parameter after `timeouts`.

- [ ] **Step 1: Write failing tests** in `src/config.rs`:
  - `hook_may_rename_table`: `(Manual, Hook)=true, (Manual, Detected)=true, (Manual, Manual)=false, (Set, Hook)=true, (Set, Detected)=false, (Set, Manual)=false, (Latest, *)=true`.
  - `load_missing_is_manual`, `load_garbage_is_manual` (write `"{nope"`), `save_then_load_round_trips` (`Latest`).
  - In `src/state.rs`: `workspace_without_name_source_is_hook` (parse an old JSON record).
  - In `src/workspace.rs`:
    - `hook_attach_keeps_manual_name_in_manual_mode`: workspace named `"mine"` with `name_source = Manual`, `from_hook: true` attach with project `xyz` session `s` → `name == "mine"`, desktop name `"mine"`, but `cwd`/`session_name` updated.
    - `hook_attach_renames_detected_name_in_manual_mode`: source `Detected` → name `"xyz: s"`, source becomes `Hook`.
    - `manual_attach_always_renames`: `from_hook: false`, source `Manual`, mode `Manual` → name `"xyz: s"`, source `Hook`.
    - `rename_session_respects_mode`: source `Manual`, mode `Manual` → returns the workspace, `session_name` updated, `name` unchanged; mode `Latest` → renamed.
- [ ] **Step 2: Run** `cargo test --lib config workspace state` — expect compile failure / FAIL.
- [ ] **Step 3: Implement** `config.rs`, `paths::config_path_in`, `NameSource`. In `attach`/`rename_session`, compute the new name as today; apply it (record + desktop, setting `name_source = Hook`) only when `!req.from_hook || hook_may_rename(naming, w.name_source)` (`rename_session` counts as hook). New records from `attach` get `Hook`. `Worker::serve` loads `config::load(home)` (home = `state_path` parent) per request and passes `naming` to `handle`; update every existing `handle`/`attach`/`rename_session` call site and test (tests pass `NamingMode::Manual` unless testing modes).
- [ ] **Step 4: Add CLI** `linch.exe config` (prints `naming: <mode>`) and `linch.exe config naming <manual|set|latest>` (writes, prints the same line); reject other values with clap's `ValueEnum`. It writes `config.json` directly (not via the daemon). In `scripts/linch`: `config) shift; exec "$LINCH_EXE" config "$@" ;;` and a line in `usage`.
- [ ] **Step 5: Bash test** in `tests/bash/test_linch.sh`: `linch config naming set` passes `config naming set` to the stub exe.
- [ ] **Step 6: Run** `cargo test` and `bash tests/bash/test_linch.sh` — all PASS.
- [ ] **Step 7: Commit** `feat: configurable naming precedence for hook renames`.

### Task 2: Rename a workspace (daemon side)

**Files:**
- Modify: `src/workspace.rs`, `src/ipc.rs`, `src/daemon.rs` (`handle`, `describe`)
- Test: `src/workspace.rs`, `tests/daemon_ipc.rs`

**Interfaces:**
- Consumes: `NameSource` (Task 1).
- Produces:
  - `workspace::rename_workspace(state: &mut State, ws: &impl WinSys, id: &str, name: &str) -> Result<Workspace>`.
  - `Request::RenameWorkspace { id: String, name: String }` (JSON `cmd: "rename_workspace"`); reply `Response::ok(<new name>)`.

- [ ] **Step 1: Write failing tests** in `src/workspace.rs`:
  - `rename_workspace_sets_name_desktop_and_source`: live workspace → name `"foo"`, desktop renamed `"foo"`, `name_source == Manual`.
  - `rename_workspace_trims_and_rejects_blank`: `"  "` → `Err`, nothing changed; `" foo "` → `"foo"`.
  - `rename_closed_workspace_renames_surviving_desktop`, and with its desktop gone → record renamed, no desktop created.
  - `rename_workspace_leaves_first_desktop_name`.
  - `tests/daemon_ipc.rs`: `rename_workspace_over_pipe` round trip.
- [ ] **Step 2: Run** `cargo test rename_workspace` — FAIL.
- [ ] **Step 3: Implement** (reuse the desktop lookup from `rename_session`; factor it into one private helper rather than duplicating). Log label in `describe`: `rename workspace <id>` (never the name).
- [ ] **Step 4: Run** `cargo test` — PASS.
- [ ] **Step 5: Commit** `feat: rename a workspace by id`.

### Task 3: Window title detection

**Files:**
- Create: `src/detect.rs`
- Modify: `src/lib.rs`
- Test: unit tests in `src/detect.rs`

**Interfaces:**
- Produces:
  - `detect::Detected { name: String, project: String, url: Option<String>, repo: Option<String> }` (`repo` = `"org/repo"` lowercase, GitHub only).
  - `detect::detect(title: &str, app: &str, is_chrome: bool) -> Detected`.
  - `detect::repo_of_remote(remote: &str) -> Option<String>` — `git@github.com:O/R.git`, `https://github.com/O/R(.git)(/)` → `"o/r"`; non-GitHub → `None`.
  - `detect::pick_cwd(state: &State, repo: &str, pr_url: &str) -> Option<String>` — most recent `last_active` workspace (any status) whose `git.pr_url == pr_url` or `urls` contains it; else most recent whose `repo_of_remote(git.remote) == repo`.

Rules (strip a trailing ` - Google Chrome` first when `is_chrome`):
- GitHub (`is_chrome` only): split on ` · `; segments end with `Pull Request #<n>`, `<org>/<repo>` → name `"<repo> #<n>"`, project `<repo>`, url `https://github.com/<org>/<repo>/pull/<n>`. Checked before Jira.
- Jira (`is_chrome` only): stripped title ends with ` - Jira` and contains a key `[A-Z][A-Z0-9]+-[0-9]+` (first match) → name and project = key, url `None`.
- Other: drop from the last ` - ` (if any), trim, truncate to 40 chars; empty → `app`, else `"workspace"`; project = name.

- [ ] **Step 1: Write failing tests** with these exact inputs:
  - `github_pr`: `"feat(api): say on GET /internal-salaries when ELMO Payroll sent no pay rates (LAB-1082) by andreipanaligan-elmo · Pull Request #242 · elmo-software/salary - Google Chrome"`, chrome → name `"salary #242"`, project `"salary"`, url `https://github.com/elmo-software/salary/pull/242`, repo `"elmo-software/salary"`.
  - `github_needs_chrome`: same title, `is_chrome = false` → not GitHub (name from "other" rule).
  - `jira_issue`: `"[LAB-1082] Fix login - Jira - Google Chrome"` → name `"LAB-1082"`, url `None`.
  - `other_window`: `"New chat - Claude - Google Chrome"` chrome → `"New chat - Claude"`; `"linch - Windows Terminal"`, app `WindowsTerminal`, not chrome → `"linch"`; 60-char title → 40 chars; `""` → app.
  - `remote_forms`: ssh, https, https `.git`, trailing `/`, mixed case → `"elmo-software/salary"`; `git@gitlab.com:a/b.git` → `None`.
  - `pick_cwd_prefers_exact_pr_then_recent_remote`.
- [ ] **Step 2: Run** `cargo test --lib detect` — FAIL.
- [ ] **Step 3: Implement** (no new crates; hand-parse).
- [ ] **Step 4: Run** `cargo test --lib detect` — PASS.
- [ ] **Step 5: Verify the Jira format on the real machine:** ask the user to open a Jira issue in Chrome, then run `cargo test --lib real_window_list_prints -- --ignored --nocapture 2>&1 | grep -i jira`. If the title differs from `[KEY] Summary - Jira`, fix the rule and the `jira_issue` test to the real format.
- [ ] **Step 6: Commit** `feat: detect GitHub PR and Jira titles`.

### Task 4: Open a window in a new workspace (daemon side)

**Files:**
- Create: `src/new_workspace.rs`
- Modify: `src/lib.rs`, `src/restore.rs` (`open_window` → `pub(crate)`), `src/ipc.rs`, `src/daemon.rs`, `CLAUDE.md`
- Test: `src/new_workspace.rs`, `tests/daemon_ipc.rs`

**Interfaces:**
- Consumes: `detect::{detect, pick_cwd}` (Task 3), `NameSource::Detected` (Task 1), `restore::{open_window, wt_args, RestoreTimeouts}`, `workspace::ensure_desktop`.
- Produces:
  - `new_workspace::new_workspace(state: &mut State, ws: &impl WinSys, hwnd: i64, now: DateTime<Utc>, t: RestoreTimeouts) -> Result<Workspace>`.
  - `Request::NewWorkspace { hwnd: i64 }` (`cmd: "new_workspace"`); reply `switched(name, terminal_hwnd)` so the toast shows and the palette focuses the terminal. Client timeout: add to the 45 s group in `client.rs`.

Behaviour:
1. Look the window up in `ws.window_list()`; absent → `bail!("window {hwnd} is gone")`, nothing created.
2. Refuse if it is the `terminal_hwnd` of a live workspace. If it is a live workspace's `chrome_hwnd`, clear that field there.
3. `d = detect(title, app, ws.is_chrome_window(hwnd))`. cwd: GitHub → `pick_cwd(...)`, else / none → `"~"`. distro: most recent workspace's, else `""`.
4. New record: `name_source = Detected`, `status = Live`, `project = d.project`, `urls = d.url` (if any), `chrome_hwnd = Some(hwnd)` if Chrome, `terminal_hwnd = Some(hwnd)` if class is `TERMINAL_CLASS`. `ensure_desktop`, push the record, then `move_window`, `switch_to`.
5. Not a terminal: `open_window(ws, "wt.exe", &wt_args(&w), TERMINAL_CLASS, &|_| true, &guid, (t.terminal, t.poll))`, store `terminal_hwnd`. On failure return the error; the record stays and the 1 s tick closes it (window stays on the named desktop).
6. Focus the terminal (warning only on refusal), `last_active = now`.

- [ ] **Step 1: Write failing tests** (`FakeWinSys`, `on_launch` as in `restore.rs` tests):
  - `chrome_pr_window_gets_desktop_terminal_and_url`: Chrome window titled as the Task 3 GitHub example, prior closed workspace with remote `git@github.com:elmo-software/salary.git`, cwd `/home/u/salary` → desktop `"salary #242"` holds hwnd and new terminal 500; `wt.exe` args contain `--cd /home/u/salary`; record has `chrome_hwnd`, `urls == [pr url]`, `name_source == Detected`.
  - `terminal_window_becomes_the_terminal`: terminal-class window → no `wt.exe` launch, `terminal_hwnd == hwnd`.
  - `other_window_opens_terminal_in_home`: `--cd ~`.
  - `gone_window_creates_nothing`: no desktop created, state unchanged.
  - `refuses_a_workspace_terminal`.
  - `takes_chrome_from_its_workspace`: old record's `chrome_hwnd` becomes `None`.
  - `hook_attach_joins_new_workspace` (Review Focus 1): after `new_workspace`, `attach` with `hwnd = 500`, `from_hook: true` → same id, still one workspace, desktop count unchanged.
  - `tests/daemon_ipc.rs`: `new_workspace_over_pipe` → `switched_to == Some(name)`.
- [ ] **Step 2: Run** `cargo test new_workspace` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` — PASS.
- [ ] **Step 5: Verify `wsl.exe --cd ~`** opens in home: `wt.exe -w new wsl.exe --cd ~` from WSL, ask the user to confirm the new tab's `pwd`, then close it. If it fails, use the empty-cwd form (omit `--cd`) via `wt_args` and adjust the test.
- [ ] **Step 6: Commit** `feat: open a window in a new workspace`.

### Task 5: Palette rows and menus (model)

**Files:**
- Modify: `src/palette/mod.rs`, `src/daemon.rs` (`activate` for `Target::Window`)
- Test: `src/palette/mod.rs`, `src/daemon.rs` tests

**Interfaces:**
- Produces:
  - `Target::Window { hwnd: i64 }`; daemon `activate` on it → `Response { focus_hwnd: Some(hwnd), ..ok }`, no switch, no toast.
  - `EntryKind::Window` (never starts a group) and `EntryKind::Menu` (`group_title` = `"Actions"`).
  - `Entry.focused: bool` and `Entry.terminal_hwnd: Option<i64>` (both `#[serde(default)]`; `terminal_hwnd` set by `workspace_entry` for live workspaces).
  - `palette::rows(entries: &[Entry], query: &str, focused: Option<i64>) -> Vec<Entry>` — `filter(entries, query)` plus, right after the current entry, one `Window` row per `current.windows` item whose label contains every query term (all when blank): `title = label`, `detail = ""`, `search` = label lowercased, `focused = hwnd == focused`. If the current entry was filtered out but some of its window rows match, re-insert it (with `hit = None`) at its place in `entries` order, followed by them.
  - `palette::initial_selection(rows: &[Entry], query: &str) -> usize` — blank query → index of the `current` non-Window row, else 0.
  - `palette::MenuItem { OpenInNewWorkspace, Rename }` with `label()` → the exact copy.
  - `palette::menu_for(rows: &[Entry], i: usize) -> Vec<MenuItem>` — Window row → `[OpenInNewWorkspace]` unless its hwnd equals the `terminal_hwnd` of the current entry in `rows`; Live/Closed workspace → `[Rename]`; else `[]`.
  - `starts_group` treats Window rows as continuing the group above, and compares other rows with the nearest previous non-Window row.

- [ ] **Step 1: Write failing tests:**
  - `rows_lists_current_windows_after_current`, with `focused` marked.
  - `rows_query_matching_only_a_window_keeps_current_above` (Review Focus 5).
  - `rows_current_without_windows_adds_nothing`.
  - `initial_selection_is_current_row_when_blank` / `_is_zero_with_query`.
  - `menu_for_each_row_kind`, including the current workspace's own terminal → `[]`.
  - `window_rows_never_start_a_group`.
  - daemon: `activate_window_target_focuses_without_switch`.
- [ ] **Step 2: Run** `cargo test --lib palette` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` — PASS.
- [ ] **Step 5: Commit** `feat: palette window rows and row menus`.

### Task 6: Palette UI — window rows, menu mode, rename mode

**Files:**
- Modify: `src/palette/win32.rs`, `src/palette/draw.rs`, `CLAUDE.md`
- Test: pure helpers in `src/palette/win32.rs` tests

**Interfaces:**
- Consumes: `rows`, `initial_selection`, `menu_for`, `MenuItem` (Task 5); `Request::NewWorkspace`, `Request::RenameWorkspace` (Tasks 2, 4).
- Produces (pure, tested):
  - `fn opens_menu(caret: (u32, u32), len: u32) -> bool` — true only when start == end == len.
  - `fn leaves_rename(caret: (u32, u32)) -> bool` — true only when start == end == 0.
  - `fn rename_to(old: &str, typed: &str) -> Option<String>` — trimmed; `None` when blank or equal to `old`.

Behaviour:
- `show()`: record `GetForegroundWindow()` as `Palette.focused` **before** `SetForegroundWindow`; reset mode to List; `refill` uses `rows(..., focused)` and selects `initial_selection`.
- `draw_row`: Window rows indented one mark width, single line, `➡` (U+27A1) in the gutter when `focused`; Menu rows single line. Row height per kind in `row_height`/`layout`.
- Enter on a Window row: `activate` as today (Target::Window → focus).
- Right (List mode, `opens_menu`, non-empty `menu_for`): save selection + query, set search read-only (`EM_SETREADONLY`), show menu rows (`EntryKind::Menu`, title = label). Otherwise default edit behaviour.
- Menu mode: Up/Down/Enter/click select & run; Left returns to List (restore query, selection, read-write); Esc hides.
  - Open in new workspace: like `activate` (see-through, dispatch `NewWorkspace { hwnd }`, `focus_after_switch(None, resp.focus_hwnd)`, beep on error, hide).
  - Rename: enter Rename mode.
- Rename mode: a `Workspace name` STATIC label above the search box (hidden otherwise; layout grows by its height); search box read-write, text = workspace name, all selected; list hidden. Enter: `rename_to` → `None` back to List; `Some(n)` dispatch `RenameWorkspace { id, name: n }`, on ok refetch `Entries` and return to List with the saved query, on error beep and stay. Left with `leaves_rename` → List. Esc hides. `hide()`/`show()` always reset to List.
- EN_CHANGE in Menu mode is ignored; in Rename mode it does not refill.

- [ ] **Step 1: Write failing tests** for `opens_menu` (`(3,3),3`→true; `(1,1),3`→false; `(0,3),3`→false; `(0,0),0`→true), `leaves_rename` (`(0,0)`→true; `(2,2)`/`(0,4)`→false), `rename_to` (`"a"`,`" b "`→`Some("b")`; `"a"`,`"a"`→`None`; `"a"`,`"  "`→`None`).
- [ ] **Step 2: Run** `cargo test --lib palette::win32` — FAIL.
- [ ] **Step 3: Implement** helpers, then the modes.
- [ ] **Step 4: Run** `cargo test` and `cargo build --release` — PASS, no warnings.
- [ ] **Step 5: Install and hand to the user** — run `bash scripts/install.sh`, then ask the user to check on the real desktop:
  1. Hotkey on a workspace desktop: its row is highlighted, its windows listed under it, ➡ on the window they were in.
  2. Down to a PR Chrome window, Right, Enter → desktop `"<repo> #<n>"`, Chrome moved, terminal in the repo dir, toast shown.
  3. `claude` in that terminal → same desktop, renamed per the default `manual` mode (`<project>: <session>`).
  4. Right on a workspace row → Rename; Left mid-name moves the caret; Enter saves; the next Claude prompt does not undo it.
  5. Right with the caret mid-query moves the caret.
- [ ] **Step 6: Commit** `feat: palette menus for new workspace and rename`.
