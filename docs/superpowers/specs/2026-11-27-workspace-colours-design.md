# Workspace colours — design

Date: 2026-11-27. Size: project.

## Intent

Each workspace gets its own colour, so the user can tell workspaces apart at a
glance: in the palette, on the Windows taskbar and window borders, and in
Claude Code's prompt bar. The user usually has 5–10 live workspaces, up to
12–15 at worst, so the pool must hold about 20 distinct colours.

## Goals

- A pool of 20 colours. Each belongs to one of Claude Code's 8 `/color`
  families (red, blue, green, yellow, purple, orange, pink, cyan) and has a
  dark-mode and a light-mode value.
- Every workspace has one colour for life: kept through close and restore,
  stored in `state.json`.
- Palette and "switched to" toast: a colour band per workspace. Drawn by the
  palette/toast restyle (separate work); this branch supplies the colour data.
- Windows: the accent colour follows the current desktop. On a workspace
  desktop it is that workspace's colour; elsewhere it is the user's own accent.
- Claude Code: on session start, the hook shows the user which `/color` to
  type. `linch color` prints a workspace's colour for a status line script.
- A `marking` setting in the existing `config.json` picks the Windows
  marking: `accent` (default), `wallpaper` or `none`.

## Non-goals

- Setting Claude Code's `/color` automatically: there is no documented way
  (no settings key, flag, env var or hook field, checked 2026-11-27).
- Editing the user's status line script.
- Emoji or other colour markers in desktop names.
- Colour per project. Colour belongs to the workspace for now.
- Windows Terminal background tint (OSC 11). Future work.
- A light theme for the palette or toast; they stay dark.
- Recolouring a workspace, or a UI to choose colours.

## Anti-goals

- Losing the user's own accent colour, e.g. a crash leaving a workspace colour
  saved as "the user's accent".
- Visibly wrong colour for long after a desktop switch.
- Any colour work blocking or failing a request or the tick. Colour failures
  are logged, never returned as errors.

## Constraints (verified on this machine 2026-11-27)

- Wallpaper is locked by IT (ManageEngine UEMS,
  `HKCU\...\Policies\ActiveDesktop\NoChangingWallPaper = 1`).
  `winvd::Desktop::set_wallpaper` returns `Ok` and reads back, but nothing
  shows. Wallpaper mode therefore cannot be verified here.
- Accent colour: uxtheme `GetUserColorPreference` (exported by name) and
  `SetUserColorPreference` (ordinal 122 only), both on a struct
  `{ start: COLORREF, accent: COLORREF }`, second argument a BOOL
  (force reload / force commit). Set takes 15–30 ms and updates the taskbar
  and window borders at once. Windows derives its own start colour when given
  a linch accent; restoring the user's exact pair round-trips.
- Chrome follows the accent once its "use device colours" setting is on (a
  user setting, not linch's job).
- The user's own accent today: start `74633B`, accent `847545`.
- winvd COM objects are per-thread: all accent and desktop work runs on the
  daemon's worker thread (it owns `WinSys`).
- The daemon only knows about desktop switches it makes. Manual switches
  (Win+Ctrl+arrow, Task View) are seen by polling.
- Claude Code: `/color` accepts only the 8 family names and lasts for the
  session. Hook JSON output `systemMessage` is documented as shown to the
  user; whether it shows for `SessionStart` in the interactive UI is
  unconfirmed. The status line command receives `session_id` on stdin.

## Approaches

Detecting every desktop switch (needed so the accent follows manual switches):

1. winvd event listener on its own thread, forwarding "desktop changed" to the
   worker. Instant, but one more thread with its own COM setup.
2. **Chosen by the user:** compare the current desktop in the existing 1 s
   tick. Tiny change; up to 1 s of the old colour after a manual switch.
3. Only switches linch makes. Rejected: manual switches keep the wrong colour.

Supporting more than 8 colours with Claude's 8 families: shades within a
family (chosen), two-colour pairs, colour plus a letter, or clash avoidance
alone. Chosen: shades plus clash avoidance, so up to 8 live workspaces get 8
families and the prompt bar alone tells them apart.

## Design

### Colour pool (`src/colour.rs`, new)

20 entries: `{ name, family, dark: 0xRRGGBB, light: 0xRRGGBB }`. Starting
values below; the builder may tune them after seeing them on screen.

| Family | Name     | Dark      | Light     |
|--------|----------|-----------|-----------|
| red    | red      | `E5534B`  | `C62828`  |
| red    | maroon   | `A8323A`  | `8B1E24`  |
| orange | orange   | `F0883E`  | `D9631E`  |
| orange | rust     | `C2571A`  | `A8460F`  |
| yellow | gold     | `E3B341`  | `B88A00`  |
| yellow | olive    | `A89A2E`  | `7F7417`  |
| green  | green    | `3FB950`  | `2E8B3A`  |
| green  | forest   | `2D7D46`  | `1F6131`  |
| green  | lime     | `8CC63F`  | `5E8F1F`  |
| cyan   | cyan     | `39C5CF`  | `0E8A94`  |
| cyan   | teal     | `1C8A9C`  | `136B78`  |
| cyan   | aqua     | `5FD3BC`  | `1F9E86`  |
| blue   | blue     | `4C8DF6`  | `1F5FD1`  |
| blue   | navy     | `3355B5`  | `23408F`  |
| blue   | sky      | `79B8FF`  | `3A7FC4`  |
| purple | purple   | `A371F7`  | `7A3FD1`  |
| purple | violet   | `7B5CD6`  | `5B3FB0`  |
| purple | lavender | `C3A6FF`  | `8C6AD9`  |
| pink   | pink     | `F778BA`  | `D6337F`  |
| pink   | magenta  | `D2399A`  | `A8217A`  |

### Assignment

- `Workspace` gains `color: Option<String>`, the pool entry's name
  (`#[serde(default)]`). An unknown name (pool changed) counts as no colour.
- A workspace without a colour gets one when it is created (attach, or a new
  workspace from the palette), and at
  daemon start for every workspace still lacking one (live first, then closed,
  most recently active first).
- Choice: among the colours least used by **live** workspaces, the one whose
  family is least used by live workspaces. Ties are broken by a hash of the
  workspace id (stable, looks random). So up to 8 live workspaces get 8
  families, and up to 20 get 20 distinct colours. Closed workspaces keep their colour and are ignored
  when choosing, so a restored workspace may share a colour with a live one.
- Past 20 live workspaces colours repeat; nothing fails.

### Palette and toast

- `Entry` gains `color: Option<u32>` (dark value): set for live and closed
  workspace entries; `None` for unmanaged desktops, window rows and menu rows.
- `colour::on_desktop(state, guid)` gives the toast its colour.
- Drawing (band width, dimming closed rows, window-row shading) belongs to the
  palette/toast restyle, designed with the user separately. This branch does
  not edit `draw.rs` or `toast.rs`.

### Windows accent

- `WinSys` gains: read and set the accent (`{start, accent}` pair), and
  whether the system uses light mode
  (`HKCU\...\Themes\Personalize\SystemUsesLightTheme`; the taskbar follows
  the system mode). `real.rs` uses the uxtheme calls above; `fake.rs` records
  them.
- `State` gains `own_accent: Option<{start, accent}>`, the user's accent,
  and `set_accent: Option<{start, accent}>`, the last pair linch set (as read
  back after setting, since Windows may adjust the start colour).
- Picking up the user's accent (design call, from the "never lose the user's
  accent" anti-goal): before each set, and at daemon start, read the current
  accent. If it differs from `set_accent`, the user (or Windows) changed it:
  save it as `own_accent`. So a change made in Settings while linch runs
  sticks, and a crash leaves `set_accent` pointing at the linch colour so it
  is never mistaken for the user's. Matching against the pool is not used,
  so tuning the pool's hex values is safe.
- Windows' "pick accent from background" (`AutoColorization`) racing linch is
  out of scope; it is off on this machine.
- The worker keeps `applied: Option<(desktop guid, light mode)>`. After every
  handled request and on every tick it reads the current desktop and mode; if
  either changed, it sets the accent: the workspace's colour (light or dark
  value per mode) if a workspace with a colour owns that desktop, else
  `own_accent`. For a linch colour the start colour is derived by Windows (pass
  the accent for both, or a darker shade; builder's call).
- On `Shutdown`, restore `own_accent`. At start with `marking` not `accent`,
  restore `own_accent` if `set_accent` is still on screen (on the first tick).
- If `own_accent` is unknown, never set the accent (nothing to restore to).

### Config (existing `src/config.rs`)

- `Config` gains `marking: "accent" | "wallpaper" | "none"`
  (`#[serde(default)]`, default `accent`), beside the existing `naming`.
  `linch config marking <mode>` sets it, like `linch config naming <mode>`.
- Read through the existing `config::load_checked`, per request and per tick,
  so a change applies without restarting the daemon. Switching away from
  `accent` restores `own_accent`.
- `wallpaper`: when a workspace's desktop is created or its colour assigned,
  write `%LOCALAPPDATA%\linch\wallpapers\<name>-<dark|light>.bmp` (solid
  colour, small) and `set_wallpaper` on that desktop, using the mode at that
  moment. The accent is left alone. Unverified on this machine (wallpaper
  locked); covered by fake-`WinSys` tests only.
- `none`: no Windows marking. Palette, toast and Claude parts still apply.

### Claude Code

- Attach responses carry the workspace's colour family. The `session-start`
  hook prints `{"systemMessage": "linch: /color <family>"}` on stdout after a
  successful attach. Verify on this build that it shows at session start; if
  not, fall back to the hook log and `linch color` only, and say so.
- `linch color [--session <claude session id>]` prints
  `<#RRGGBB> <family> <name>` (dark value) for the workspace of that Claude
  session, else the workspace on the current desktop; nothing and exit 1 if
  none. For status line scripts; it reads `session_id` from their stdin JSON.
- `linch list` shows each workspace's colour name.

## Left to the builder

- Exact hex values (tune on screen).
- New IPC request shape for `linch color`.
- Start colour passed for linch accents.
- Where the accent-apply step sits in the worker.

## Docs

- `CLAUDE.md`: the verified accent and wallpaper facts above; `marking` and
  `linch color` in Build/Layout.

## Future

- Windows Terminal background tint (OSC 11), as its own setting, off by
  default.
- Colour per project.
- A winvd event listener if the 1 s lag proves annoying.
