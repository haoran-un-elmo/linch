# Windows Claude Hook Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Claude Code running natively on Windows (PowerShell in Windows Terminal, admin or not) attaches its terminal to a workspace and renames it per prompt, like the WSL hook; such workspaces restore by reopening their WT profile in their folder.

**Architecture:** A workspace records its shell (`Shell::Wsl`, today's behaviour and the serde default, or `Shell::Profile { guid }`). A new `linch.exe hook session-start|prompt` (Rust, `src/hook.rs`) ports `hook_main` from `scripts/linch`, using `src/wincontext.rs` for the Windows-side context (git, PR, Claude session file, name). `linch.exe attach` without `--cwd` gathers that context itself. An elevated `linch.exe` never starts the daemon. `linch install-hook`/`doctor` (Bash, run in WSL) also manage the Windows Claude settings.

**Tech Stack:** Rust (`clap`, `serde_json`, `windows` 0.58), Bash + `jq` (WSL side only).

**Spec:** `docs/superpowers/specs/2026-12-15-windows-sessions-and-apps-design.md` (Goal 1, "State", "Attach", "Windows hook", stage 2). Stage 2 does **not** include attach rule 2 (joining app-only workspaces, stage 4), the `terminal` setting or the Apps list (stage 3).

## Global Constraints

Verified on this machine (probe 2026-12-16, Claude Code 2.1.347, `%TEMP%\linch-probe\report.md`):

- Windows Claude runs hooks under Git Bash: `sh 'C:/Users/haoran.un/AppData/Local/linch/bin/linch.exe' hook session-start` works (quoted, forward slashes). `jq` is not installed on Windows.
- Hook stdin, SessionStart: `session_id, transcript_path, cwd, hook_event_name, source` (+ `model`, `scratchpad_dir` when interactive). UserPromptSubmit: `session_id, transcript_path, cwd, prompt_id, permission_mode, hook_event_name, prompt` (+ `scratchpad_dir` when interactive). `cwd` is a Windows path. No `session_title` was seen (keep reading it if present, as the WSL hook does).
- Hook env: `CLAUDE_PID` = the claude.exe PID; `%USERPROFILE%\.claude\sessions\<CLAUDE_PID>.json` holds `sessionId`, `kind` (`"interactive"`), `name`. `CLAUDE_CODE_ENTRYPOINT` is `cli` interactive, `sdk-cli` for `-p`. `WT_PROFILE_ID` (`{guid}`) and `WT_SESSION` are set in WT tabs (inherited by child processes).
- Nothing in a hook's env shows elevation; `linch.exe` checks its own token. Admin tabs run in a separate (elevated) WT window, which a non-elevated linch can move, focus and message (spike 2026-12-15).
- Workspace restore of a profile: `wt.exe -w new -p <guid>` plus `-d <cwd>` when cwd is not empty; `;` in cwd escaped as `\;` (as `wt_args` does today).
- Existing `state.json` must load unchanged (WSL workspaces get `Shell::Wsl`). WSL attach/restore output must not change.
- An elevated `linch.exe` never spawns the daemon.
- Deferred to stage 3 (with the Apps list and the WT settings parser): the non-blocking launch the spec requires for elevated profiles, and storing the profile's name. In stage 2 a profile restore uses today's blocking `open_window` wait (10 s), so an admin restore works only if the UAC prompt is accepted within that time; `Shell::Profile` holds only the GUID.
- Hooks never fail: `linch.exe hook` always exits 0; its only stdout is the optional `{"systemMessage":"linch: /color <family>"}` line.
- Comments: describe what code does now, no history; budget 6 lines per doc, 4 per code comment.
- Build `cargo build --release`; test `cargo test` (Windows test binaries via interop: test paths are Windows paths). `tests/daemon_ipc.rs` can fail on a cold first full run (pre-existing); re-run once.

## Review Focus

1. A `-p` / SDK run of Windows Claude must never attach (session file `kind` not `interactive`, or no file and `CLAUDE_CODE_ENTRYPOINT != cli`). Test in Task 3 (`hook_skips_non_interactive`).
2. Garbage, empty or slow stdin: the hook logs `skipped: bad input` and exits 0 within ~2 s. Test in Task 3 (`hook_bad_input_is_skipped`) plus the bounded reader's timeout test.
3. Elevated hook with no daemon running: no spawn, logs `failed: …`, exits 0. Tests in Task 2 (`elevated_never_spawns`) and Task 3 (`hook_send_failure_is_logged`).
4. A cwd containing `;` or spaces restores correctly (`-d` value escaped, passed as one argument). Test in Task 1 (`wt_args_for_a_profile`).
5. Old `state.json` (no `shell`) round-trips as WSL and WSL restore args are unchanged. Test in Task 1 (`old_state_reads_as_wsl`).

---

### Task 1: Shell model, restore and attach

**Files:**
- Modify: `src/state.rs` (`Shell`, `Workspace.shell`)
- Modify: `src/workspace.rs` (`AttachRequest.shell`, `attach` sets it)
- Modify: `src/restore.rs` (`wt_args` per shell)
- Modify: `src/new_workspace.rs` (distro from the most recent WSL workspace)
- Modify: `src/palette/mod.rs` (`short_path` for Windows home)
- Modify: `src/main.rs` (`AttachArgs --wt-profile`)
- Modify: every `Workspace { .. }` / `AttachRequest { .. }` literal in tests (add the field)

**Interfaces:**
- Produces: `pub enum Shell { #[default] Wsl, Profile { guid: String } }` in `src/state.rs`, `#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]`, `#[serde(tag = "kind", rename_all = "lowercase")]`.
- Produces: `Workspace.shell: Shell` (`#[serde(default)]`), `AttachRequest.shell: Shell` (`#[serde(default)]`).
- Produces: `linch.exe attach --wt-profile=<guid>` → `AttachRequest.shell = Shell::Profile { guid }` (absent → `Wsl`).

- [ ] **Step 1: Write the failing tests**

In `src/state.rs` tests:
```rust
#[test]
fn old_state_reads_as_wsl() {
    // A workspace JSON without "shell" (copy one from an existing test fixture).
    let w: Workspace = serde_json::from_str(OLD_WORKSPACE_JSON).unwrap();
    assert_eq!(w.shell, Shell::Wsl);
    let p = Shell::Profile { guid: "{61c5}".into() };
    let back: Shell = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(back, p);
}
```
In `src/restore.rs` tests (beside `wt_args_escape_semicolons`):
```rust
#[test]
fn wt_args_for_a_profile() {
    let mut w = /* existing test workspace helper */;
    w.shell = Shell::Profile { guid: "{61c5}".into() };
    w.cwd = r"C:\src\a;b c".into();
    assert_eq!(wt_args(&w), ["-w", "new", "-p", "{61c5}", "-d", r"C:\src\a\;b c"]);
    w.cwd = String::new();
    assert_eq!(wt_args(&w), ["-w", "new", "-p", "{61c5}"]);
}
```
`wt_args_escape_semicolons` stays unchanged (WSL output unchanged).

In `src/workspace.rs` tests: `attach_records_the_shell` — attach with `req.shell = Shell::Profile{guid:"{g}"}`, `distro = ""` → stored workspace has that shell; a later attach of the same hwnd with `Shell::Wsl` stores `Wsl`.

In `src/new_workspace.rs` tests: `terminal_distro_comes_from_the_latest_wsl_workspace` — most recent workspace is a `Profile` one with `distro = ""`, an older WSL one has `distro = "Debian"` → the opened `wt.exe` args contain `-d Debian`.

In `src/palette/mod.rs` `short_path_cases`: add `short_path(r"C:\Users\haoran.un") == "~"`, `short_path(r"C:\Users\haoran.un\src\x") == r"~\src\x"`, `short_path(r"D:\work") == r"D:\work"`.

In `src/main.rs` tests: `attach_args(&["--project=p", "--cwd=/c", "--wt-profile={g}"]).into_request(7).shell == Shell::Profile { guid: "{g}".into() }`; without it, `Shell::Wsl`.

- [ ] **Step 2: Run to verify they fail** — `cargo test --lib` → compile errors (`Shell` missing).

- [ ] **Step 3: Implement**
- `Shell` + fields; `attach` sets `w.shell = req.shell` alongside `w.distro`.
- `wt_args(w)`: `Wsl` → today's args exactly; `Profile { guid }` → `-w new -p <guid>` then `-d <cwd with ; → \;>` if cwd not empty.
- `new_workspace`: distro from the most recent workspace whose `shell == Shell::Wsl`.
- `short_path`: also `<drive>:\Users\<user>` (case-insensitive `Users`) → `~`, `~\tail`.
- `AttachArgs.wt_profile: Option<String>` (`#[arg(long)]`).

- [ ] **Step 4: Run** `cargo test` → all PASS.

- [ ] **Step 5: Commit** — `feat: workspaces record their shell; restore reopens a WT profile`

---

### Task 2: Windows context and the elevation guard

**Files:**
- Create: `src/wincontext.rs` (+ `pub mod wincontext;` in `src/lib.rs`)
- Modify: `src/process.rs` (`is_elevated`)
- Modify: `src/client.rs` (`send` refuses to spawn when elevated)
- Modify: `src/main.rs` (`attach` without `--cwd` gathers context)

**Interfaces:**
- Produces in `src/wincontext.rs`:
  - `pub trait Git { fn run(&self, cwd: &Path, args: &[&str]) -> Option<String>; fn pr(&self, cwd: &Path) -> Option<(u32, String)>; }` — `run` = trimmed stdout of `git <args>` on success; `pr` = `gh pr view --json number,url` (3 s timeout, `None` if `gh` is missing or fails). `pub struct RealGit;` implements it with `std::process::Command` (`CREATE_NO_WINDOW`, stdin null).
  - `pub fn project_name(cwd: &Path, git: &dyn Git) -> String` — dir name of the parent of `git rev-parse --path-format=absolute --git-common-dir`, else `cwd`'s file name (as `project_name` in `scripts/linch`).
  - `pub fn git_info(cwd: &Path, git: &dyn Git) -> Option<GitInfo>` — remote `origin` URL, current branch, PR only when a branch exists; `None` when nothing was found.
  - `pub struct ClaudeSession { pub interactive: bool, pub name: String }` and `pub fn claude_session(claude_dir: &Path, pid: Option<u32>, id: &str, entrypoint: Option<&str>) -> ClaudeSession` — reads `<claude_dir>/sessions/<pid>.json`; if its `sessionId == id`: `interactive = kind == "interactive"`, `name` from `name`. No pid / no file / other id: `interactive = entrypoint == Some("cli")`, empty name.
  - `pub fn resolve_name(id: &str, title: Option<&str>, file_name: &str, cwd: &Path, git: &dyn Git) -> String` — order as `resolve_name` in `scripts/linch`: title, file name, linked worktree's dir name (`--git-dir` != `--git-common-dir` → `--show-toplevel` file name), branch, first 8 chars of `id`.
  - `pub fn claude_dir() -> PathBuf` — `$CLAUDE_CONFIG_DIR`, else `%USERPROFILE%\.claude`.
  - `pub fn attach_request(hwnd: i64, cwd: &Path, project: Option<String>, session: Option<String>, git: &dyn Git) -> Result<AttachRequest>` — Windows context for an attach: `cwd` as a string, `distro = ""`, `shell = Profile { guid: $WT_PROFILE_ID }` (error `not in a Windows Terminal tab (WT_PROFILE_ID unset)` when unset), `wt_session` from env, project from the arg else `project_name`, git from `git_info`, `named` when project or session was given. Env read through a small `pub struct WinEnv { wt_profile: Option<String>, wt_session: Option<String> }` argument (`WinEnv::from_env()`) so tests pass values.
- Produces in `src/process.rs`: `pub fn is_elevated() -> bool` (token `TokenElevation`; false if unreadable).
- Produces in `src/client.rs`: `pub fn spawn_unless_elevated(elevated: bool, spawn: &dyn Fn() -> Result<()>) -> Result<()>` — `elevated` → `Err` with `linch daemon is not running (an elevated linch does not start it; run linch.exe ping from a normal shell)`; `send` uses it with `process::is_elevated()` and `spawn_daemon`.

- [ ] **Step 1: Write the failing tests** (in `src/wincontext.rs`, with a `FakeGit { replies: HashMap<String, String>, pr: Option<(u32, String)> }` keyed by `args.join(" ")`):
- `project_name_from_common_dir`: `rev-parse --path-format=absolute --git-common-dir` → `C:/src/repo/.git` gives `repo`; no reply gives the cwd's dir name.
- `git_info_reads_remote_branch_pr`; `git_info_none_outside_a_repo`; PR is not asked for when there is no branch.
- `claude_session_reads_the_pid_file` (temp dir with `sessions/123.json` `{"sessionId":"s1","kind":"interactive","name":"Fix it"}`): pid 123, id `s1` → interactive, name `Fix it`; `kind: "sdk-cli"`-style non-interactive kind → not interactive; other id → falls back to entrypoint (`cli` → interactive, `sdk-cli` → not); no pid → entrypoint.
- `resolve_name_order`: each fallback in turn, ending with `"abcdefgh"` from id `abcdefgh-1234`.
- `attach_request_from_windows_context`: `WinEnv { wt_profile: Some("{g}"), .. }` → `shell == Profile{guid:"{g}"}`, `distro == ""`, `named == false`; with a project → `named == true`; `wt_profile: None` → error text above.
- In `src/client.rs`: `elevated_never_spawns` — `spawn_unless_elevated(true, &|| panic!())` is `Err`; `(false, &|| Ok(()))` is `Ok`.

- [ ] **Step 2: Run to verify they fail** — `cargo test --lib wincontext client` → compile errors.

- [ ] **Step 3: Implement** the functions above. In `main.rs`: `AttachArgs.project` and `.cwd` become `Option<String>`; when `cwd` is `None`, build the request with `wincontext::attach_request(hwnd, &current_dir, project, session, &RealGit)` (plus `--hwnd`, `--from-hook` and `--named` as given); when `cwd` is given, today's path (Bash front end) is unchanged — keep the `--project` requirement there with a clear error if missing.

- [ ] **Step 4: Run** `cargo test` → all PASS (existing `main.rs` attach tests still pass).

- [ ] **Step 5: Commit** — `feat: Windows attach context; an elevated linch never starts the daemon`

---

### Task 3: `linch.exe hook`

**Files:**
- Create: `src/hook.rs` (+ `pub mod hook;` in `src/lib.rs`)
- Modify: `src/main.rs` (`Hook { event }` subcommand)

**Interfaces:**
- Consumes: Task 2's `wincontext` functions and `WinEnv`; `client::send`.
- Produces in `src/hook.rs`:
  - `pub enum Event { SessionStart, Prompt }` (clap `ValueEnum`: `session-start`, `prompt`).
  - `pub struct HookEnv { pub win: WinEnv, pub claude_pid: Option<u32>, pub entrypoint: Option<String>, pub claude_dir: PathBuf, pub cache_dir: PathBuf, pub hwnd: i64 }` (`cache_dir` = `%TEMP%\linch`).
  - `pub fn run(event: Event, input: &str, env: &HookEnv, git: &dyn Git, send: &mut dyn FnMut(&Request) -> Result<Response>) -> Outcome` where `pub struct Outcome { pub log: String, pub stdout: Option<String> }`.
  - `pub fn read_input(r: impl Read + Send + 'static, limit: usize, timeout: Duration) -> String` — at most `limit` bytes (1 MiB), empty string on timeout (2 s), via a helper thread.
  - `pub fn log(cache_dir: &Path, event: Event, id: &str, outcome: &str)` — appends `<local time> <event> <id[..8]> <outcome>` to `<cache_dir>/hook.log`, trimmed to the last 200 lines past 500; never fails.
- Behaviour of `run` (mirrors `hook_main` in `scripts/linch`; log texts verbatim):
  1. Input not a JSON object, or `session_id` not `^[A-Za-z0-9_-]+$`, or `cwd` empty → `skipped: bad input`.
  2. SessionStart only: `win.wt_session` unset → `skipped: WT_SESSION unset`; `source == "compact"` → `skipped: compact`; `win.wt_profile` unset → `skipped: WT_PROFILE_ID unset`.
  3. `claude_session(...)` not interactive → `skipped: not an interactive session`.
  4. `cwd` not an existing directory → `skipped: cwd missing`.
  5. Name = `resolve_name(id, session_title, file name, cwd, git)`.
  6. SessionStart: send `Attach` = `attach_request(env.hwnd, cwd, None, Some(name), git)` with `claude_session_id = Some(id)`, `from_hook = true`, `named = false`. Send error → `failed: <error>`. Reply message starting `ignored:` → log the message. Otherwise log `attached <name>`, then send `Color { claude_session_id: Some(id) }`; a reply `#RRGGBB <family> <name>` with a lowercase family gives `stdout = {"systemMessage":"linch: /color <family>"}`.
  7. Prompt: if `<cache_dir>/<id>.name` already holds `name` → `skipped: name unchanged`. Else send `Rename { claude_session_id: id, session_name: name }`; error → `failed: <error>` (cache untouched); ok → write the cache (temp file + rename) and log `renamed <name>`.
- `main.rs`: `Cmd::Hook { event }` builds `HookEnv` from the environment (hwnd = the foreground window read at start), calls `read_input(stdin)`, `run` with `client::send`, `log`, prints `stdout` if any, and returns `ExitCode::SUCCESS` always.

- [ ] **Step 1: Write the failing tests** (in `src/hook.rs`, temp dirs for `claude_dir`/`cache_dir`, `FakeGit`, a recording `send`):
- `hook_bad_input_is_skipped`: `""`, `"[]"`, `{"session_id":"a/b","cwd":"C:\\"}` → log `skipped: bad input`, no send.
- `hook_session_start_needs_wt_session_and_profile`, `hook_skips_compact`.
- `hook_skips_non_interactive`: session file kind not interactive → `skipped: not an interactive session`, no send; no file + entrypoint `sdk-cli` → same.
- `hook_session_start_attaches_and_prints_colour`: sent `Attach` has `from_hook`, `shell == Profile`, `session_name == Some(name)`, `claude_session_id == Some(id)`; `Color` reply `#112233 teal Teal` → `stdout == Some(r#"{"systemMessage":"linch: /color teal"}"#)`; log `attached <name>`.
- `hook_ignored_attach_is_logged`: reply `ignored: terminal was closed with linch close` → that log, no Color.
- `hook_send_failure_is_logged`: send returns `Err` → `failed: …`, `stdout == None`.
- `hook_prompt_renames_once`: first run sends `Rename` and writes the cache; second run with the same name logs `skipped: name unchanged` without sending; a failed send leaves no cache.
- `read_input_stops_at_limit_and_timeout`: a reader yielding 2 MiB returns 1 MiB; a reader that blocks returns `""` after the timeout (use a short timeout in the test).
- `log_trims`: a log of 501 lines plus one new line ends with 200 lines, the last being the new one.

- [ ] **Step 2: Run to verify they fail** — `cargo test --lib hook` → compile errors.

- [ ] **Step 3: Implement** `src/hook.rs` and the `Hook` subcommand.

- [ ] **Step 4: Run** `cargo test` → all PASS.

- [ ] **Step 5: Commit** — `feat: linch.exe hook for Claude Code on Windows`

---

### Task 4: `install-hook` and `doctor` cover the Windows Claude settings

**Files:**
- Modify: `scripts/linch` (`JQ_LINCH_DEFS`, `install_hook`, `doctor`, usage text)
- Modify: `tests/bash/test_install_hook.sh`, `tests/bash/test_doctor.sh`

**Interfaces:**
- Windows Claude dir: `$LINCH_WIN_CLAUDE_DIR`, else `$(wslpath "$("$CMD" /c 'echo %USERPROFILE%' | tr -d '\r')")/.claude` (reuse the script's existing `$CMD`/`$LINCH_CMD` stub mechanism). Missing dir → Windows side skipped with the line `Windows Claude not found; skipped`.
- Windows hook commands: `'<win exe>' hook session-start` and `'<win exe>' hook prompt`, `<win exe>` = `$LINCH_WIN_EXE`, else `wslpath -m "$LINCH_EXE"` (e.g. `C:/Users/haoran.un/AppData/Local/linch/bin/linch.exe`). Same groups as WSL (SessionStart matcher `startup|resume|clear`, timeout 10; UserPromptSubmit timeout 10, `async: true`).
- `is_linch` matches both forms: `test("(^|[/ ])linch(\\.exe)?'?'? hook (session-start|prompt)( |$)")` (adjust quoting so `'C:/…/linch.exe' hook prompt` and `/home/u/.local/bin/linch hook prompt` both match, and `notlinch hook prompt` does not).

- [ ] **Step 1: Write the failing tests**
- `test_install_hook.sh`: with `LINCH_WIN_CLAUDE_DIR` set to a temp dir holding a settings.json with an unrelated hook: install writes both linch groups to the Windows file (commands start with `'<LINCH_WIN_EXE>' hook`), keeps the unrelated hook, makes a backup; a second install reports already installed for both; `--remove` removes both sides' linch hooks only. With `LINCH_WIN_CLAUDE_DIR` pointing at a missing dir: WSL side still installed, output contains `Windows Claude not found; skipped`.
- `is_linch` cases: the two real command forms match; `notlinch hook prompt` does not.
- `test_doctor.sh`: Windows hooks installed → an `ok    hook (Windows): …` line; Windows dir present but no hooks → `FAIL  hook (Windows): not installed … — run: linch install-hook`; Windows dir missing → a `warn` line, no FAIL.

- [ ] **Step 2: Run to verify they fail** — `bash tests/bash/test_install_hook.sh; bash tests/bash/test_doctor.sh` → new cases fail.

- [ ] **Step 3: Implement**: factor `install_hook`'s per-file edit into a function taking `(file, command prefix)`, call it for the WSL file and (when found) the Windows file; same for the doctor hook check. Usage text: `linch install-hook [--remove]  add (or remove) linch's hooks in the WSL and Windows Claude settings`.

- [ ] **Step 4: Run** all Bash tests: `for t in tests/bash/test_*.sh; do bash "$t" || echo "FAIL $t"; done` → no FAIL.

- [ ] **Step 5: Commit** — `feat: install-hook and doctor cover Claude Code on Windows`

---

### Task 5: Docs, install, hand over

**Files:**
- Modify: `CLAUDE.md` (Architecture: `linch.exe` hook mode; Tooling: the 2026-12-16 probe facts from Global Constraints and the 2026-12-15 elevated-window spike; Layout: `src/hook.rs`, `src/wincontext.rs`, `Workspace.shell`, `wt_args` per shell, `linch.exe attach` without `--cwd`, elevated guard, `install-hook`/`doctor` Windows side; Build/test: new Bash env vars `LINCH_WIN_CLAUDE_DIR`, `LINCH_WIN_EXE`)

- [ ] **Step 1: Update `CLAUDE.md`** in its existing dense style, editing sentences in place.
- [ ] **Step 2: Full check** — `cargo build --release && cargo test && for t in tests/bash/test_*.sh; do bash "$t" || echo "FAIL $t"; done` → no failures.
- [ ] **Step 3: Commit** — `docs: Claude Code on Windows`
- [ ] **Step 4 (controller, not the implementer):** `bash scripts/install.sh`, then `linch install-hook` (shows the Windows settings change and its backup), then `linch doctor`.
- [ ] **Step 5 (controller): hand to the user** — in a new normal PowerShell tab run `claude` in a repo folder: a new desktop named after the session appears and the terminal moves there; send a prompt: the name updates; `/exit` and close the tab: the workspace shows under Closed; activate it from the palette: a PowerShell tab reopens in that folder. Repeat once in an admin tab (restore shows one UAC prompt; accept it within 10 s). `claude -p "hi"` in a tab: no desktop created (check `%TEMP%\linch\hook.log` shows `skipped: not an interactive session`).
