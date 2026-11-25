# linch Stage 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Running `linch` in a Windows Terminal window creates (or renames) a named virtual desktop for it, moves the window there and switches to it; `linch list` shows workspaces; closing the terminal marks the workspace closed and removes its empty desktop.

**Architecture:** A Bash script in WSL gathers context and calls `linch.exe` (Rust, cross-compiled). `linch.exe` is a thin client that sends one JSON request over a named pipe to `linch.exe daemon`, starting the daemon on demand. The daemon is the only writer of `state.json`, does all virtual-desktop work through a `WinSys` trait (real impl over `winvd` + Win32, fake impl for tests), and polls for closed terminal windows.

**Tech Stack:** Rust 1.100, target `x86_64-pc-windows-gnu` (mingw-w64), `winvd` 0.0.49, `windows` 0.58 (must match winvd's), `interprocess` 2.x (named pipes), `clap` 4 (derive), `serde`/`serde_json`, `anyhow`, `uuid` (v4), `chrono` (serde). Bash + `shellcheck`.

**Spec:** `docs/superpowers/specs/2026-11-25-linch-design.md` (design, wins on conflict) and `linch-spec.md` (original brief).

## Global Constraints

- The daemon is the only process that writes `state.json`. Clients never touch it.
- Never rename, remove, or record a desktop linch did not create (today: CF, Salary, Documents).
- Never create a second desktop for one terminal window. Calling `linch` again from the same window renames; last call wins.
- Desktop name: `<project>` or `<project>: <session>`.
- Project name: repo name (basename of the parent of `git rev-parse --git-common-dir`, made absolute), also inside worktrees and subfolders; outside git, basename of cwd; first CLI argument overrides.
- Terminal window class: `CASCADIA_HOSTING_WINDOW_CLASS`.
- Paths: state `%LOCALAPPDATA%\linch\state.json`, log `%LOCALAPPDATA%\linch\daemon.log`, binary `%LOCALAPPDATA%\linch\bin\linch.exe`, bash script `~/.local/bin/linch`. Env overrides for tests: `LINCH_HOME` (replaces `%LOCALAPPDATA%\linch`), `LINCH_PIPE` (replaces `\\.\pipe\linch`).
- Startup `reconcile` never removes desktops (after a reboot, leftover workspace desktops are kept). Only the window-close watcher removes a desktop, and only when nothing else is on it.
- A PR URL found by `gh` is added to the workspace's `urls` (deduplicated).
- Tests run as Windows binaries via WSL interop: `cargo test` (default target set in `.cargo/config.toml`).
- Code comments follow `~/.claude/rules/COMMENTS.md`: one file-level comment, terse, no change history.

## Review Focus

1. **Foreground window is not a terminal** (user clicked Chrome before the command ran, or ran it from a VS Code terminal): clear error, no desktop created, state unchanged. Test: Task 4 `attach_rejects_non_terminal_window`.
2. **`state.json` corrupt or half-written**: daemon moves it aside to `state.json.bad` and starts empty instead of refusing to run. Test: Task 2 `load_moves_corrupt_file_aside`.
3. **Two callers start the daemon at once** (two terminals launching Claude together): exactly one daemon serves; both requests succeed. Test: Task 7 `second_daemon_exits_when_one_is_running` and `concurrent_clients_both_succeed`.
4. **User deleted the workspace desktop by hand** (Win+Tab) and runs `linch` again from the same terminal: a fresh desktop is created, no error, no duplicate record. Test: Task 4 `attach_recreates_desktop_deleted_by_hand`.
5. **Terminal sits on an unmanaged desktop** (e.g. "Documents") when `linch` runs: a new desktop is created and "Documents" keeps its name. Test: Task 4 `attach_never_renames_unmanaged_desktop`.

---

## File Structure

```
Cargo.toml
.cargo/config.toml          default target x86_64-pc-windows-gnu
.gitignore                  target/
src/main.rs                 clap CLI: attach | list | daemon | shutdown | ping
src/paths.rs                linch_home, state_path, log_path, pipe_name
src/state.rs                State, Workspace, GitInfo, Status; load/save
src/naming.rs               desktop_name
src/winsys/mod.rs           WinSys trait, DesktopInfo
src/winsys/fake.rs          FakeWinSys (cfg(test) + pub for integration tests)
src/winsys/real.rs          RealWinSys over winvd + Win32
src/workspace.rs            reconcile, attach, close_dead_terminals
src/list.rs                 render
src/ipc.rs                  Request, Response, AttachRequest; line framing
src/daemon.rs               run, handle, watcher thread, single-instance mutex, log
src/client.rs               send (connect, spawn daemon on demand)
scripts/linch               Bash front end
scripts/install.sh          build + install exe and script
tests/bash/test_linch.sh    Bash front-end tests
tests/daemon_ipc.rs         pipe round-trip and concurrency tests
```

Crate is a lib (`src/lib.rs` re-exporting modules) plus the `linch` binary, so `tests/` can use `FakeWinSys`. Expose `FakeWinSys` behind a `test-support` feature enabled in `[dev-dependencies]` via `linch = { path = ".", features = ["test-support"] }`, or equivalent.

---

### Task 1: Repo scaffold and platform spike

Verifies the platform before anything depends on it. **If any check fails, stop and report to the user** (spec: fall back to a C# tray app if `winvd` doesn't work).

**Files:**
- Create: `Cargo.toml`, `.cargo/config.toml`, `.gitignore`, `src/lib.rs`, `src/main.rs` (prints usage), `examples/spike.rs`
- Modify: `CLAUDE.md` (Tooling section: record spike results)

- [ ] **Step 1:** `git init` (if not already), add `.gitignore` with `target/`. Commit existing docs per the branch decision the user gave at plan review.
- [ ] **Step 2:** Create the crate `linch` with the dependencies above; `.cargo/config.toml` sets `[build] target = "x86_64-pc-windows-gnu"`. Run `cargo build`. Expected: builds `target/x86_64-pc-windows-gnu/debug/linch.exe`.
- [ ] **Step 3:** Write `examples/spike.rs` with subcommands, each printing PASS/FAIL lines:
  - `fg`: print `GetForegroundWindow()` handle and class name.
  - `desktops`: start `notepad.exe`, find its new top-level window by diffing `EnumWindows` before/after (poll up to 5 s); `create_desktop`, `set_name("linch-spike")`, read back the name; `move_window_to_desktop`; `is_window_on_desktop` must be true; `switch_desktop` to it, sleep 1 s, switch back; `remove_desktop(spike, original)`; check notepad's window survived; close notepad (`WM_CLOSE`); check the desktop count is back to the start value.
  - `spawn`: spawn `current_exe() sleep` with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB` (retry without BREAKAWAY if it errors) and print the child PID. `sleep` sleeps 60 s.
- [ ] **Step 4:** Run `cargo run --example spike -- fg` from the WSL terminal. Expected: class `CASCADIA_HOSTING_WINDOW_CLASS`.
- [ ] **Step 5:** Warn the user that a desktop will flash, then run `cargo run --example spike -- desktops`. Expected: all PASS. The spike prints all desktop names before and after; CF, Salary, Documents must be unchanged.
- [ ] **Step 6:** Daemon survival: `wsl.exe -d Debian -e <abs path to spike.exe> spawn` (a nested WSL session that exits immediately), then `tasklist.exe /FI "PID eq <pid>"`. Expected: child still running. Record which creation flags worked.
- [ ] **Step 7:** Record results (flags that worked, any surprises) in `CLAUDE.md` Tooling. Commit `feat: scaffold crate and platform spike`.

### Task 2: State model and storage

**Files:** Create `src/paths.rs`, `src/state.rs`. Tests inline (`#[cfg(test)]`).

**Interfaces — Produces:**
```rust
// paths.rs
pub fn linch_home() -> PathBuf;   // $LINCH_HOME or %LOCALAPPDATA%\linch
pub fn state_path() -> PathBuf;   // linch_home()/state.json
pub fn log_path() -> PathBuf;     // linch_home()/daemon.log
pub fn pipe_name() -> String;     // $LINCH_PIPE or r"\\.\pipe\linch"

// state.rs  (all derive Serialize, Deserialize, Clone, Debug, PartialEq)
pub struct State { pub version: u32 /* = 1 */, pub workspaces: Vec<Workspace> }  // + Default
pub enum Status { Live, Closed }  // serde rename_all = "lowercase"
pub struct GitInfo { pub remote: Option<String>, pub branch: Option<String>,
                     pub pr_number: Option<u32>, pub pr_url: Option<String> }
pub struct Workspace {
    pub id: String, pub name: String, pub project: String, pub session_name: Option<String>,
    pub status: Status, pub desktop_guid: Option<String>, pub distro: String, pub cwd: String,
    pub git: Option<GitInfo>, pub claude_session_id: Option<String>, pub wt_session: Option<String>,
    pub terminal_hwnd: Option<i64>, pub chrome_hwnd: Option<i64>,
    pub urls: Vec<String>, pub tags: Vec<String>, pub last_active: chrono::DateTime<Utc>,
}
pub fn load(path: &Path) -> anyhow::Result<State>;
pub fn save(path: &Path, state: &State) -> anyhow::Result<()>;
```
Unknown JSON fields are ignored and missing optional fields default (`#[serde(default)]`), so later stages can add fields.

- [ ] **Step 1: Failing tests** in `state.rs`:
  - `load_missing_file_returns_empty_state`: `load(tmp/"none.json")` → `State::default()` with `version == 1`.
  - `save_then_load_round_trips`: one fully populated workspace → equal after round trip.
  - `save_is_atomic_and_creates_parent_dir`: save into `tmp/a/b/state.json` → file exists, no `*.tmp` left.
  - `load_moves_corrupt_file_aside`: write `{"workspaces": [` → `load` returns empty state, `state.json.bad` exists with the original bytes, `state.json` gone.
  - `status_serialises_lowercase`: `Status::Live` → `"live"`.
- [ ] **Step 2:** `cargo test state::` → FAIL (not defined).
- [ ] **Step 3:** Implement. `save` writes `state.json.tmp` then `std::fs::rename` (replaces on Windows).
- [ ] **Step 4:** `cargo test state::` → PASS.
- [ ] **Step 5:** Commit `feat: state model with atomic save`.

### Task 3: Naming, WinSys trait, fake

**Files:** Create `src/naming.rs`, `src/winsys/mod.rs`, `src/winsys/fake.rs`.

**Interfaces — Produces:**
```rust
pub fn desktop_name(project: &str, session: Option<&str>) -> String;

pub struct DesktopInfo { pub guid: String, pub name: String }   // Clone, Debug, PartialEq
pub trait WinSys {
    fn is_window(&self, hwnd: i64) -> bool;
    fn window_class(&self, hwnd: i64) -> Option<String>;
    fn desktops(&self) -> anyhow::Result<Vec<DesktopInfo>>;          // in Windows order
    fn create_desktop(&self, name: &str) -> anyhow::Result<String>;  // returns guid
    fn rename_desktop(&self, guid: &str, name: &str) -> anyhow::Result<()>;
    fn move_window(&self, hwnd: i64, guid: &str) -> anyhow::Result<()>;
    fn switch_to(&self, guid: &str) -> anyhow::Result<()>;
    fn remove_desktop(&self, guid: &str) -> anyhow::Result<()>;      // impl picks the fallback
    fn windows_on_desktop(&self, guid: &str) -> anyhow::Result<Vec<i64>>; // user-visible top-level only
}
pub struct FakeWinSys { /* RefCell/Mutex inner */ }
impl FakeWinSys {
    pub fn new() -> Self;
    pub fn add_desktop(&self, name: &str) -> String;                  // guid
    pub fn add_window(&self, hwnd: i64, class: &str, guid: &str);
    pub fn close_window(&self, hwnd: i64);
    pub fn desktop_name_of(&self, guid: &str) -> Option<String>;
    pub fn desktop_of_window(&self, hwnd: i64) -> Option<String>;
    pub fn current(&self) -> Option<String>;
    pub fn desktop_count(&self) -> usize;
}
```
`FakeWinSys` must be `Send + Sync` (use `Mutex`), since the daemon tests share it across threads. `remove_desktop` in the fake moves remaining windows to the previous desktop (or next if first), like Windows.

- [ ] **Step 1: Failing tests:**
  - `naming`: `desktop_name("xyz", None) == "xyz"`; `desktop_name("xyz", Some("project-9x")) == "xyz: project-9x"`; `desktop_name(" xyz ", Some("  ")) == "xyz"` (trim; blank session = none).
  - `fake`: `remove_desktop_moves_windows_to_neighbour`; `move_window_changes_desktop`.
- [ ] **Step 2:** `cargo test naming:: winsys::` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** → PASS.
- [ ] **Step 5:** Commit `feat: desktop naming and WinSys abstraction`.

### Task 4: Workspace logic (reconcile, attach, close dead terminals)

**Files:** Create `src/workspace.rs`. Tests inline using `FakeWinSys`.

**Interfaces:**
- Consumes: `State`, `Workspace`, `GitInfo`, `Status` (Task 2); `WinSys`, `desktop_name` (Task 3); `AttachRequest` — define it here and re-export from `ipc` in Task 7:
```rust
pub const TERMINAL_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
pub struct AttachRequest { pub hwnd: i64, pub project: String, pub session_name: Option<String>,
    pub cwd: String, pub distro: String, pub git: Option<GitInfo>,
    pub claude_session_id: Option<String>, pub wt_session: Option<String> }   // serde, Clone, Debug
pub fn reconcile(state: &mut State, ws: &impl WinSys) -> anyhow::Result<()>;
pub fn attach(state: &mut State, ws: &impl WinSys, req: AttachRequest, now: DateTime<Utc>) -> anyhow::Result<Workspace>;
pub fn close_dead_terminals(state: &mut State, ws: &impl WinSys) -> anyhow::Result<Vec<String>>; // ids closed
```

Rules:
- **reconcile** (never removes desktops): live workspace whose `terminal_hwnd` is missing, not a window, or not `TERMINAL_CLASS` → `Closed`, `terminal_hwnd = None`. Any workspace whose `desktop_guid` is not in `desktops()` → `desktop_guid = None`; if it was live → `Closed`. Invalid `chrome_hwnd` → `None`.
- **attach**: (1) `window_class(hwnd) != TERMINAL_CLASS` → `Err` naming the class found; nothing changed. (2) `reconcile`. (3) Pick the record: live with `terminal_hwnd == hwnd`; else closed with matching `claude_session_id` (when `Some`); else most recent closed with `cwd == req.cwd`; else new (uuid v4 id). (4) Overwrite fields from `req`, `name = desktop_name(..)`, `status = Live`, `last_active = now`, push `git.pr_url` into `urls` if absent. (5) If `desktop_guid` exists in `desktops()`: rename when the name differs; else `create_desktop(name)` and store the guid. (6) `move_window`, then `switch_to`. Return the updated workspace.
- **close_dead_terminals**: for each live workspace whose terminal is gone (same test as reconcile): `Closed`, `terminal_hwnd = None`; if its desktop exists and `windows_on_desktop` is empty → `remove_desktop`, `desktop_guid = None`. Then `reconcile`.

- [ ] **Step 1: Failing tests:**
  - `attach_creates_named_desktop_moves_and_switches`: terminal 100 on desktop "Main"; attach project `xyz`, session `project-9x` → one new desktop named `xyz: project-9x`, window 100 on it, current = it, one live workspace.
  - `attach_twice_from_same_window_renames_not_duplicates`: attach `xyz`/`a`, then `xyz`/`b` → desktop count unchanged after first attach, name `xyz: b`, one workspace.
  - `attach_rejects_non_terminal_window`: window 200 class `Chrome_WidgetWin_1` → `Err` containing `Chrome_WidgetWin_1`; desktop count and state unchanged.
  - `attach_never_renames_unmanaged_desktop`: terminal on desktop "Documents" → new desktop created; "Documents" name unchanged.
  - `attach_recreates_desktop_deleted_by_hand`: attach, then `fake.remove_desktop(guid)` → attach again from same window → succeeds, one workspace, live, on a new desktop.
  - `attach_reuses_closed_record_with_same_cwd`: closed record cwd `/c/xyz` → attach with same cwd from a new window → same `id`, `Live`, workspaces len 1.
  - `attach_adds_pr_url_once`: attach twice with `pr_url` set → `urls == [pr_url]`.
  - `reconcile_closes_dead_terminal_but_keeps_desktop`: live workspace, window closed → `Closed`, desktop still exists, `desktop_guid` still set.
  - `close_dead_terminals_removes_empty_desktop`: → `Closed`, desktop gone, `desktop_guid == None`.
  - `close_dead_terminals_keeps_desktop_with_other_windows`: another window (class `Notepad`) on the desktop → desktop kept.
- [ ] **Step 2:** `cargo test workspace::` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** → PASS.
- [ ] **Step 5:** Commit `feat: workspace attach and reconciliation`.

### Task 5: `linch list` rendering

**Files:** Create `src/list.rs`.

**Interfaces — Produces:** `pub fn render(state: &State) -> String;`

Format (two-space indents, columns padded to the longest entry in their section):
```
xyz  (/home/haoran/code/xyz)
  project-9x    PR #223    terminal + chrome
project2  (/home/haoran/code/project2)
  workspace-1              terminal
closed
  oldproj: fix-login       PR #198
```
Live workspaces grouped by project; groups ordered by their most recent `last_active`, entries within a group most recent first. Header path is the most recent workspace's `cwd`; an entry whose `cwd` differs from the header shows it after the windows column. Entry label is `session_name`, or `-` when none. Windows column: `terminal`, plus ` + chrome` when `chrome_hwnd` is set. Closed section lists `name` and PR, most recent first; omitted when empty. Empty state: `No workspaces yet. Run linch in a terminal.`

- [ ] **Step 1: Failing tests:** `render_matches_spec_example` (build the state above, assert exact string), `render_empty_state`, `render_omits_closed_header_when_none`, `render_shows_differing_worktree_path`.
- [ ] **Step 2:** `cargo test list::` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** → PASS.
- [ ] **Step 5:** Commit `feat: linch list rendering`.

### Task 6: Real WinSys

**Files:** Create `src/winsys/real.rs`. Tests inline, `#[ignore]` (they touch the real desktop).

**Interfaces — Produces:** `pub struct RealWinSys; impl WinSys for RealWinSys` and `pub fn foreground_window() -> i64` (`GetForegroundWindow`).

- GUID strings: `format!("{:?}", guid)` (e.g. `1A3A9AEC-5013-457B-93C3-A1D1C3089F81`); parse back with the `windows-core` 0.58 GUID string conversion.
- `is_window`: `IsWindow`. `window_class`: `GetClassNameW`.
- `remove_desktop`: fallback is the previous desktop by index, or the next if index 0.
- `windows_on_desktop`: `EnumWindows`, keep windows that are visible, have no owner, lack `WS_EX_TOOLWINDOW`, and have a non-empty title; keep those where `winvd::get_desktop_by_window` equals the target (skip windows where it errors).

- [ ] **Step 1: Ignored test** `real_create_rename_remove_round_trip`: `create_desktop("linch-test")` → appears in `desktops()` with that name → `rename_desktop(.., "linch-test-2")` → name updated → `remove_desktop` → gone; desktop count back to start.
- [ ] **Step 2:** `cargo test real_ -- --ignored` → FAIL (not implemented).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test real_ -- --ignored` → PASS. Check the user's desktops are unchanged.
- [ ] **Step 5:** Commit `feat: real WinSys over winvd`.

### Task 7: IPC, daemon, client, CLI

**Files:** Create `src/ipc.rs`, `src/daemon.rs`, `src/client.rs`; modify `src/main.rs`; create `tests/daemon_ipc.rs`.

**Interfaces:**
- Consumes: everything above.
- Produces:
```rust
// ipc.rs — one JSON object per line each way, one request per connection
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request { Ping, Attach(AttachRequest), List, Shutdown }
pub struct Response { pub ok: bool, pub message: String, pub state: Option<State> }

// daemon.rs
pub fn handle<W: WinSys>(state: &mut State, ws: &W, req: Request) -> Response;
pub fn run<W: WinSys + Send + Sync + 'static>(ws: W, home: PathBuf, pipe: String) -> anyhow::Result<()>;

// client.rs
pub fn send(req: &Request) -> anyhow::Result<Response>;                       // spawns daemon on demand
pub fn send_with(req: &Request, pipe: &str, spawn: &dyn Fn() -> anyhow::Result<()>) -> anyhow::Result<Response>;
```
- `run`: create named mutex `Local\linch-daemon-<hash of pipe name>`; if it already exists, return `Ok(())`. Load state, `reconcile`, save, *then* start the watcher thread (every 1 s: `close_dead_terminals`, save if anything changed) and serve the pipe. Shared state behind one `Mutex`. Save after every mutating request. `Shutdown` saves and exits. Append one line per request/error to `log_path()` with a timestamp.
- `handle`: `Ping` → ok `"pong"`. `Attach` → `attach(.., Utc::now())`, message `Workspace "<name>"`. `List` → `reconcile`, return state. Errors → `ok: false` with the message.
- `send_with`: try to connect; on failure call `spawn` once, then retry every 50 ms for up to 3 s; then error `linch daemon did not start (see <log path>)`.
- `send`: `spawn` launches `current_exe() daemon` with the creation flags Task 1 recorded.
- `main.rs` subcommands: `attach --project P [--session S] --cwd C --distro D [--git-remote R] [--git-branch B] [--pr-number N] [--pr-url U] [--wt-session W] [--claude-session-id I]` (read `foreground_window()` **first**, before parsing anything slow); `list` (prints `render`); `daemon` (runs with `RealWinSys`); `shutdown`; `ping`. Non-ok response → message on stderr, exit 1.

- [ ] **Step 1: Failing tests:**
  - Inline `handle_attach_then_list_returns_workspace` (fake WinSys).
  - `tests/daemon_ipc.rs` (each test uses a unique `LINCH_PIPE`-style pipe name and a temp home):
    - `ping_round_trip`: start `run(fake, ..)` in a thread, `send_with(Ping)` → `pong`.
    - `attach_persists_to_state_file`: attach via pipe → `state.json` in temp home contains the workspace.
    - `second_daemon_exits_when_one_is_running`: second `run` on the same pipe returns `Ok(())` promptly.
    - `concurrent_clients_both_succeed`: no daemon running; two threads call `send_with(Ping, pipe, spawn)` where `spawn` starts `run` in a new thread → both get `pong`.
- [ ] **Step 2:** `cargo test` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test` → PASS (all tasks' tests).
- [ ] **Step 5:** Commit `feat: daemon, named-pipe client and CLI`.

### Task 8: Bash front end and installer

**Files:** Create `scripts/linch`, `scripts/install.sh`, `tests/bash/test_linch.sh`.

`scripts/linch`:
- `LINCH_EXE="${LINCH_EXE:-@LINCH_EXE@}"` (installer substitutes the WSL path of the installed exe).
- `linch list` → `"$LINCH_EXE" list`. `linch -h|--help` → usage. Anything else → attach with `$1` = project override, `$2` = session.
- Context: cwd `$PWD`; distro `$WSL_DISTRO_NAME`; wt `$WT_SESSION`; project per Global Constraints; remote `git remote get-url origin`; branch `git branch --show-current`; PR via `timeout 3 gh pr view --json number,url` only when `gh` is on PATH. Omit flags whose value is empty. Missing `git`/`gh`/remote never fails the command.
- Words reserved as subcommands, now or later: `list browser go close install-hook doctor`. A project with one of these names needs `linch -- <name>`; support `--`.

`scripts/install.sh`: resolve `%LOCALAPPDATA%` once (`cmd.exe /c 'echo %LOCALAPPDATA%'`, strip `\r`, `wslpath`); `cargo build --release`; if an installed exe exists, run `"$exe" shutdown || true`; copy to `<LOCALAPPDATA>/linch/bin/linch.exe`; write `scripts/linch` to `~/.local/bin/linch` with `@LINCH_EXE@` replaced; `chmod +x`.

- [ ] **Step 1: Failing tests** in `tests/bash/test_linch.sh` (plain Bash asserts; `LINCH_EXE` points to a stub that prints its args one per line; `gh` stub on PATH prints `{"number":223,"url":"https://github.com/o/xyz/pull/223"}`):
  - in repo `xyz` root → `--project xyz`, `--pr-number 223`, `--pr-url ...`.
  - in a subfolder of `xyz` → `--project xyz`.
  - in a linked worktree `xyz-feature` of `xyz` → `--project xyz`.
  - outside git in `/tmp/.../plain` → `--project plain`, no git flags, exit 0.
  - `linch myproj mysession` → `--project myproj --session mysession`.
  - `linch list` → stub receives `list`; `linch -- list` → `--project list`.
  - no `gh` on PATH → no PR flags, exit 0.
- [ ] **Step 2:** `bash tests/bash/test_linch.sh` → FAIL.
- [ ] **Step 3:** Implement both scripts.
- [ ] **Step 4:** `bash tests/bash/test_linch.sh` → PASS; `shellcheck scripts/linch scripts/install.sh tests/bash/test_linch.sh` → clean.
- [ ] **Step 5:** Commit `feat: bash front end and installer`.

### Task 9: Install and Stage 1 acceptance (with the user)

**Files:** Modify `CLAUDE.md` (build/test/install commands, layout).

- [ ] **Step 1:** `bash scripts/install.sh`. Expected: exe at `%LOCALAPPDATA%\linch\bin\linch.exe`, `which linch` → `~/.local/bin/linch`, `linch.exe ping` → `pong`.
- [ ] **Step 2:** Update `CLAUDE.md`: `cargo test`, `cargo test -- --ignored` (touches real desktops), `bash tests/bash/test_linch.sh`, `bash scripts/install.sh`, daemon log location, file layout. Commit `docs: build, test and install commands`.
- [ ] **Step 3:** Hand over to the user with this checklist, and stop:
  1. In a fresh terminal inside a git repo, run `linch` → new desktop named after the repo, terminal moved there, view switched.
  2. Run `linch` again, then `linch x y` → same desktop, renamed to `x: y`; no second desktop.
  3. `linch list` → shows it.
  4. Close that terminal → desktop disappears within ~1 s; `linch list` (from another terminal) shows it under `closed`.
  5. Confirm the daemon survived the first terminal closing (step 4's `linch list` answers without a delay).
  6. CF, Salary, Documents untouched throughout.
