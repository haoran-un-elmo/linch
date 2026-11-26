# Startup Desktop Cleanup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The daemon's startup `reconcile` removes the empty desktops of closed workspaces, and linch can never remove or rename the first desktop.

**Architecture:** A shared index-0 check in `src/winsys/mod.rs` is called by `remove_desktop`/`rename_desktop` in both `real.rs` and `fake.rs`. `reconcile` (`src/workspace.rs`) gains a cleanup pass over closed workspaces, reusing `remove_if_empty`. A failed removal becomes a warning string that the daemon logs; it never fails the sync.

**Tech Stack:** Rust, `winvd` 0.0.49, cross-compiled to `x86_64-pc-windows-gnu`; tests run through WSL interop.

**Spec:** `docs/superpowers/specs/2026-11-27-startup-desktop-cleanup-design.md`

## Global Constraints

- Work in worktree `/home/haoran/haoran/linch.worktrees/startup-desktop-cleanup`, branch `startup-desktop-cleanup`.
- Never run `cargo test -- --ignored`, `examples/spike.rs`, or `scripts/install.sh`: they touch the real desktops. Use `cargo test` only.
- The guard is by position (index 0), never by name.
- No palette changes. No new work in the 1 s tick beyond what `sync` already does.
- Comments follow the user's rules: say what the code does now, with no change history.

## Review Focus

1. Explorer not ready at logon (`desktops()` fails): nothing is removed and the sync retries. Already covered by the existing test `tick_after_failed_startup_reconcile_*` (Task 2 updates it).
2. `windows_on_desktop` fails for one desktop: that desktop is kept, the others are still removed, the sync succeeds, and the failure is logged. Tests: `reconcile_removal_failure_warns_and_continues`, `tick_logs_reconcile_warnings`.
3. A bad `state.json` record points a closed workspace at the first desktop: it is not removed, a warning is logged, and the sync succeeds. Tests: `reconcile_never_removes_first_desktop`, `start_logs_reconcile_warnings`.
4. A closed workspace's desktop still holds a window: kept. Test: `reconcile_keeps_closed_desktop_with_a_window`.
5. A daemon restart while terminals are alive: live workspaces and their desktops are untouched. Test: `reconcile_leaves_live_workspace_desktop`.

---

### Task 1: First-desktop guard

**Files:**
- Modify: `src/winsys/mod.rs` (helper; trait docs for `rename_desktop`/`remove_desktop`)
- Modify: `src/winsys/real.rs:191-209` (`rename_desktop`, `remove_desktop`)
- Modify: `src/winsys/fake.rs:186-230` (`rename_desktop`, `remove_desktop`) and its tests

**Interfaces:**
- Produces: `pub(crate) fn refuse_first_desktop(index: usize) -> anyhow::Result<()>` in `src/winsys/mod.rs`. It returns `Err` with the message `refusing to change the first desktop` when `index == 0`, else `Ok(())`. `rename_desktop` and `remove_desktop` on both `RealWinSys` and `FakeWinSys` return that error for the desktop at index 0, before changing anything.

- [ ] **Step 1: Write the failing test** in `src/winsys/fake.rs` tests

```rust
#[test]
fn first_desktop_cannot_be_removed_or_renamed() {
    let f = FakeWinSys::new();
    let a = f.add_desktop("Desktop 1");
    f.add_desktop("b");
    f.add_window(1, "X", &a);
    let e = f.remove_desktop(&a).unwrap_err();
    assert!(format!("{e:#}").contains("first desktop"), "{e:#}");
    assert!(f.rename_desktop(&a, "x").is_err());
    assert_eq!(f.desktop_count(), 2);
    assert_eq!(f.desktop_name_of(&a).as_deref(), Some("Desktop 1"));
    assert_eq!(f.desktop_of_window(1), Some(a));
}
```

Also trim `remove_desktop_moves_windows_to_neighbour`: delete its final block (from `// First desktop falls back to the next one.` to the end), because removing the first desktop is now refused.

- [ ] **Step 2: Run it and confirm it fails**

Run: `cargo test --lib first_desktop_cannot_be_removed_or_renamed`
Expected: FAIL (`remove_desktop` returns `Ok`).

- [ ] **Step 3: Implement**

- Add `refuse_first_desktop` to `src/winsys/mod.rs`.
- `fake.rs`: call it with the index from `index_of` in both methods. In `remove_desktop` the fallback becomes `i - 1`. Update the doc comment: windows and the current marker move to the previous desktop.
- `real.rs`: `rename_desktop` reads `desktop(guid)?.get_index()` and checks it before `set_name`. `remove_desktop` checks its existing `index`, and the fallback becomes `index - 1`. Update the doc comment.
- Trait docs in `mod.rs`: say both methods fail for the first desktop. Say `remove_desktop` moves remaining windows to the previous desktop, replacing "The implementation picks the fallback desktop".
- `real.rs` `create_desktop`'s rollback removes a newly appended desktop, which is never index 0. No change needed.

- [ ] **Step 4: Run all tests**

Run: `cargo test`
Expected: all pass. A trial run before planning showed only `remove_desktop_moves_windows_to_neighbour` relied on removing the first desktop.

- [ ] **Step 5: Commit**

```bash
git add src/winsys
git commit -m "feat: never remove or rename the first desktop"
```

---

### Task 2: Startup cleanup of empty closed-workspace desktops

**Files:**
- Modify: `src/workspace.rs:51-62` (`reconcile` and its doc), tests around `:540-592`
- Modify: `src/daemon.rs:64-75` (`sync`), `:84-96` (`handle`), `:410-425` (`Worker::start`), `:505-527` (`tick`), tests around `:1228-1290`
- Modify: `CLAUDE.md` (the `src/daemon.rs` bullet under Layout)

**Interfaces:**
- Consumes: Task 1's guard. Removing a desktop at index 0 returns `Err`.
- Produces:
  - `pub fn reconcile(state: &mut State, ws: &impl WinSys) -> Result<Vec<String>>`. It is `Err` only when `ws.desktops()` fails. `Ok` holds one warning per closed workspace whose desktop could not be checked or removed, formatted `kept desktop of closed workspace {name:?}: {err:#}`.
  - `fn sync<W: WinSys>(state: &mut State, ws: &W, synced: &mut bool, warn: &mut dyn FnMut(String)) -> Result<Vec<String>>` (closed ids, as today). It passes `reconcile`'s warnings to `warn`.

- [ ] **Step 1: Write the failing tests** in `src/workspace.rs` tests (use the module's `setup()`/`req()`/`attach`)

- Rename `reconcile_closes_dead_terminal_but_keeps_desktop` to `reconcile_closes_dead_terminal_and_removes_its_empty_desktop`. Assert status `Closed`, `terminal_hwnd == None`, `desktop_guid == None`, `f.desktop_name_of(&old_guid) == None`, and returned warnings empty.
- `reconcile_keeps_closed_desktop_with_a_window`: remove terminal 100, `f.add_window(200, "Notepad", &desk)`, reconcile. Assert `desktop_guid == Some(desk)` and the desktop still exists.
- `reconcile_removes_empty_desktop_of_already_closed_workspace`: set the record to `Status::Closed` with `terminal_hwnd = None`, leaving its desktop empty, then reconcile. Assert the desktop is gone and `desktop_guid == None`.
- `reconcile_leaves_live_workspace_desktop`: terminal still open, then reconcile. Assert `Live`, the desktop exists, and `desktop_guid` is unchanged.
- `reconcile_removal_failure_warns_and_continues`: two workspaces (`req(100, "xyz", "a")`, `req(101, "abc", "b")`), both terminals removed, `f.fail_lookup(Some(&desk_a))`. Assert `Ok(warnings)` with `warnings.len() == 1` and `warnings[0].contains("xyz: a")`. Assert `desk_a` is kept with its guid, and `desk_b` is removed with its guid `None`. Both are `Closed`.
- `reconcile_never_removes_first_desktop`: a closed record whose `desktop_guid` is the first desktop, with no windows on that desktop (move or remove any windows `setup()` put there). Assert `Ok` with one warning containing `first desktop`, the first desktop still exists, and the record's `desktop_guid` is unchanged.

In `src/daemon.rs` tests:
- Rename `tick_after_failed_startup_reconcile_keeps_desktops` to `tick_after_failed_startup_reconcile_cleans_up_once_synced`. Keep the first part (while `desktops()` fails: `Live`, desktop present). After recovery, assert `Closed`, `w.ws.desktop_name_of(&desk) == None`, and `desktop_guid == None`.
- Rename `requests_after_failed_startup_reconcile_keep_desktops` to `requests_after_failed_startup_reconcile_sync_first`. Per request, assert `desk` is gone. Non-restores leave the workspace `Closed` with `desktop_guid == None`. Restores (`Activate`, `Go`) leave it `Live` with `desktop_guid` `Some` and `!= Some(desk)`.
- `tick_logs_reconcile_warnings`: `rebooted()`, then `w.ws.fail_lookup(Some(&desk))`, `w.ws.fail_desktops(false)`, `w.tick()`. Assert `w.synced`, the workspace is `Closed`, `desk` still exists, and the log file contains `kept desktop of closed workspace`.
- `start_logs_reconcile_warnings`: save a state whose closed workspace's `desktop_guid` is the first fake desktop (empty), then `Worker::start`. Assert `w.synced`, the first desktop still exists, and the log contains `first desktop`.

- [ ] **Step 2: Run them and confirm they fail**

Run: `cargo test --lib reconcile_ ; cargo test --lib startup_reconcile ; cargo test --lib logs_reconcile_warnings`
Expected: compile errors or FAILs on the new assertions.

- [ ] **Step 3: Implement**

- `reconcile`: keep the current marking and `forget_vanished`. Then, for each `Closed` workspace, call the existing `remove_if_empty(w, ws, &desktops)` and turn its `Err` into a warning (`kept desktop of closed workspace …`). The `desktops` list was read before `forget_vanished`. `remove_if_empty` skips guids not in it, and `forget_vanished` has already cleared those, so the stale list is safe. Rewrite the doc comment: dead terminals become `Closed`, vanished desktops and windows are forgotten, and closed workspaces' empty desktops are removed. Removal failures are returned as warnings and never fail the call.
- `sync`: add the `warn` parameter, and pass each `reconcile` warning to it. Rewrite its doc comment: until a `reconcile` succeeds only `reconcile` runs, because it is the step that waits for Explorer to be ready.
- `handle`: pass its `warn` through to `sync`.
- `tick`: collect warnings into a `Vec` inside the closure, then log each as `watcher: {w}`.
- `Worker::start`: on `Ok(warnings)`, log each as `startup reconcile: {w}`.
- `CLAUDE.md`, `src/daemon.rs` bullet: replace "it retries `reconcile` instead, which never removes desktops" with: it retries `reconcile` instead, which also removes the empty desktops of closed workspaces (never the first desktop).
- Run `cargo test`. Update any other test that asserts startup keeps an empty closed-workspace desktop to the new behaviour, and name each one in your report.

- [ ] **Step 4: Run all tests**

Run: `cargo test`
Expected: all pass. Also `cargo build --release`: builds with no warnings.

- [ ] **Step 5: Commit**

```bash
git add src/workspace.rs src/daemon.rs CLAUDE.md
git commit -m "feat: remove empty closed-workspace desktops at startup"
```
