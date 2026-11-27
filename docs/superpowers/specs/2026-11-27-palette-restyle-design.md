# Palette and toast restyle — design

Date: 2026-11-27. Size: project.

## Intent

The palette and the "switched to" toast work but look like a debug UI. Restyle
them as one design that also carries the workspace colours (branch
`workspace-colours`, owned by another session), so the user can tell
workspaces apart at a glance and see what Right Arrow will act on.

Picked on the design canvas (private to the user):
https://claude.ai/artifact/Xp3DH554c4TQA3Gd8HbPkm — artboards "List A",
"Menu C", "Rename D", "Toast A". The canvas is the visual reference; this doc
is the contract.

## Goals

- Dark, Windows 11 flyout look on **true black** (`#000000`).
- Workspace colour as a **12 px rounded square** per workspace row: filled for
  live, hollow (2 px outline) for closed. Plain desktops have no square.
- Window rows hang off their workspace with **thin tree lines** in a faded
  workspace colour.
- The window focused before the hotkey shows its app label with an asterisk
  (`Chrome*`) in the workspace's text colour: a marker that does not rely on
  colour alone.
- Right Arrow opens a **side panel that slides in from the right over the
  list** (Menu C). The list stays visible; while the panel is open its rows
  lay out at the narrower width, titles cut with an ellipsis so the
  right-aligned app labels stay visible. Left Arrow / cancel slides it away.
- Rename happens **in that panel** (Rename D).
- Toast: square, "Switched to", name, and the workspace's path (Toast A).
- A key-hint footer in every mode.
- All text meets 4.5:1 contrast.

## Non-goals

- Light mode (palette and toast stay dark; if ever added: off-white, never
  `#FFFFFF`).
- Computing or storing workspace colours: `workspace-colours` supplies
  `Entry.color` and `colour::on_desktop`.
- Fades, blur, translucency, shadows (GDI cannot draw them).
- New actions in the panel beyond today's two (Open in new workspace, Rename).
- Changing palette behaviour other than what the panel layout needs.

## Anti-goals

- The panel or rename field taking focus away from the palette window (it
  hides on `WA_INACTIVE`).
- Animation that delays input: keys typed during a slide apply at once.
- Colour as the only signal for anything (focused window, closed state).

## Approaches

Options came from the design canvas (three per mode). Chosen by the user:
List A (with List C's squares and tree lines), Menu C, Rename D, Toast A plus
Toast C's path line, true black.

Panel placement: (A) window grows right and the panel slides out past the
edge; (B, chosen) panel slides over the right of the list inside the fixed
640 px window, list re-laid out narrower so labels stay visible.

## Design

### Tokens (dark, 96 DPI; scale per monitor as today)

| Token | Value | Use |
|---|---|---|
| background | `#000000` | window, toast |
| border | `#3A3A3A` | 1 px window/toast border, kbd outlines |
| field | `#171717` | search box, rename field |
| selection | `#262626` | selected row / menu item fill (4 px radius) |
| panel | `#0D0D0D` | side panel fill |
| divider | `#2A2A2A` | footer top line, panel header line |
| panel edge | `#2E2E2E` | panel left border |
| text | `#F2F2F2` | titles |
| text 2 | `#B0B0B0` | paths on selected row, labels |
| text 3 | `#A8A8A8` / `#9D9D9D` | paths, tags, hints |
| text 4 | `#8F8F8F` | group titles, app labels, closed details |
| closed title | `#9D9D9D` | closed workspace title |

Fonts: Segoe UI Variable Text (installed: `SegUIVar.ttf`), falling back to
Segoe UI if GDI cannot create it. Search 16 px; workspace title 14 px
(semibold when current); detail 12 px; window row title 13 px (semibold when
it is the focused window); group title 12 px semibold; footer 12 px.

### Window

- 640 px wide; no `WS_BORDER`: a 1 px `border` drawn by DWM
  (`DWMWA_BORDER_COLOR`) and Windows 11 rounded corners
  (`DWMWA_WINDOW_CORNER_PREFERENCE` = round). Older builds: square corners.
- Padding 8 px; search box 40 px high, `field` fill, 4 px radius, magnifier
  glyph, cue banner "Search workspaces and windows" (`EM_SETCUEBANNER`), a
  2 px underline in the **accent** (below).
- Footer 32 px with a `divider` top line and kbd-outlined hints:
  - list: `↑↓ Select`, `Enter Open`, `→ Actions`, `Esc Close`
  - panel menu: `Enter Run`, `← Back`, `Esc Close`
  - panel rename: `Enter Save`, `← Back (at start)`, `Esc Close`

### Accent and colour text

- **Accent** = the current desktop's workspace colour (`Entry.color` of the
  `current` entry); on a plain desktop, the Windows accent
  (`DwmGetColorizationColor`).
- **Colour text**: a workspace colour used as text is lightened toward white
  in 5 % steps until it reaches 4.5:1 against the row's fill (measured: on
  black, navy `#3355B5` → `#5C77C4`; 16 of 20 pool colours need nothing).
  Squares, outlines and underlines keep the pure colour.
- **Faded**: workspace colour blended 45 % over the background (tree lines).

### Rows

| Row | Height | Content |
|---|---|---|
| Group title | 28 | "Desktops" / "Workspaces" / "Closed", text 4 semibold |
| Plain desktop | 44 | title, detail "Desktop"; no square |
| Live workspace | 44 | filled square; title (semibold if current); detail = cwd with `/home/<user>` shown as `~`; right tag "Current" for the current one, else "PR #n" if any |
| Window | 32 | tree lines; title; right-aligned app label; focused: title semibold, label `<App>*` in colour text |
| Closed workspace | 44 | hollow square; closed title colour; right tag "Restore" |

- Square: 12 × 12, 3 px radius, at x 10 in the row, vertically centred.
  `Entry.color` `None` → no square (also before `workspace-colours` lands).
- Tree: a 1 px vertical line at the square's centre (x 16) through each window
  row (the last one stops at the middle) and an 8 px horizontal tick at the
  row's middle. Colour: faded workspace colour, else `divider`.
- Window titles drop a trailing ` - <App Name>`; the app label is a friendly
  name: `chrome` → Chrome, `WindowsTerminal` → Terminal, `Code` → VS Code,
  `slack` → Slack, else the exe stem as is. `WindowHit` carries title and app
  separately so the row can draw them apart (the search label stays
  `title  ·  app`).
- Selected row: `selection` fill, 4 px radius, inset 4 px from the window
  edge. Long titles end in an ellipsis before the right-side label.

### Side panel (Right Arrow)

- 258 px wide, full list height, `panel` fill, 1 px `panel edge` on its left,
  drawn over the right of the list. The list re-lays out to `640 − 258` while
  the panel is open (titles shorter, labels still right-aligned).
- Slides in from the right over 150 ms (ease-out, ~16 ms frames via
  `SetTimer`) and back out on Left Arrow / cancel / after Save. When Windows
  "Animation effects" is off (`SPI_GETCLIENTAREAANIMATION`), it appears and
  disappears at once. Input during a slide acts immediately.
- The list's selection stays on the target row (selection fill); the panel
  has its own selection.
- **Window target:** header "<App> window" (text 3), the title (14 px
  semibold, ellipsis), a `divider` line; items: `Open in new workspace` with
  a small new-desktop glyph.
- **Workspace target → Rename D:** header "Rename workspace", label
  "Workspace name" (12 px semibold, text 2), a field 36 px high (`field` fill,
  2 px accent underline, its own EDIT control inside the panel, prefilled and
  all selected), and "Also renames the desktop." (text 4). The search box
  shows dimmed while the panel is open. Enter saves; Left at caret 0 or Esc
  as today.
- Plain desktop rows: Right does nothing (as today).

### Toast

- 320 × 82, `background`, 1 px `border`, rounded corners as the palette.
- 14 px square in the workspace colour at the left (none for a plain
  desktop); "Switched to" 12 px text 3; name 18 px semibold; the workspace's
  path (`~` form) 12 px text 3. Plain desktops show no path line.
- `toast::notify` takes the name, the colour and the path line.

## Constraints

- GDI only: fills, 1 px lines, `RoundRect`, text, DWM corner/border
  attributes, timer-driven redraw. Everything here is within that.
- Palette and toast keep their thread and focus rules: Win32 never inside
  `with(...)`; the palette stays foreground in every mode.
- `workspace-colours` (other session) adds `Entry.color: Option<u32>` (dark
  `0xRRGGBB`, `Some` for live/closed workspace rows) and
  `colour::on_desktop(state, guid)`. They will not touch `draw.rs`/`toast.rs`.
- Per-monitor DPI scaling as today.

## Left to the builder

- Exact glyphs (magnifier, new-desktop icon): Segoe Fluent Icons /
  Segoe MDL2 Assets if present, else simple GDI strokes.
- Whether the slide offsets a back buffer or repaints the panel each frame.
- How the panel's EDIT control is hosted and coloured.

## Settled after review (controller's calls)

- **Height:** the window still fits its rows; while the panel is open the list
  area is at least the panel's own height (Rename D ≈ 170 px), so the window
  may grow downward and shrinks back when the panel closes. The footer sits
  below the list area and is not part of it.
- **No actions:** Right on a row whose menu is empty (plain desktop, the
  current workspace's own terminal) does nothing; the footer omits
  `→ Actions` while such a row is selected.
- **Focus:** while the panel is open the search box is read-only and dimmed;
  keyboard focus moves to the panel (its EDIT for rename, else the palette
  window handles keys for the menu). Both are children of the palette window,
  so it stays foreground. Left-at-caret-0 and "no refilter on change" apply to
  the panel EDIT.
- **Toast data:** resolved in the daemon worker when it calls
  `toast::notify`: the workspace on the switched-to desktop gives the colour
  (`Entry.color` rule / `colour::on_desktop` once merged) and its cwd (`~`
  form). No workspace on that desktop = plain desktop: no square, no path.
  `Response` is unchanged. These daemon lines belong to this branch.
- **App and title:** the app is `WindowInfo.app` (exe stem, already
  collected). A trailing ` - <long name>` is stripped only when it matches the
  app's long name: Chrome "Google Chrome", VS Code "Visual Studio Code",
  Slack "Slack"; otherwise the title is kept whole.
- **Contrast:** the 4.5:1 rule is for text. Squares, outlines and the
  underline are non-text (3:1); every pool colour passes 3:1 on black
  (lowest: navy 3.1).
- **Scrolling:** the list stays an owner-drawn listbox; its scrollbar keeps
  the `DarkMode_Explorer` theme. The footer is outside the listbox.

## Sequencing

If `workspace-colours` has not merged when the build starts, the restyle adds
the same `Entry.color: Option<u32>` field (`#[serde(default)]`, always `None`
here) and draws no squares until that branch fills it; the later merge keeps
one copy of the field. The toast takes its colour as `Option<u32>` the same
way.
