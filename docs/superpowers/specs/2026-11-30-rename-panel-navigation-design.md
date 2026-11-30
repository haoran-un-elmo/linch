# Rename panel navigation

## Why

The palette is meant to be driven by keyboard. In the Rename panel the name
field holds the focus, so Left/Right move the caret and there is no reliable
key back to the list (Left leaves only with a bare caret at position 0, and
the name starts all selected). Esc hides the whole palette.

## Goals

- Every step of the Rename panel reachable and leavable by keyboard.
- Esc cancels the current step: on the list it hides the palette; in the side
  panel (actions menu or rename) it closes the panel and returns to the list.
- A clickable Rename button for mouse users.

## Non-goals

- New panel actions, or changes to List mode keys.
- Tab-key focus cycling.

## Anti-goals

- Focus leaving the palette window (it hides on `WA_INACTIVE`).
- Grey native Win32 buttons that clash with the true-black theme.

## Approaches

- **A. Painted targets (chosen).** "‹ Back" and "Rename" are drawn in the
  panel like menu items; focus moves between the name field and the panel
  window, as Menu mode already does. Matches the restyle, reuses menu focus.
- B. Native `BUTTON` controls. No comctl32 v6 manifest, so they draw
  Win95-style; theming needs owner-draw anyway, plus Windows' focus rules.
- C. Mouse-only Rename button. Breaks keyboard-only use.

## Design

Layout (Rename view of the side panel):

```
│ Rename workspace         │
│──────────────────────────│
│ ‹ Back                   │
│ Workspace name           │
│ [ name_______________ ]  │
│ Also renames the desktop.│   (live workspaces only, as today)
│              [ Rename ]  │
```

Three focus spots, top to bottom: Back, field, Rename. The panel opens with
the field focused, name all selected (as today). Back and Rename are painted
with the selection fill when focused; the field shows its caret when focused.

Keys:

| Focus | Up | Down | Enter | Left | Esc |
|-------|----|------|-------|------|-----|
| Back | — | field | back to list | back to list | back to list |
| field | Back | Rename | save | at caret 0: back to list; else caret | back to list |
| Rename | field | — | save | — | back to list |

Actions menu (Menu mode): Esc closes the panel and returns to the list
(today it hides the palette). List mode: Esc hides, unchanged.

"Back to list" drops any typed name and keeps the list selection on the
target row. "Save" is today's `save_rename` (blank/unchanged returns without
saving; a failed save beeps and stays).

Mouse: click Back returns to the list; click Rename saves; click the field
focuses it.

Footer hints follow the focus, e.g. field: `↑ Back`, `Enter Save`,
`Esc Back`; Back: `Enter Back`, `↓ Name`; menu: `Enter Run`, `← Back`,
`Esc Back`.

## Left to the builder

Exact positions and sizes of Back and the button (DPI-scaled, inside the
258 px panel), hint wording within the footer's width, and where the focus
spot is stored (e.g. on the panel state).
