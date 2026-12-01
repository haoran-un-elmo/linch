# Palette UX Stage B Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Closed workspaces expire after a configurable number of days, a manual `linch` keeps the workspace's Claude context, and a mistyped subcommand is refused instead of becoming a workspace.

**Architecture:** Expiry is a pure function over `State` (`src/state.rs`) called from the daemon's 1 s tick; every place that closes a workspace goes through one `Workspace::set_closed`. The attach fix is two lines in `workspace::attach`. The typo guard lives in the Bash front end (`scripts/linch`), before it falls through to attach.

**Tech Stack:** Rust (chrono, serde), Bash. Cross-compiled to `x86_64-pc-windows-gnu`; tests run through WSL interop.

**Spec:** `docs/superpowers/specs/2026-12-01-palette-ux-review-design.md` (Stage B section)

## Global Constraints

- Work in `/home/haoran/haoran/linch-ux` (branch `feat/palette-ux`, equal to `master` at 47effa0 when this plan starts). Never run `cargo test -- --ignored`.
- New `State`/`Workspace`/`Config` fields: `#[serde(default)]` (or a default fn) so existing `state.json` and `config.json` load.
- Comments follow `~/.claude/rules/COMMENTS.md`: what the code does now; no history; doc ≤ 6 lines, code comment ≤ 4.
- Keep `CLAUDE.md` and `README.md` true for every behaviour a task changes, in that task's commit.
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Stage only the files you changed.

## Review Focus

- A workspace closed today whose `last_active` is weeks old must NOT vanish at once: `closed_at` decides when present. → Task 1 test.
- A closed workspace that is restored, then closed again later, gets a fresh `closed_at` (no stale clock). → Task 1 test.
- `closed_ttl_days: 0` keeps closed workspaces forever; an existing `config.json` without the key gets 7. → Task 1 test.
- A manual `linch` with no Claude session id keeps the existing one; a hook attach with a new id still replaces it. → Task 2 test.
- Real project names near a subcommand but beyond the threshold (`doc`, `golf`, `salary`) are NOT refused; `--` always bypasses. → Task 3 tests.

---

### Task 1: Closed workspaces expire

**Files:**
- Modify: `src/state.rs` (`Workspace.closed_at`, `Workspace::set_closed`, `expire_closed`, tests)
- Modify: `src/workspace.rs` (`mark_closed` ~line 48, `forget_vanished` ~line 85, `attach` ~line 198), `src/close.rs` (~line 42), `src/restore.rs` (~line 94)
- Modify: `src/config.rs` (`Config.closed_ttl_days`), `src/main.rs` (`config_cmd` prints it), `src/daemon.rs` (`tick`)

**Interfaces:**
- Produces: `Workspace.closed_at: Option<DateTime<Utc>>` (`#[serde(default)]`); `impl Workspace { pub fn set_closed(&mut self) }` — sets `status = Closed` and `closed_at = Some(Utc::now())`; `pub fn expire_closed(state: &mut State, now: DateTime<Utc>, ttl_days: u32) -> Vec<String>` (state.rs) — removes closed workspaces whose `closed_at.unwrap_or(last_active)` is more than `ttl_days` days before `now`, returns their names; `ttl_days == 0` removes nothing. `Config.closed_ttl_days: u32`, default 7 (a missing key and `Config::default()` both give 7).

- [ ] **Step 1: Write failing tests**

```rust
// state.rs
#[test] fn expire_closed_drops_only_closed_past_the_ttl() // closed 8 days ago → removed (name returned); closed 6 days ago → kept; live with old last_active → kept
#[test] fn expire_closed_prefers_closed_at_over_last_active() // last_active 30 days ago, closed_at 1 day ago → kept; no closed_at, last_active 8 days ago → removed
#[test] fn expire_closed_zero_ttl_keeps_everything()
#[test] fn set_closed_stamps_closed_at() // Some, within a second of now; a second set_closed after a restore replaces it
// config.rs
#[test] fn closed_ttl_days_defaults_to_seven() // Config::default() and a config.json without the key → 7; {"closed_ttl_days":0} → 0
// daemon.rs (worker, fake WinSys)
#[test] fn tick_expires_old_closed_workspaces() // a closed record with closed_at 8 days old → gone after tick, saved state lacks it
```

- [ ] **Step 2: Run** `cargo test --lib` — Expected: FAIL (missing items).
- [ ] **Step 3: Implement.** All three closing sites call `set_closed()` (`mark_closed` keeps clearing `terminal_hwnd`; `close.rs` keeps its own `terminal_hwnd = None`). `attach` and `restore` set `closed_at = None` when they make a workspace live. `tick` calls `expire_closed(&mut self.state, Utc::now(), config.closed_ttl_days)` after `sync` and logs `expired closed workspace "<name>"` per name. `config_cmd` prints `closed_ttl_days: N` after `marking` (no setter). Docs: CLAUDE.md `src/config.rs` and `src/state.rs` lines; README Files/`config.json` mention and "Closing and restoring" (closed workspaces are forgotten after 7 days, `closed_ttl_days` in `config.json`, 0 = keep).
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: forget closed workspaces after closed_ttl_days`

### Task 2: Manual `linch` keeps Claude context

**Files:**
- Modify: `src/workspace.rs` (`attach` ~lines 186-200, tests)

**Interfaces:**
- Consumes: `NameSource::{Hook, Manual}`, `hook_may_rename` (unchanged).

- [ ] **Step 1: Write failing tests** (workspace.rs, fake WinSys)

```rust
#[test] fn manual_attach_keeps_claude_session_id() // hook attach with id "s1", then manual attach (no id) from the same hwnd → claude_session_id Some("s1")
#[test] fn hook_attach_replaces_claude_session_id() // id "s1" then hook attach with "s2" → Some("s2")
#[test] fn manual_attach_sets_manual_name_source() // manual attach → NameSource::Manual; then rename_session(.., "s1", "other", NamingMode::Manual) keeps the manual name
#[test] fn hook_attach_sets_hook_name_source()
```

- [ ] **Step 2: Run** `cargo test --lib workspace::` — Expected: FAIL.
- [ ] **Step 3: Implement.** `w.claude_session_id = req.claude_session_id.or(w.claude_session_id.take())`; `w.name_source = if req.from_hook { NameSource::Hook } else { NameSource::Manual }` inside the existing rename branch. Check CLAUDE.md's "Manual `linch` runs always rename" still reads true; add that a manual run's name is kept from hook renames under `naming: manual`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `fix: manual linch keeps the Claude session and its name`

### Task 3: Typo guard for subcommands

**Files:**
- Modify: `scripts/linch` (new `typo_of` function, dispatch `*)` branch, header comment)
- Test: `tests/bash/test_linch.sh`

**Interfaces:**
- Produces: `typo_of <word>` — prints the subcommand `<word>` is a likely typo of, else nothing. Subcommands: `list go status config browser close color hook install-hook install-browser doctor`. Distance: optimal string alignment (a swap of two adjacent letters counts 1). A typo is distance ≥ 1 and ≤ 1 for subcommands of 4 letters or fewer, ≤ 2 for longer ones. Closest wins; ties go to the earlier name in the list.

- [ ] **Step 1: Write failing tests** (test_linch.sh, `check` style)

```bash
t_typo_list()   # `linch lsit` → exit 2, stderr exactly: linch: did you mean "list"? To use "lsit" as a project: linch -- lsit ; stub exe never called with attach
t_typo_doctor() # `linch doctr` → did you mean "doctor"
t_typo_session_arg() # `linch clsoe --all` → refused ("close") — the first argument is checked whatever follows
t_not_typo()    # `linch doc`, `linch golf`, `linch salary` → attach with --project=<word>
t_dashdash_bypasses_typo() # `linch -- lsit` → attach --project=lsit
```

- [ ] **Step 2: Run** `bash tests/bash/test_linch.sh` — Expected: the new cases FAIL.
- [ ] **Step 3: Implement** `typo_of` in pure Bash (no external tools); in the dispatch `*)` branch, when `$1` is non-empty and does not start with `-`, refuse with the message above on stderr and `exit 2`. Header comment and `usage` unchanged except a one-line note that a near-miss subcommand is refused. README Usage: one line under the `linch -- <project>` row.
- [ ] **Step 4: Run** `bash tests/bash/test_linch.sh` and the other `tests/bash/test_*.sh` — Expected: all `ok`.
- [ ] **Step 5: Commit** `feat: refuse a mistyped subcommand instead of attaching`

### Task 4: Build and hand over

- [ ] **Step 1:** `cargo build --release && cargo test && for t in tests/bash/test_*.sh; do bash "$t" | tail -1; done` — Expected: all pass.
- [ ] **Step 2:** Stop. Ask the user to run `bash scripts/install.sh` from the worktree and try: `linch lsit`, `linch config`, and (optionally) a closed workspace older than 7 days disappearing from the palette.

### Task 5: Explicit `linch attach`

Added 2026-12-01 after the final review (user decisions): attaching becomes its own subcommand; plain `linch` prints usage; only a typed project or session marks a name `manual`. Replaces Task 3's refusal with an unknown-command error.

**Files:**
- Modify: `scripts/linch` (dispatch, `usage`, header comment, `attach` passes `--named`; `typo_of` kept for the suggestion only)
- Modify: `src/main.rs` (`attach --named` flag → `AttachRequest.named`), `src/ipc.rs` or wherever `AttachRequest` lives (`named: bool`, `#[serde(default)]`), `src/workspace.rs` (`attach` name_source rule)
- Modify: `src/list.rs`, `src/browser.rs`, `src/close.rs` (+ their tests, `src/daemon.rs:1317`): user-facing "run linch" → "run linch attach"
- Modify: `README.md` Usage table, `CLAUDE.md` (Layout `scripts/linch`, `src/main.rs`, `src/config.rs` "Manual `linch` runs …" sentence)
- Test: `tests/bash/test_linch.sh`, Rust tests in `src/main.rs`, `src/workspace.rs`

**Interfaces:**
- Produces: `linch attach [project [session]]` (Bash); `linch.exe attach … --named`; `AttachRequest.named: bool`. Rule in `workspace::attach`: `name_source = Manual` iff `!req.from_hook && req.named`, else `Hook` (inside the existing rename branch).

- [ ] **Step 1: Write failing tests**

```bash
# test_linch.sh — existing attach cases switch to `attach`; plus:
t_bare_prints_usage()      # `linch` → usage on stdout, exit 0, stub exe never called
t_attach_named()           # `linch attach myproj mysession` → --project=myproj --session=mysession --named
t_attach_unnamed()         # `linch attach` → attach without --named, --project=<repo name>
t_attach_subcommand_name() # `linch attach list` → --project=list --named
t_unknown_command()        # `linch code` → exit 2, stderr exactly: linch: unknown command "code". To attach it as a project: linch attach code
t_unknown_near_miss()      # `linch lsit` → exit 2, stderr exactly: linch: unknown command "lsit". To attach it as a project: linch attach lsit Did you mean "list"?
t_dashdash_gone()          # `linch -- x` → unknown command "--" error (exit 2)
```

```rust
// main.rs: attach_args(&["--project=p","--cwd=/c","--named"]).into_request(7).named == true; without → false
// workspace.rs
#[test] fn unnamed_manual_attach_leaves_name_open() // named=false, from_hook=false → NameSource::Hook; a later rename_session under NamingMode::Manual renames it
#[test] fn named_manual_attach_is_manual()          // named=true → NameSource::Manual
```

- [ ] **Step 2: Run** `bash tests/bash/test_linch.sh` and `cargo test --lib` — Expected: new cases FAIL.
- [ ] **Step 3: Implement.** Dispatch: `""` → `usage`, exit 0; `attach) shift; attach_cmd "$@"`; `*)` → the error above (append ` Did you mean "<guess>"?` when `typo_of` finds one), exit 2. The Bash `attach` function adds `--named` when its project or session argument is non-empty; the hook's internal call (`attach "" "$name"`) passes a session, so give the hook path no `--named` (it sends `--from-hook`, which already decides `Hook`). Update `usage`, header comment (reserved names: add `attach` and `config`), README, CLAUDE.md, and the "run linch first" messages.
- [ ] **Step 4: Run** `cargo test` and every `tests/bash/test_*.sh` — Expected: PASS.
- [ ] **Step 5: Commit** `feat: attach is an explicit subcommand; plain linch prints usage`
