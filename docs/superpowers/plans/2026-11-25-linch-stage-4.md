# linch Stage 4 Implementation Plan: browser, close, restore

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `linch browser <url>...` opens URLs in the workspace's own Chrome window; `linch close [query] [--all]` closes a workspace; choosing a closed workspace in the palette or with `linch go` restores it: a terminal in the saved directory and Chrome on the saved URLs, on a correctly named desktop.

**Architecture:** New daemon requests (`Browser`, `Close`, `Restore`) implemented in pure workspace logic over three new `WinSys` primitives (`launch`, `top_windows`, `close_window`), so they are testable with `FakeWinSys`. New windows are found by diffing the top-level windows of a class before and after launching. Activating a closed workspace (palette, `go`) calls `Restore`.

**Tech Stack:** As before. Chrome at `C:\Program Files\Google\Chrome\Application\chrome.exe` (verified on this machine; look up `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe` first, fall back to that path). `wt.exe` via its App Execution Alias.

**Spec:** `docs/superpowers/specs/2026-11-25-linch-design.md` ("linch close", "Detached terminals", "After a reboot", "Restore") and `linch-spec.md` ("`linch browser`", "`linch close`", "Restoring a closed workspace").

## Global Constraints

- Window classes: terminal `CASCADIA_HOSTING_WINDOW_CLASS`, Chrome `Chrome_WidgetWin_1` (only visible, unowned, titled top-level windows count).
- New-window detection: snapshot before launch, poll every 100 ms for up to 10 s for a new window of the class; on timeout return an error naming what was launched. Never adopt a window that existed before the launch.
- Restore: reuse the workspace's desktop by GUID if it exists, else create and name it; switch to it before launching; move each new window to it if Windows put it elsewhere; record the handles; status `live`; `last_active = now`.
- Terminal launch: `wt.exe -w new wsl.exe -d <distro> --cd <cwd>` (omit `-d` when distro is empty). Resuming Claude is off (not implemented).
- Chrome on restore: only when `urls` is non-empty: `chrome.exe --new-window <url>...`.
- `linch browser`: the workspace is the one whose terminal is the calling (foreground) window. If its `chrome_hwnd` is a live Chrome window: focus it, then launch `chrome.exe <url>...` (opens as tabs in the last-focused window). Otherwise launch with `--new-window`, detect, move, record. Append URLs to `urls` (deduplicated).
- `linch close [query] [--all]`: no query → the calling terminal's workspace; with a query → best palette match among live workspaces. Close its Chrome window (`WM_CLOSE`), remove its desktop (Windows moves the terminal to a neighbour), mark `closed`, clear handles. Without `--all`, add the terminal handle to `State.detached_hwnds` (new `Vec<i64>`, serde default). With `--all`, also `WM_CLOSE` the terminal.
- Detached: attach requests carrying `from_hook: true` for a detached hwnd are ignored (ok, no change). A manual `linch` (no `from_hook`) removes the hwnd from `detached_hwnds` and attaches. The worker tick drops detached hwnds whose windows are gone.
- The hook path (`linch hook session-start`) passes `--from-hook` on attach.
- Client reply timeout for `Go`, `Activate`, `Restore`, `Browser`, `Close`: 30 s (others stay 10 s).
- Never remove or rename an unmanaged desktop.

## Review Focus

1. **Restore after reboot when the old desktop still exists**: reuses it; no duplicate. Test: Task 2 `restore_reuses_existing_desktop`.
2. **wt.exe/chrome window never appears** (launch failed): restore returns an error, the record stays `closed`, no stray empty desktop is left if one was created. Test: Task 2 `restore_timeout_removes_created_desktop`.
3. **`linch browser` from a terminal with no workspace**: clear error `this terminal is not a linch workspace (run linch first)`. Test: Task 3.
4. **`linch close` then Claude's next prompt / `/clear`** in the left-behind terminal: no new desktop (detached). Test: Task 4 `hook_attach_ignores_detached_window`.
5. **A user's Chrome window already open on the desktop** (not linch's): never adopted as the workspace's Chrome. Test: Task 1 `new_window_diff_ignores_existing`.

---

### Task 1: WinSys launch and window discovery

**Files:** `src/winsys/{mod,fake,real}.rs`, new `src/winsys/discover.rs` (pure diff/poll helper).
**Produces:**
```rust
// WinSys
fn launch(&self, program: &str, args: &[String]) -> anyhow::Result<()>;   // real: CreateProcessW, bInheritHandles=FALSE, no window flags change
fn top_windows(&self, class: &str) -> anyhow::Result<Vec<i64>>;           // visible, unowned, titled, not this process
fn close_window(&self, hwnd: i64) -> anyhow::Result<()>;                  // PostMessageW(WM_CLOSE)
fn chrome_path(&self) -> anyhow::Result<String>;
// discover.rs
pub fn wait_for_new_window(ws: &impl WinSys, class: &str, before: &[i64], timeout: Duration, poll: Duration) -> anyhow::Result<i64>;
// FakeWinSys: pub fn on_launch(&self, f: impl Fn(&str, &[String]) -> Option<(i64, &'static str)> + Send + 'static)  — scripted window creation; pub fn launches(&self) -> Vec<(String, Vec<String>)>; pub fn closed_windows(&self) -> Vec<i64>
```
- [ ] Tests: `new_window_diff_ignores_existing`, `wait_times_out_with_error`, fake launch scripting works.
- [ ] Implement; commit `feat: launch and discover windows`.

### Task 2: Restore

**Files:** `src/workspace.rs` (or new `src/restore.rs`), `src/daemon.rs`, `src/ipc.rs`, `src/main.rs`, `src/client.rs`.
**Produces:** `pub fn restore(state, ws, id: &str, now) -> anyhow::Result<Workspace>`; `Request::Restore { id }`; `Activate`/`Go` on a closed workspace call `restore` (replacing `restore is not available yet`; a closed workspace whose desktop exists also restores now — it is closed because its terminal is gone). 30 s client timeout for the long requests.
- [ ] Tests: `restore_creates_desktop_launches_terminal_and_records`, `restore_reuses_existing_desktop`, `restore_opens_chrome_when_urls`, `restore_without_urls_skips_chrome`, `restore_timeout_removes_created_desktop` (record stays closed), `restore_omits_distro_flag_when_empty`, `go_restores_closed`.
- [ ] Implement; commit `feat: restore closed workspaces`.

### Task 3: `linch browser`

**Files:** daemon/ipc/main/workspace, `scripts/linch`, bash tests.
**Produces:** `Request::Browser { hwnd: i64, urls: Vec<String> }`; CLI `linch.exe browser [--hwnd=N] <url>...` (fg captured first like attach); Bash `linch browser <url>...` calls `fg` first and passes `--hwnd`.
- [ ] Tests: `browser_launches_new_window_and_records`, `browser_reuses_live_chrome_window` (focus then launch without `--new-window`), `browser_dedupes_urls`, `browser_from_non_workspace_errors`; bash passthrough test.
- [ ] Implement; commit `feat: linch browser`.

### Task 4: `linch close` and detached terminals

**Files:** state (detached_hwnds), workspace/daemon/ipc/main, `scripts/linch` (close, `--from-hook` on hook attach), bash tests.
**Produces:** `Request::Close { hwnd: Option<i64>, query: Option<String>, all: bool }`; `AttachRequest.from_hook: bool` (serde default false); CLI `linch.exe close [--hwnd=N] [--all] [query...]`; `linch.exe attach --from-hook`.
- [ ] Tests: `close_removes_desktop_closes_chrome_marks_closed_and_detaches`, `close_all_also_closes_terminal_not_detached`, `close_by_query`, `close_unknown_errors`, `hook_attach_ignores_detached_window`, `manual_attach_reattaches_detached_window`, `tick_prunes_dead_detached_hwnds`; bash: `linch close`, `linch close --all foo`, hook passes `--from-hook`.
- [ ] Implement; commit `feat: linch close and detached terminals`.

### Task 5: Install and acceptance (automated part)

- [ ] `bash scripts/install.sh`; e2e in a fresh WT window (temp repo): attach (stand-in hwnd if locked) → `linch browser https://example.com` → Chrome window on the workspace desktop → `linch close --all` from outside by query → desktop gone, record closed → `linch go <repo>` → restore: new terminal in the repo dir + Chrome on example.com on a desktop named like before → clean up (close windows, remove the test desktop, drop the record with the daemon stopped). User desktops unchanged.
- [ ] Morning checklist: palette → closed workspace → restored; reboot test; `linch close` leaves the terminal and the next Claude prompt doesn't re-adopt it.
