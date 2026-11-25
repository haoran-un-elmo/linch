# linch Stage 2 Implementation Plan: the palette

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Win+Alt+Space opens a small centred box from any desktop; typing filters workspaces and other desktops; Enter or a click switches there and focuses the workspace's terminal. The daemon starts with Windows.

**Architecture:** The palette lives inside the daemon process on its own UI thread (raw Win32: one message loop owns the hotkey and the window). It talks to the daemon core through the same `handle(Request)` path the pipe uses, via an in-process `Dispatch` closure, so palette behaviour is testable with `FakeWinSys` and `linch go` reuses it. A second binary `linchd.exe` (GUI subsystem, no console window) runs the daemon for the Run key and for on-demand spawns.

**Tech Stack:** As Stage 1 (Rust, `windows` 0.58, `winvd` 0.0.49). New `windows` features as needed (`Win32_Graphics_Gdi`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_HiDpi`, `Win32_UI_Controls`, `Win32_System_LibraryLoader`).

**Spec:** `docs/superpowers/specs/2026-11-25-linch-design.md` (Palette, Unmanaged desktops, Startup) and `linch-spec.md` ("The palette").

## Global Constraints

All Stage 1 constraints still apply (single writer, never touch unmanaged desktops beyond switching to them, etc.). In addition:
- Hotkey: Win+Alt+Space (`MOD_WIN | MOD_ALT | MOD_NOREPEAT`, `VK_SPACE`). If registration fails, the daemon keeps running and `linch.exe status` reports `hotkey: failed: <reason>`.
- Palette order: live workspaces (most recent `last_active` first), then unmanaged desktops (Windows order), then closed workspaces (most recent first), visibly marked closed.
- Matching: case-insensitive; the query splits on whitespace and every term must be a substring of the entry's search text. Workspace search text = name, project, session name, cwd, branch, `PR #<n>` and `<n>`, URLs, tags. Unmanaged desktop search text = its name (unnamed desktops show as `Desktop <index+1>`).
- Keys: Up/Down move the selection, Enter or a mouse click activates, Esc or losing focus hides. The palette is hidden, never destroyed, between uses; it must appear on the current desktop (pin it to all desktops).
- Activating a live workspace switches to its desktop, focuses its terminal, and updates `last_active`. Activating an unmanaged desktop switches to it. Activating a closed workspace returns the error `restore is not available yet` (Stage 4 replaces this).
- Startup: per-user Run key `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `linch`, data `"<path>\linchd.exe"`.
- New `Workspace` fields, if any, must be optional or defaulted (old state files must still load).

## Review Focus

1. **Hotkey already taken** by another app: daemon still serves the pipe; `status` names the failure. Test: Task 2 `status_reports_hotkey_state` (fake status) + Task 3 manual check.
2. **Activating a workspace whose terminal just closed** (stale list): no crash, switches desktop if it exists, otherwise a clear error; the palette hides. Test: Task 2 `activate_live_with_dead_terminal_reconciles_first`.
3. **Empty query**: shows everything in palette order. Test: Task 1 `empty_query_returns_all_in_order`.
4. **Unnamed and duplicate-named desktops**: shown as `Desktop N`; a workspace's own desktop is not listed twice. Test: Task 1 `workspace_desktops_not_listed_as_unmanaged`, `unnamed_desktop_label`.
5. **`linch go` with no match**: exit 1, message `no workspace matches "<query>"`. Test: Task 2 `go_with_no_match_errors`.

---

## File Structure

```
src/palette/mod.rs          Entry, EntryKind, Target, entries(), filter()
src/palette/win32.rs        hotkey + palette window (UI thread), hotkey_status()
src/daemon.rs               + Request handling for Entries/Activate/Go/Status; run_with(ui)
src/ipc.rs                  + Request::{Entries, Activate, Go, Status}; Response.entries
src/winsys/{mod,fake,real}.rs  + focus_window
src/bin/linchd.rs           GUI-subsystem daemon entry
src/client.rs               spawn linchd.exe (fallback: linch.exe daemon)
src/main.rs                 + status, go subcommands
scripts/linch               + go, status passthrough
scripts/install.sh          + copy linchd.exe, Run key
```

### Task 1: Palette model

**Files:** Create `src/palette/mod.rs` (register in `lib.rs`). Tests inline.

**Interfaces — Produces:**
```rust
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target { Workspace { id: String }, Desktop { guid: String } }
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)] #[serde(rename_all = "lowercase")]
pub enum EntryKind { Live, Unmanaged, Closed }
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry { pub target: Target, pub kind: EntryKind, pub title: String, pub detail: String, pub search: String }
pub fn entries(state: &State, desktops: &[DesktopInfo]) -> Vec<Entry>;
pub fn filter(entries: &[Entry], query: &str) -> Vec<Entry>;
```
- `title`: workspace `name` / desktop label. `detail` for workspaces: `cwd`, then `  ·  PR #n` if any, then `  ·  closed` for closed. Detail for unmanaged: `desktop`.
- `search`: lowercased, space-joined search text per Global Constraints.
- An unmanaged desktop is one whose guid is not the `desktop_guid` of any workspace (live or closed).

- [ ] **Step 1: Failing tests:** `empty_query_returns_all_in_order`, `terms_must_all_match` (`"proj 223"` matches only the workspace with project `ProjectA` and PR 223), `prefix_finds_both_projects` (`"Proj"` → `ProjectA`, `ProjectB`), `pr_number_matches` (`"223"`), `matches_branch_url_tag_cwd`, `workspace_desktops_not_listed_as_unmanaged`, `unnamed_desktop_label` (`""` at index 0 → `Desktop 1`), `closed_marked_in_detail`.
- [ ] **Step 2:** `cargo test palette::` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** → PASS.
- [ ] **Step 5:** Commit `feat: palette entries and matching`.

### Task 2: Daemon requests, focus_window, `go` and `status`

**Files:** Modify `src/ipc.rs`, `src/daemon.rs`, `src/winsys/{mod,fake,real}.rs`, `src/main.rs`, `scripts/linch`, `tests/bash/test_linch.sh`.

**Interfaces:**
- Consumes: Task 1.
- Produces:
```rust
// WinSys
fn focus_window(&self, hwnd: i64) -> anyhow::Result<()>;   // real: restore if minimised, SetForegroundWindow
// FakeWinSys
pub fn focused(&self) -> Option<i64>;
// ipc
pub enum Request { Ping, Attach(AttachRequest), List, Shutdown, Entries, Activate(Target), Go { query: String }, Status }
pub struct Response { pub ok: bool, pub message: String, pub state: Option<State>, #[serde(default)] pub entries: Option<Vec<Entry>> }
// daemon — `Dispatch` already exists (Stage 1 fix wave: one worker thread owns WinSys + State;
// `handle(state, ws, req, warn)` is pure). Add:
pub fn run_with<W: WinSys + Send + 'static>(ws: W, home: PathBuf, pipe: String,
    ui: Option<Box<dyn FnOnce(Dispatch) + Send>>) -> anyhow::Result<()>;   // `run` = run_with(.., None)
pub fn set_hotkey_status(s: String);  pub fn hotkey_status() -> String;   // process-global, default "not started"
```
- `Entries`: reconcile, then `palette::entries(state, ws.desktops())` in `entries`.
- `Activate(Workspace{id})`: reconcile first. Live → `switch_to(desktop_guid)`, `focus_window(terminal_hwnd)`, `last_active = now`, message = workspace name. Closed → error `restore is not available yet`. Unknown id → error `no such workspace`. `Activate(Desktop{guid})` → `switch_to`.
- `Go{query}`: entries → filter → first → Activate; none → error `no workspace matches "<query>"`.
- `Status`: message `daemon pid <pid>, hotkey: <hotkey_status()>, state: <state path>`.
- `run_with`: after the worker starts, if `ui` is Some, spawn it on its own thread with a clone of the worker's `Dispatch` (the same path pipe connections use — no second code path). `Entries`/`Activate`/`Go` run the same dead-terminal cleanup as `List` before acting.
- CLI: `linch.exe go <query...>` (joins words), `linch.exe status`. Bash: `linch go <query...>` and `linch status` pass through (remove them from the "not implemented" reserved list).

- [ ] **Step 1: Failing tests** (inline daemon tests with `FakeWinSys`): `entries_lists_workspaces_and_desktops`, `activate_live_switches_and_focuses_terminal` (asserts `current()`, `focused()`, `last_active` advanced), `activate_unmanaged_desktop_switches`, `activate_closed_errors`, `activate_live_with_dead_terminal_reconciles_first`, `go_picks_first_match`, `go_with_no_match_errors`, `status_reports_hotkey_state` (after `set_hotkey_status("registered Win+Alt+Space")`), `ui_dispatch_saves_state` (run_with + a ui closure that sends Activate through Dispatch → `state.json` reflects new `last_active`). Bash: `linch go foo bar` → stub gets `go`,`foo`,`bar`; `linch status` → `status`.
- [ ] **Step 2:** `cargo test` + `bash tests/bash/test_linch.sh` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** → PASS; shellcheck clean.
- [ ] **Step 5:** Commit `feat: activate, go and status requests`.

### Task 3: Win32 palette, hotkey, linchd

**Files:** Create `src/palette/win32.rs`, `src/bin/linchd.rs`; modify `src/main.rs` (`daemon` subcommand uses the UI too), `src/client.rs`, `Cargo.toml`.

**Interfaces:**
- Consumes: `Dispatch`, `run_with`, `set_hotkey_status`, `Entry`, `filter`, `Target`.
- Produces: `pub fn run(dispatch: Dispatch)` (the UI thread body; never returns unless the window fails, then logs via `set_hotkey_status`/error).

Behaviour:
- `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` once; scale sizes by window DPI.
- One hidden top-level popup (`WS_POPUP | WS_BORDER`, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW`), an `EDIT` child (search box) and an owner-drawn fixed-height `LISTBOX` child. Width 640 px @96 DPI; rows 44 px (title line + smaller detail line); at most 8 rows visible; window height follows row count. Dark colours: background `#1F1F1F`, text `#E8E8E8`, detail `#A0A0A0`, selection `#2D4F7C`, closed titles `#8A8A8A`. Font Segoe UI: 20 px search, 15 px title, 12 px detail.
- `RegisterHotKey(hwnd, 1, MOD_WIN|MOD_ALT|MOD_NOREPEAT, VK_SPACE)`; record `registered Win+Alt+Space` or `failed: <GetLastError text>` via `set_hotkey_status`.
- `WM_HOTKEY`: fetch `Entries`, clear the search box, fill the list, select row 0, centre on the monitor under the cursor (upper third), pin the window to all desktops (`winvd::pin_window`; tolerate failure), show, `SetForegroundWindow`, focus the edit.
- `EN_CHANGE`: `filter` the cached entries, refill, select row 0.
- Edit subclass: Up/Down move selection (wrap off), Enter activates, Esc hides. Mouse click on a row activates.
- `WM_ACTIVATE` with `WA_INACTIVE` → hide.
- Activate: hide first, then `Dispatch(Activate(target))`; on error `MessageBeep(MB_ICONWARNING)` (error is logged by the daemon).
- `src/bin/linchd.rs`: `#![windows_subsystem = "windows"]`; runs `daemon::run_with(RealWinSys, linch_home(), pipe_name(), Some(Box::new(palette::win32::run)))`.
- `client::send` spawns `linchd.exe` from the same directory as the current exe if it exists, else `<current exe> daemon` (same CreateProcessW flags as now).

- [ ] **Step 1:** Ignored test `palette_window_creates_and_registers` (creates the UI on a thread with a stub Dispatch, waits ≤2 s for `hotkey_status()` to leave "not started", asserts it starts with `registered` or `failed`, then posts `WM_CLOSE`/quits). Not run in CI; run it once manually.
- [ ] **Step 2:** Implement.
- [ ] **Step 3:** `cargo build` (both bins) with no warnings; `cargo test`; run the ignored test once. Expected: `registered Win+Alt+Space` (or a precise failure reason to report).
- [ ] **Step 4:** Commit `feat: Win32 palette and hotkey`.

### Task 4: Installer and startup

**Files:** Modify `scripts/install.sh`, `CLAUDE.md`.

- Copy `linchd.exe` beside `linch.exe` (same retry-after-shutdown copy).
- Register the Run key with `reg.exe add "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v linch /t REG_SZ /d "\"<win path>\linchd.exe\"" /f` (Windows path via `wslpath -w`).
- After install: start the daemon via `linch.exe ping`, then print `linch.exe status`.
- CLAUDE.md: palette, hotkey, linchd, Run key, how to check status.

- [ ] **Step 1:** Implement; `shellcheck` clean.
- [ ] **Step 2:** `bash scripts/install.sh` → ends with a status line showing `hotkey: registered Win+Alt+Space`; `reg.exe query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v linch` shows the path; `tasklist.exe | grep -i linchd` shows the daemon.
- [ ] **Step 3:** Commit `feat: install linchd and register at startup`.

### Task 5: Acceptance (automated part) and morning checklist

- [ ] **Step 1:** With the installed daemon: create a test workspace the same way Stage 1 acceptance did (fresh WT window in a temp repo), then `linch.exe go <repo name>` from the test window or via the pipe → current desktop becomes the workspace's; `linch.exe go nomatch` → exit 1 with the message. Clean up the test window/desktop afterwards. User desktops unchanged.
- [ ] **Step 2:** If the session is unlocked, post `WM_HOTKEY` to the palette window (find it by class) and confirm it becomes visible; otherwise note it as a manual check.
- [ ] **Step 3:** Write the morning checklist into the report: Win+Alt+Space from two different desktops; typing filters; Enter lands on the right desktop with the terminal focused; Esc and clicking elsewhere hide it; an unmanaged desktop (CF) is reachable; reboot/sign-out → daemon is back (Run key).
