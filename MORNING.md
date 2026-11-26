# linch: morning handoff (2026-11-26)

All 4 stages are built, reviewed and installed. The screen was locked all night, so nothing visible has been tested by a human yet. That's your job this morning.

- Code: `/home/haoran/haoran/linch.worktrees/stage-1` (worktree). Branches are stacked: `stage-1` → `stage-2` → `stage-3` → `stage-4` → `palette-focus-toast` → `link-handler`. `master` only has the docs. Nothing is merged or pushed.
- Installed: `%LOCALAPPDATA%\linch\bin\linch.exe` + `linchd.exe` (daemon running, Win+Alt+Space registered, Run key set), `~/.local/bin/linch`.
- Not installed: the Claude Code hook. Your `~/.claude/settings.json` is untouched.
- Logs: `%LOCALAPPDATA%\linch\daemon.log`, plus hook runs in `$XDG_RUNTIME_DIR/linch/hook.log`.

## Since this morning (2026-11-26)

- **Switching animation:** linch's own switches use Windows' plain `SwitchDesktop`, which doesn't animate. You confirmed this. Ctrl+Win+arrows still slide, and only Windows' Animation-effects setting changes that.
- **Fixed: palette bounced back from CF/Documents.**
  - Cause: the palette hid itself before switching, so Windows re-focused the terminal on the old desktop and followed it back.
  - Now the palette stays invisible but focused through the switch, focuses something on the new desktop, and only then hides. You confirmed it works.
- **Added: a toast with the desktop name.** It fades after about 3 s and appears after palette, `linch go`, attach and restore switches. Ghosting is turned off so a long restore doesn't show a frozen box.
- Branch `palette-focus-toast` (on top of `stage-4`), reviewed and approved, installed.
- **Added: link handler.** Links open in the current workspace's Chrome window (or a new one on that desktop), and in plain Chrome on other desktops. This covers both Ctrl+click in Windows Terminal (linch is registered as the Windows default browser, shown as "Linch Browser Passthrough") and `$BROWSER` inside WSL (`~/.local/bin/linch-open`). If the daemon can't be reached, the link falls back to Chrome. Turn on with `linch install-browser`, undo with `linch install-browser --remove`. Branch `link-handler` (on top of `palette-focus-toast`), reviewed, installed, and enabled by you.

## Test in this order (stop at the first thing that's wrong)

1. **Doctor.** `linch doctor`. Every line should be ok except the hook line ("not installed").
2. **Stage 1: terminal → desktop.** Open a new terminal, `cd` to a repo, run `linch`.
   - Expect a new desktop named after the repo, with the terminal moved there.
   - Run `linch` again: no second desktop. Run `linch x y`: renamed to `x: y`.
   - Run `linch list`.
   - Close that terminal. Its desktop should disappear within about 1 s and `linch list` should show it under `closed`.
3. **Stage 2: palette.** Press Win+Alt+Space on a desktop that is not the first one.
   - Does the box appear on that desktop? (Not verified overnight.)
   - Type to filter. Up/Down, then Enter: you should land on the right desktop with the terminal focused.
   - Esc and clicking elsewhere hide it.
   - Pick CF from the palette: it should just switch there.
4. **Stage 3: Claude hook.** Run `linch install-hook` (it makes a backup first).
   - New terminal → `cd` repo → `claude`. Expect a desktop named `<repo>: <session-name>`.
   - `/rename foo`, then send a prompt. The desktop should become `<repo>: foo`.
   - `/clear`, `/rename bar`, then send a prompt. The desktop should become `<repo>: bar` (unverified path).
   - To undo: `linch install-hook --remove`. Already-open Claude sessions pick up the change only after a restart.
5. **Stage 4: browser, close, restore.**
   - In a workspace terminal: `linch browser https://example.com`. Chrome should open on that desktop.
   - Run it again with another URL: does it open as a tab in the same window? (See question 1.)
   - `linch close`: Chrome closes, the desktop goes away, and the terminal stays. Your next Claude prompt there should NOT re-adopt it.
   - Win+Alt+Space → choose the closed workspace. It should restore: a new terminal in the repo folder plus Chrome on the saved URLs, on the right desktop.
   - Reboot, then do the same from the palette.

## Questions for you (one at a time is fine)

1. **Repeat `linch browser`.** linchd can't always bring Chrome to the front (Windows only lets the foreground app do that). When it can't, linch opens a new Chrome window, and the old one stops being tracked. If you see extra Chrome windows, there are two fixes:
   - (a) The `linch` command hands its foreground permission to linchd. Small change; I'd pick this.
   - (b) `close` sweeps every Chrome window on the workspace's desktop.
2. **Which terminal counts.** `linch close` and `linch browser` act on the focused window. If Claude runs them while you're in another terminal, they hit the wrong workspace. Should linch match on `$WT_SESSION` instead?
3. **Vague `close` query.** `linch close <query>` closes the most recent match. Should it refuse when the query matches more than one workspace?

## Decisions I made for you (rework anything you disagree with)

- **Palette:** raw Win32 instead of egui. It's more reliable unattended, but plainer to look at.
- **Session names:** read from `~/.claude/sessions/<pid>.json` (undocumented). linch does not call `session-id.sh`, because that prints a systemMessage. A rename syncs through an async prompt hook, at most one prompt late.
- **Hook guards:** the hook only fires for interactive sessions inside Windows Terminal (`$WT_SESSION` set). It finds its own session file by walking up the process tree.
- **Hook not installed for you:** your opt-in is one command.
- **`linch go`:** added in Stage 2. Choosing a closed workspace always restores it, reusing its desktop.
- **Startup safety:** at startup, desktops are kept until Windows' desktop service answers. This protects workspace desktops after a reboot.
- **Daemon structure:** one worker thread owns all desktop calls (prevents a leak and a freeze). Commands time out after 10 s, or 45 s for restore, go, close and browser.
- **Chrome:** default profile, recognised by `chrome.exe` process (not window class, which Slack, VS Code and Claude share). URLs must start with a letter or digit, so `-` and `/` switch injection is blocked.
- **`close --all`:** always detaches the terminal, even if Windows Terminal's "close?" prompt is cancelled.
- **`linch list`:** columns pad consistently, which differs by one column from the spec's example.
- **Kept on purpose:** the `tempfile` and `test-support` dev setup, empty desktop names tolerated, and an "attach rejects blank project" rule.

The full per-task ledgers with every ruling and deferred minor are in `.superpowers/sdd/*/progress.md` (git-ignored). The per-task reports are beside them.
