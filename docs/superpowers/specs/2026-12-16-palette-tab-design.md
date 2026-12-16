# Palette Tab: current ↔ most recent — design

## Intent

In the palette, one key should move the selection between the workspace the
user is on and the one they were on before, without switching. Enter then
switches as usual. linch is judged by key count (keystroke-first rule).

## Behaviour (approved 2026-12-16)

- Main list only. Tab moves the selection to the row marked `previous` (the
  previous desktop's row: a live workspace or a plain desktop, never a closed
  workspace). If the selection is already on it, Tab moves to the row marked
  `current`.
- On any other row, Tab goes to the `previous` row.
- A target filtered out by the query: Tab goes to the other one if listed,
  else does nothing. The query is untouched.
- Shift+Tab behaves as Tab.
- The list scrolls to keep the selection in view (as Up/Down).
- Ignored while a side panel is open (menu, Rename, `Move to`).

## Non-goals

- Switching desktops on Tab (Enter does that).
- A footer hint for Tab (Claude's call: the footer is already full; easy to add later).

## Approaches

One sensible way: a pure helper `tab_target(rows, selected) -> Option<usize>`
in `src/palette/mod.rs` over the existing `Entry.current`/`Entry.previous`
flags, called from the search box's key handling in `src/palette/win32.rs`
beside Up/Down, which also swallows the Tab `WM_CHAR` so the EDIT does not
beep. A global accelerator or a separate mode would add machinery for one key.

## Left to the builder

- Reusing the existing select-and-scroll path used by Up/Down.
- Where exactly Tab is intercepted (`WM_KEYDOWN` VK_TAB and `WM_CHAR` 0x09 in
  the search box's subclass proc).
