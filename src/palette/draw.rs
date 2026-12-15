//! Palette look: fonts, DPI-scaled layout, the owner-drawn list rows, the
//! window frame around them (search box, key-hint footer), and the side
//! panels (actions, and `Move to` cascading beside it) with their slide
//! timing.
use windows::core::HSTRING;
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW,
    Ellipse, FillRect, Rectangle, GetStockObject, GetTextExtentPoint32W, GetTextFaceW, LineTo, MoveToEx,
    RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_BOTTOM, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_TOP, DT_VCENTER, FF_DONTCARE, FONT_WEIGHT, FW_NORMAL, FW_SEMIBOLD,
    HBRUSH, HDC, HFONT, NULL_BRUSH, OUT_DEFAULT_PRECIS, PS_INSIDEFRAME, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_SELECTED};
use windows::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

use super::theme::{
    colour_text, faded, BACKGROUND, BORDER, CLOSED_TITLE, DIVIDER, FIELD, PANEL, PANEL_EDGE,
    SELECTION, SELECTION_IDLE, TEXT, TEXT2, TEXT3, TEXT3B, TEXT4,
};
use super::icons;
use super::{chips, starts_group, tag, Entry, EntryKind, MenuItem, RightAction, Target};

/// The accent when Windows reports none.
pub const SYSTEM_ACCENT: u32 = 0x4C8DF6;
pub const SEARCH_CUE: &str = "Search workspaces and windows";
/// The `Move to` panel's filter field cue.
pub const FILTER_CUE: &str = "Type to filter";

// Sizes in px at 96 DPI.
const WIDTH: i32 = 640;
const PAD: i32 = 8;
const SEARCH_HEIGHT: i32 = 40;
const GAP: i32 = 8;
const GROUP_HEIGHT: i32 = 28;
const ROW_HEIGHT: i32 = 44;
/// Window rows: one line.
const SHORT_ROW_HEIGHT: i32 = 32;
const FOOTER_HEIGHT: i32 = 32;
/// The side panel; while it is open the list area is at least this tall.
pub const PANEL_WIDTH: i32 = 258;
pub const PANEL_MIN_HEIGHT: i32 = 210;
const MAX_ROWS: usize = 8;
const SEARCH_RADIUS: i32 = 4;
const UNDERLINE: i32 = 2;
// The search box's magnifier column, then its text.
const ICON_LEFT: i32 = 12;
const ICON_SIZE: i32 = 16;
/// Window icons on rows (and their fallback tiles), and the gap after one.
const APP_ICON: i32 = 14;
const APP_ICON_GAP: i32 = 4;
/// A chevron's glyph size and the width it takes (row expand/collapse, the
/// `›` of a menu item that opens a second panel).
const CHEVRON_SIZE: i32 = 10;
const CHEVRON_WIDTH: i32 = 14;
const SEARCH_TEXT_LEFT: i32 = 36;
const SEARCH_TEXT_HEIGHT: i32 = 24;
/// A field's text inside a field without an icon (the panels' fields).
const FIELD_TEXT_LEFT: i32 = 10;
// Panel parts, as offsets from the panel's top. Menu: header, title, divider,
// then the items. Rename: header, divider, back row, label, field, note,
// button.
const PANEL_PAD: i32 = 12;
const PANEL_HEADER: (i32, i32) = (10, 28);
const MENU_TITLE: (i32, i32) = (28, 48);
const MENU_DIVIDER: i32 = 56;
const MENU_ITEMS: i32 = 64;
const MENU_GLYPH_LEFT: i32 = 8;
const MENU_TEXT_LEFT: i32 = 32;
const RENAME_HEADER: (i32, i32) = (10, 32);
const RENAME_DIVIDER: i32 = 40;
const RENAME_BACK: (i32, i32) = (46, 70);
const RENAME_LABEL: (i32, i32) = (76, 92);
const RENAME_FIELD_TOP: i32 = 96;
const RENAME_FIELD_HEIGHT: i32 = 36;
const RENAME_NOTE: (i32, i32) = (140, 158);
const RENAME_BUTTON_TOP: i32 = 166;
/// The rename button's (width, height).
const RENAME_BUTTON: (i32, i32) = (88, 32);
// `Move to` panel parts, as offsets from its top: header (as the menu's),
// filter field, divider, then rows.
const MOVE_FIELD_TOP: i32 = 34;
const MOVE_FIELD_HEIGHT: i32 = 32;
const MOVE_DIVIDER: i32 = 74;
const MOVE_ROWS: i32 = 82;
const MOVE_ROW_HEIGHT: i32 = 40;
const SLIDE_MS: u32 = 150;
// Row parts, from the row's left edge: the workspace square, the tree line
// through its centre, then the text column every row shares.
const SQUARE_LEFT: i32 = 10;
const SQUARE: i32 = 12;
const SQUARE_RADIUS: i32 = 3;
const TREE_X: i32 = 16;
const TICK: i32 = 8;
const TEXT_LEFT: i32 = 32;
const TEXT_RIGHT: i32 = 12;
/// Between a title and the label or tag right of it.
const LABEL_GAP: i32 = 12;
const SELECTION_INSET: i32 = 4;
const SELECTION_RADIUS: i32 = 4;
const FOOTER_LEFT: i32 = 12;
const KBD_HEIGHT: i32 = 20;
const KBD_PAD: i32 = 6;
const KBD_RADIUS: i32 = 3;
const HINT_GAP: i32 = 16;
const SEARCH_FONT: i32 = 16;
const TITLE_FONT: i32 = 14;
const WINDOW_FONT: i32 = 13;
const DETAIL_FONT: i32 = 12;
const TOAST_LABEL_FONT: i32 = 12;
const TOAST_NAME_FONT: i32 = 18;
pub const TOAST_WIDTH: i32 = 320;
const TOAST_PAD_X: i32 = 16;
const TOAST_PAD_Y: i32 = 12;
const TOAST_LABEL_HEIGHT: i32 = 16;
const TOAST_NAME_HEIGHT: i32 = 26;
const TOAST_PATH_HEIGHT: i32 = 16;
const TOAST_SQUARE: i32 = 14;
const TOAST_SQUARE_GAP: i32 = 12;

/// `0xRRGGBB` as a GDI colour (`0x00BBGGRR`).
pub fn rgb(hex: u32) -> COLORREF {
    COLORREF(((hex & 0xFF) << 16) | (hex & 0xFF00) | ((hex >> 16) & 0xFF))
}

/// `px` at 96 DPI scaled to `dpi`.
pub fn scale(px: i32, dpi: u32) -> i32 {
    px * dpi as i32 / 96
}

/// The colour that marks where the user is: the current entry's workspace
/// colour, else `system` (the Windows accent).
pub fn accent(entries: &[Entry], system: u32) -> u32 {
    entries.iter().find(|e| e.current).and_then(|e| e.color).unwrap_or(system)
}

/// Which part of the rename view has the focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RenameFocus {
    Back,
    Field,
    Button,
}

/// Which keys the footer explains.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HintMode {
    List,
    /// `cascades`: the selected item opens a further panel (Right).
    Menu { cascades: bool },
    Rename(RenameFocus),
    MoveTo,
}

/// The footer's (key, what it does) pairs. In List mode `right` is what
/// Right would do on the selected row, `collapse` whether Left would collapse
/// it, `has_query` whether the search box has text (Esc then clears it
/// instead of closing).
pub fn hints(mode: HintMode, right: RightAction, collapse: bool, has_query: bool) -> Vec<(&'static str, &'static str)> {
    match mode {
        HintMode::List => {
            let mut hints = vec![("↑↓", "Select"), ("Enter", "Open")];
            match right {
                RightAction::Expand => hints.push(("→", "Expand")),
                RightAction::Actions => hints.push(("→", "Actions")),
                RightAction::Nothing => {}
            }
            if collapse {
                hints.push(("←", "Collapse"));
            }
            hints.push(("Esc", if has_query { "Clear" } else { "Close" }));
            hints
        }
        HintMode::Menu { cascades: true } => {
            vec![("↑↓", "Select"), ("→", "Open"), ("Enter", "Run"), ("←", "Back"), ("Esc", "Back")]
        }
        HintMode::Menu { cascades: false } => vec![("↑↓", "Select"), ("Enter", "Run"), ("←", "Back"), ("Esc", "Back")],
        HintMode::Rename(RenameFocus::Field) => vec![("Enter", "Save"), ("↑↓", "Move"), ("Esc", "Back")],
        HintMode::Rename(RenameFocus::Back) => vec![("Enter", "Back"), ("↓", "Name"), ("Esc", "Back")],
        HintMode::Rename(RenameFocus::Button) => vec![("Enter", "Save"), ("↑", "Name"), ("Esc", "Back")],
        HintMode::MoveTo => vec![("↑↓", "Select"), ("Enter", "Move"), ("←", "Back"), ("Esc", "Back")],
    }
}

/// Client-area geometry for a palette showing `rows` entries.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    /// The search box's field; its EDIT sits inside at `search_text`.
    pub search: RECT,
    /// The list area: the rows, and the side panel over its right part.
    pub list: RECT,
    /// The listbox: all of `list`, or the part left of an open panel.
    pub rows: RECT,
    pub footer: RECT,
    /// The actions panel, when one panel or two are open.
    pub panel: Option<RECT>,
    /// The second (move-to) panel, when two are open.
    pub move_to: Option<RECT>,
}

/// How a second panel fits next to the actions panel: the window grows
/// (`Widen`), or the actions panel shifts left over the rows (`Shift`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cascade {
    Widen,
    Shift,
}

/// Which side panels are open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Panels {
    None,
    One,
    Two(Cascade),
}

/// `Widen` when a second `panel_width` px panel fits right of `window` on
/// the monitor's `work` area, else `Shift`.
pub fn cascade(window: RECT, work: RECT, panel_width: i32) -> Cascade {
    if window.right + panel_width <= work.right {
        Cascade::Widen
    } else {
        Cascade::Shift
    }
}

/// Height of one list row of `kind`; `titled` rows carry their group's title on top.
pub fn row_height(dpi: u32, kind: EntryKind, titled: bool) -> i32 {
    let base = match kind {
        EntryKind::Window => SHORT_ROW_HEIGHT,
        EntryKind::Live | EntryKind::Unmanaged | EntryKind::Closed => ROW_HEIGHT,
    };
    scale(base + if titled { GROUP_HEIGHT } else { 0 }, dpi)
}

/// The window keeps a fixed width (plus a panel's for `Two(Widen)`); its
/// height follows the rows, up to 8, with the footer below them. `rows` has
/// each row's kind and whether it carries a group title. With a panel open
/// the rows narrow to leave room for it, and the list area is at least
/// `PANEL_MIN_HEIGHT` tall. `Two(Shift)` puts the move-to panel where the
/// actions panel is for `One`, and the actions panel one width further left.
pub fn layout(dpi: u32, rows: &[(EntryKind, bool)], panels: Panels) -> Layout {
    let px = |v: i32| scale(v, dpi);
    let base = px(WIDTH);
    let panel_width = px(PANEL_WIDTH);
    let width = if panels == Panels::Two(Cascade::Widen) { base + panel_width } else { base };
    let search = RECT { left: px(PAD), top: px(PAD), right: base - px(PAD), bottom: px(PAD + SEARCH_HEIGHT) };
    let top = search.bottom + px(GAP);
    let mut height = rows.iter().take(MAX_ROWS).map(|&(k, t)| row_height(dpi, k, t)).sum::<i32>();
    if panels != Panels::None {
        height = height.max(px(PANEL_MIN_HEIGHT));
    }
    let list = RECT { left: 0, top, right: base, bottom: top + height };
    let first = panel_rect(list, dpi, 0);
    let (panel, move_to) = match panels {
        Panels::None => (None, None),
        Panels::One => (Some(first), None),
        Panels::Two(Cascade::Widen) => (Some(first), Some(panel_rect(list, dpi, panel_width))),
        Panels::Two(Cascade::Shift) => (Some(panel_rect(list, dpi, -panel_width)), Some(first)),
    };
    let rows = match panel {
        Some(p) => RECT { right: p.left.max(list.left), ..list },
        None => list,
    };
    let footer = RECT { top: list.bottom, bottom: list.bottom + px(FOOTER_HEIGHT), right: width, ..list };
    Layout { width, height: footer.bottom + px(PAD), search, list, rows, footer, panel, move_to }
}

/// Where the search EDIT goes inside the `search` field: right of the
/// magnifier, vertically centred.
pub fn search_text(search: RECT, dpi: u32) -> RECT {
    field_text(search, SEARCH_TEXT_LEFT, dpi)
}

/// Where a panel field's EDIT (the rename field, the `Move to` filter)
/// goes inside its `field`, vertically centred.
pub fn panel_edit(field: RECT, dpi: u32) -> RECT {
    field_text(field, FIELD_TEXT_LEFT, dpi)
}

fn field_text(field: RECT, left: i32, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let top = (field.top + field.bottom - px(SEARCH_TEXT_HEIGHT)) / 2;
    RECT { left: field.left + px(left), right: field.right - px(TEXT_RIGHT), top, bottom: top + px(SEARCH_TEXT_HEIGHT) }
}

/// The side panel over the right of the `list` area, moved `offset` px
/// right of its open position (`offset` = its width: just out of sight).
pub fn panel_rect(list: RECT, dpi: u32, offset: i32) -> RECT {
    RECT { left: list.right - scale(PANEL_WIDTH, dpi) + offset, right: list.right + offset, ..list }
}

/// The rename field in `panel`.
pub fn rename_field(panel: RECT, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let top = panel.top + px(RENAME_FIELD_TOP);
    RECT { left: panel.left + px(PANEL_PAD), right: panel.right - px(PANEL_PAD), top, bottom: top + px(RENAME_FIELD_HEIGHT) }
}

/// The rename view's Back row in `panel`, as its selection fill covers it:
/// inset like a menu item, so its text can sit on the `PANEL_PAD` edge.
pub fn rename_back(panel: RECT, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let inset = px(SELECTION_INSET);
    let (top, bottom) = (panel.top + px(RENAME_BACK.0), panel.top + px(RENAME_BACK.1));
    RECT { left: panel.left + inset, right: panel.right - inset, top, bottom }
}

/// The rename view's button in `panel`, at its bottom right.
pub fn rename_button(panel: RECT, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let (right, top) = (panel.right - px(PANEL_PAD), panel.top + px(RENAME_BUTTON_TOP));
    RECT { left: right - px(RENAME_BUTTON.0), right, top, bottom: top + px(RENAME_BUTTON.1) }
}

/// The `Move to` panel's filter field in `panel`.
pub fn move_field(panel: RECT, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let top = panel.top + px(MOVE_FIELD_TOP);
    RECT { left: panel.left + px(PANEL_PAD), right: panel.right - px(PANEL_PAD), top, bottom: top + px(MOVE_FIELD_HEIGHT) }
}

/// The height of a `Move to` row at `dpi`.
pub fn move_row_height(dpi: u32) -> i32 {
    scale(MOVE_ROW_HEIGHT, dpi)
}

/// The `k`th visible `Move to` row in `panel`, as its selection fill covers it.
pub fn move_row(panel: RECT, dpi: u32, k: usize) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let top = panel.top + px(MOVE_ROWS) + k as i32 * move_row_height(dpi);
    let inset = px(SELECTION_INSET);
    RECT { left: panel.left + inset, right: panel.right - inset, top, bottom: top + move_row_height(dpi) }
}

/// The height the `Move to` rows have in `panel`, below its divider.
pub fn move_rows_view(panel: RECT, dpi: u32) -> i32 {
    panel.bottom - move_row(panel, dpi, 0).top
}

/// Menu item `i` in `panel`, as its selection fill covers it.
pub fn panel_item(panel: RECT, dpi: u32, i: usize) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let top = panel.top + px(MENU_ITEMS) + i as i32 * px(SHORT_ROW_HEIGHT);
    let inset = px(SELECTION_INSET);
    RECT { left: panel.left + inset, right: panel.right - inset, top, bottom: top + px(SHORT_ROW_HEIGHT) }
}

/// The panel's offset `elapsed_ms` into a slide across `width` px: from
/// `width` to 0 when `opening`, else from 0 to `width`, easing out over
/// 150 ms. `None` once the slide is over, and at once without `animate`.
pub fn slide_offset(elapsed_ms: u32, width: i32, opening: bool, animate: bool) -> Option<i32> {
    if !animate || elapsed_ms >= SLIDE_MS {
        return None;
    }
    let t = elapsed_ms as f64 / SLIDE_MS as f64;
    let done = 1.0 - (1.0 - t).powi(3);
    let hidden = if opening { 1.0 - done } else { done };
    Some((width as f64 * hidden).round() as i32)
}

/// How far into a slide (`slide_offset`'s `elapsed_ms`) the panel is at
/// `offset`, so a slide reversed halfway carries on from where it is.
pub fn slide_elapsed(offset: i32, width: i32, opening: bool) -> u32 {
    let hidden = (offset as f64 / width.max(1) as f64).clamp(0.0, 1.0);
    let done = if opening { 1.0 - hidden } else { hidden };
    let t = 1.0 - (1.0 - done).cbrt();
    (t * SLIDE_MS as f64).round() as u32
}

/// What the side panel shows.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelView {
    /// A row's actions: a small header (`<App> window`, `Workspace`), the
    /// row's title, the items.
    Menu { header: String, title: String, items: Vec<MenuItem> },
    /// The rename form; its EDIT is a separate window over `rename_field`.
    /// `desktop`: renaming also renames the workspace's desktop (live rows).
    /// `focus`: the part that has the focus.
    Rename { desktop: bool, focus: RenameFocus },
}

/// The title and app label of window row `rows[i]`, from its workspace's
/// windows; the row's own title (`title  ·  app`) and no app if not found.
pub fn window_parts_at(rows: &[Entry], i: usize) -> (&str, &str) {
    let e = &rows[i];
    let parent = rows[..i].iter().rev().find(|p| p.kind != EntryKind::Window);
    let window = parent.and_then(|p| p.windows.iter().find(|w| e.target == Target::Window { hwnd: w.hwnd }));
    window.map_or((e.title.as_str(), ""), |w| (w.title.as_str(), w.app.as_str()))
}

/// Top-left corner for a `width` x `height` window: centred horizontally in
/// the work area `work`, a quarter of the way down, kept inside it.
pub fn place(work: RECT, width: i32, height: i32) -> (i32, i32) {
    let x = work.left + (work.right - work.left - width) / 2;
    let y = (work.top + (work.bottom - work.top) / 4).min(work.bottom - height).max(work.top);
    (x, y)
}

/// Where the parts of a toast sit, in client px.
#[derive(Clone, Debug, PartialEq)]
pub struct ToastLayout {
    pub width: i32,
    pub height: i32,
    pub square: Option<RECT>,
    pub label: RECT,
    pub name: RECT,
    pub path: Option<RECT>,
}

/// The toast at `dpi`: 320 wide (no wider than `max_width`), 82 tall with a
/// path line and shorter without. The square sits at the left, vertically
/// centred, and the text column starts right of it (or the padding).
pub fn toast_layout(has_square: bool, has_path: bool, dpi: u32, max_width: i32) -> ToastLayout {
    let px = |v: i32| scale(v, dpi);
    let width = px(TOAST_WIDTH).min(max_width);
    let text_h = TOAST_LABEL_HEIGHT + TOAST_NAME_HEIGHT + if has_path { TOAST_PATH_HEIGHT } else { 0 };
    let height = px(2 * TOAST_PAD_Y + text_h);
    let left = px(TOAST_PAD_X + if has_square { TOAST_SQUARE + TOAST_SQUARE_GAP } else { 0 });
    let right = width - px(TOAST_PAD_X);
    let row = |top: i32, h: i32| RECT { left, top: px(top), right, bottom: px(top + h) };
    let label = row(TOAST_PAD_Y, TOAST_LABEL_HEIGHT);
    let name_top = TOAST_PAD_Y + TOAST_LABEL_HEIGHT;
    let path_top = name_top + TOAST_NAME_HEIGHT;
    let square = has_square.then(|| {
        let top = (height - px(TOAST_SQUARE)) / 2;
        let left = px(TOAST_PAD_X);
        RECT { left, top, right: left + px(TOAST_SQUARE), bottom: top + px(TOAST_SQUARE) }
    });
    ToastLayout {
        width,
        height,
        square,
        label,
        name: row(name_top, TOAST_NAME_HEIGHT),
        path: has_path.then(|| row(path_top, TOAST_PATH_HEIGHT)),
    }
}

/// The toast's small font (label, path) and its semibold name font for
/// `dpi`. The caller deletes both.
pub fn toast_fonts(dpi: u32) -> (HFONT, HFONT) {
    let (regular, semibold) = text_faces();
    (face_font(regular, TOAST_LABEL_FONT, dpi, FW_NORMAL), face_font(semibold, TOAST_NAME_FONT, dpi, FW_SEMIBOLD))
}

/// Paints the square of a toast.
pub unsafe fn toast_square(dc: HDC, r: RECT, colour: u32, dpi: u32) {
    fill_round(dc, r, scale(SQUARE_RADIUS, dpi), colour);
}

fn face_font(face: &str, px: i32, dpi: u32, weight: FONT_WEIGHT) -> HFONT {
    unsafe {
        CreateFontW(
            -scale(px, dpi),
            0,
            0,
            0,
            weight.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            FF_DONTCARE.0 as u32,
            &HSTRING::from(face),
        )
    }
}

/// Whether GDI has `face` rather than substituting another for it.
fn installed(face: &str) -> bool {
    unsafe {
        let font = face_font(face, 12, 96, FW_NORMAL);
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font);
        let mut buf = [0u16; 64];
        GetTextFaceW(dc, Some(&mut buf));
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(font);
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).eq_ignore_ascii_case(face)
    }
}

/// The text faces, regular and semibold: Segoe UI Variable Text if
/// installed, else Segoe UI. Semibold is its own face because GDI turns
/// weight 600 on the regular face into Bold.
fn text_faces() -> (&'static str, &'static str) {
    const VARIABLE: (&str, &str) = ("Segoe UI Variable Text", "Segoe UI Variable Text Semibold");
    if installed(VARIABLE.0) && installed(VARIABLE.1) { VARIABLE } else { ("Segoe UI", "Segoe UI Semibold") }
}

/// The icon font holding the magnifier glyph (U+E721), if any.
fn icon_face() -> Option<&'static str> {
    ["Segoe Fluent Icons", "Segoe MDL2 Assets"].into_iter().find(|f| installed(f))
}

const MAGNIFIER: &str = "\u{E721}";
/// "New window" in the icon fonts: the `Open in new workspace` glyph.
const NEW_DESKTOP: &str = "\u{E78B}";
const EDIT: &str = "\u{E70F}";
const CANCEL: &str = "\u{E711}";
const MOVE_TO_FOLDER: &str = "\u{E8DE}";

/// The icon-font glyph for a menu item.
fn menu_item_glyph(item: MenuItem) -> &'static str {
    match item {
        MenuItem::OpenInNewWorkspace => NEW_DESKTOP,
        MenuItem::MoveToWorkspace => MOVE_TO_FOLDER,
        MenuItem::Rename => EDIT,
        MenuItem::Close => CANCEL,
    }
}
/// Chevron right (collapsed) and down (expanded) in the icon fonts.
const CHEVRON_RIGHT: &str = "\u{E76C}";
const CHEVRON_DOWN: &str = "\u{E70D}";

/// GDI objects for one DPI; deleted on drop.
pub struct Look {
    pub dpi: u32,
    pub search_font: HFONT,
    /// Workspace titles, menu items and the rename field.
    pub title_font: HFONT,
    title_bold: HFONT,
    window_font: HFONT,
    window_bold: HFONT,
    /// Details, tags, the footer and panel headers.
    pub detail_font: HFONT,
    group_font: HFONT,
    /// `None`: the magnifier is drawn with lines.
    icon_font: Option<HFONT>,
    /// Chevrons; `None`: plain `›`/`⌄` in `detail_font`.
    chevron_font: Option<HFONT>,
    pub background: HBRUSH,
    /// Behind the search EDIT.
    pub field: HBRUSH,
}

impl Look {
    pub fn new(dpi: u32) -> Self {
        let (regular, semibold) = text_faces();
        let font = |px: i32| face_font(regular, px, dpi, FW_NORMAL);
        let bold = |px: i32| face_font(semibold, px, dpi, FW_SEMIBOLD);
        unsafe {
            Look {
                dpi,
                search_font: font(SEARCH_FONT),
                title_font: font(TITLE_FONT),
                title_bold: bold(TITLE_FONT),
                window_font: font(WINDOW_FONT),
                window_bold: bold(WINDOW_FONT),
                detail_font: font(DETAIL_FONT),
                group_font: bold(DETAIL_FONT),
                icon_font: icon_face().map(|f| face_font(f, ICON_SIZE, dpi, FW_NORMAL)),
                chevron_font: icon_face().map(|f| face_font(f, CHEVRON_SIZE, dpi, FW_NORMAL)),
                background: CreateSolidBrush(rgb(BACKGROUND)),
                field: CreateSolidBrush(rgb(FIELD)),
            }
        }
    }

    fn px(&self, v: i32) -> i32 {
        scale(v, self.dpi)
    }

    /// A line `px(1)` thick, but never thinner than one pixel.
    fn hairline(&self) -> i32 {
        self.px(1).max(1)
    }

    /// Paints the palette window outside its child controls: background,
    /// the search field (magnifier, `accent` underline) and the footer. A
    /// `dimmed` search field (side panel open) has a grey underline and icon.
    pub fn draw_frame(&self, dc: HDC, client: RECT, l: &Layout, accent: u32, hints: &[(&str, &str)], dimmed: bool) {
        let px = |v: i32| self.px(v);
        unsafe {
            FillRect(dc, &client, self.background);
            SetBkMode(dc, TRANSPARENT);
            let s = l.search;
            self.draw_field(dc, s, if dimmed { BORDER } else { accent });
            let icon = RECT { left: s.left + px(ICON_LEFT), right: s.left + px(ICON_LEFT + ICON_SIZE), ..s };
            let colour = if dimmed { TEXT4 } else { TEXT3 };
            match self.icon_font {
                Some(f) => self.text(dc, MAGNIFIER, f, colour, icon, DT_CENTER | DT_VCENTER),
                None => self.magnifier_lines(dc, icon, colour),
            }
            self.draw_footer(dc, l.footer, hints);
        }
    }

    /// A text field: `FIELD` fill with rounded corners and a 2 px underline.
    unsafe fn draw_field(&self, dc: HDC, r: RECT, underline_colour: u32) {
        let px = |v: i32| self.px(v);
        fill_round(dc, r, px(SEARCH_RADIUS), FIELD);
        // Inset so the line stays inside the field's rounded corners.
        let underline = RECT { left: r.left + px(2), right: r.right - px(2), top: r.bottom - px(UNDERLINE), bottom: r.bottom };
        fill(dc, underline, underline_colour);
    }

    /// Paints the side panel at `r`: `PANEL` fill, a `PANEL_EDGE` line on its
    /// left, then `view`. Menu item `selected` gets the selection fill, a
    /// dimmer one while the panel is not `active` (a `Move to` panel beside it
    /// has the keys); the rename field's underline is `accent` while the field
    /// has the focus.
    pub fn draw_panel(&self, dc: HDC, r: RECT, view: &PanelView, selected: usize, accent: u32, active: bool) {
        let px = |v: i32| self.px(v);
        unsafe {
            self.panel_ground(dc, r);
            match view {
                PanelView::Menu { header, title, items } => {
                    self.text(dc, header, self.detail_font, TEXT3, self.panel_band(r, PANEL_HEADER), DT_VCENTER | DT_END_ELLIPSIS);
                    self.text(dc, title, self.title_bold, TEXT, self.panel_band(r, MENU_TITLE), DT_VCENTER | DT_END_ELLIPSIS);
                    fill(dc, self.panel_divider(r, MENU_DIVIDER), DIVIDER);
                    for (i, menu_item) in items.iter().enumerate() {
                        let item = panel_item(r, self.dpi, i);
                        if i == selected {
                            fill_round(dc, item, px(SELECTION_RADIUS), if active { SELECTION } else { SELECTION_IDLE });
                        }
                        let glyph = RECT { left: item.left + px(MENU_GLYPH_LEFT), right: item.left + px(MENU_GLYPH_LEFT + ICON_SIZE), ..item };
                        match (self.icon_font, menu_item_glyph(*menu_item)) {
                            (Some(f), glyph_text) => self.text(dc, glyph_text, f, TEXT2, glyph, DT_CENTER | DT_VCENTER),
                            (None, _) if *menu_item == MenuItem::OpenInNewWorkspace => self.new_desktop_lines(dc, glyph),
                            (None, _) => {}
                        }
                        let mut t = RECT { left: item.left + px(MENU_TEXT_LEFT), right: item.right - px(SELECTION_INSET), ..item };
                        // The item whose panel is open beside this one stays bright.
                        let open = i == selected && !active;
                        if menu_item.cascades() {
                            let right = item.right - px(MENU_GLYPH_LEFT);
                            let chevron = RECT { left: right - px(CHEVRON_WIDTH), right, ..item };
                            self.chevron(dc, chevron, false, if open { TEXT } else { TEXT4 });
                            t.right = chevron.left;
                        }
                        let colour = if active || open { TEXT } else { TEXT2 };
                        self.text(dc, menu_item.label(), self.title_font, colour, t, DT_VCENTER | DT_END_ELLIPSIS);
                    }
                }
                PanelView::Rename { desktop, focus } => {
                    let at = |band| self.panel_band(r, band);
                    self.text(dc, "Rename workspace", self.title_bold, TEXT, at(RENAME_HEADER), DT_VCENTER | DT_END_ELLIPSIS);
                    fill(dc, self.panel_divider(r, RENAME_DIVIDER), DIVIDER);
                    self.text(dc, "Workspace name", self.group_font, TEXT2, at(RENAME_LABEL), DT_VCENTER);
                    // The accent underline marks the field only while it has the focus.
                    let underline = if *focus == RenameFocus::Field { accent } else { DIVIDER };
                    self.draw_field(dc, rename_field(r, self.dpi), underline);
                    if *desktop {
                        self.text(dc, "Also renames the desktop.", self.detail_font, TEXT4, at(RENAME_NOTE), DT_VCENTER);
                    }
                    let back = rename_back(r, self.dpi);
                    if *focus == RenameFocus::Back {
                        fill_round(dc, back, px(SELECTION_RADIUS), SELECTION);
                    }
                    // A small link, set apart from the form's content; text on the label's edge.
                    let back_text = RECT { left: r.left + px(PANEL_PAD), ..back };
                    let colour = if *focus == RenameFocus::Back { TEXT } else { TEXT3 };
                    self.text(dc, "‹ Back", self.detail_font, colour, back_text, DT_VCENTER);
                    let button = rename_button(r, self.dpi);
                    if *focus == RenameFocus::Button {
                        fill_round(dc, button, px(SELECTION_RADIUS), SELECTION);
                        let bar = RECT { left: button.left + px(2), right: button.right - px(2), top: button.bottom - px(UNDERLINE), ..button };
                        fill(dc, bar, accent);
                    } else {
                        fill_round(dc, button, px(SELECTION_RADIUS), FIELD);
                    }
                    self.text(dc, "Rename", self.title_font, TEXT, button, DT_CENTER | DT_VCENTER);
                }
            }
        }
    }

    /// Paints the `Move to` panel at `r`: as `draw_panel`'s ground, a `Move
    /// to` header, the filter field (`accent` underline; its EDIT is a
    /// separate window over `move_field`), then `rows` from `top`, row
    /// `selected` filled: colour square, name over path.
    pub fn draw_move_to(&self, dc: HDC, r: RECT, rows: &[Entry], selected: usize, top: usize, accent: u32) {
        let px = |v: i32| self.px(v);
        unsafe {
            self.panel_ground(dc, r);
            self.text(dc, "Move to", self.detail_font, TEXT3, self.panel_band(r, PANEL_HEADER), DT_VCENTER);
            self.draw_field(dc, move_field(r, self.dpi), accent);
            fill(dc, self.panel_divider(r, MOVE_DIVIDER), DIVIDER);
            if rows.is_empty() {
                let note = RECT { left: r.left + px(PANEL_PAD), ..move_row(r, self.dpi, 0) };
                self.text(dc, "No workspaces", self.detail_font, TEXT4, note, DT_VCENTER);
            }
            for (k, e) in rows.iter().enumerate().skip(top) {
                let row = move_row(r, self.dpi, k - top);
                if row.top >= r.bottom {
                    break;
                }
                if k == selected {
                    fill_round(dc, row, px(SELECTION_RADIUS), SELECTION);
                }
                if let Some(c) = e.color {
                    // Centred in the menu's glyph column.
                    let left = row.left + px(MENU_GLYPH_LEFT) + px(ICON_SIZE - SQUARE) / 2;
                    let sq_top = (row.top + row.bottom - px(SQUARE)) / 2;
                    fill_round(dc, RECT { left, top: sq_top, right: left + px(SQUARE), bottom: sq_top + px(SQUARE) }, px(SQUARE_RADIUS), c);
                }
                let text = RECT { left: row.left + px(MENU_TEXT_LEFT), right: row.right - px(SELECTION_INSET), ..row };
                if e.path.is_empty() {
                    let name = RECT { top: row.top + px(12), bottom: row.top + px(29), ..text };
                    self.text(dc, &e.title, self.window_bold, TEXT, name, DT_END_ELLIPSIS);
                } else {
                    let name = RECT { top: row.top + px(4), bottom: row.top + px(21), ..text };
                    self.text(dc, &e.title, self.window_bold, TEXT, name, DT_END_ELLIPSIS);
                    let path = RECT { top: row.top + px(21), bottom: row.top + px(37), ..text };
                    self.text(dc, &e.path, self.detail_font, TEXT3, path, DT_END_ELLIPSIS);
                }
            }
        }
    }

    /// A panel's ground: `PANEL` fill with a `PANEL_EDGE` line on its left.
    unsafe fn panel_ground(&self, dc: HDC, r: RECT) {
        fill(dc, r, PANEL);
        fill(dc, RECT { right: r.left + self.hairline(), ..r }, PANEL_EDGE);
        SetBkMode(dc, TRANSPARENT);
    }

    /// The (top, bottom) band of panel `r` (offsets at 96 DPI), inside its padding.
    fn panel_band(&self, r: RECT, (top, bottom): (i32, i32)) -> RECT {
        let pad = self.px(PANEL_PAD);
        RECT { left: r.left + pad, right: r.right - pad, top: r.top + self.px(top), bottom: r.top + self.px(bottom) }
    }

    /// A divider across panel `r` at offset `top`, inside its padding.
    fn panel_divider(&self, r: RECT, top: i32) -> RECT {
        let band = self.panel_band(r, (top, top));
        RECT { bottom: band.top + self.hairline(), ..band }
    }

    /// A small window outline with a plus, for when no icon font exists.
    unsafe fn new_desktop_lines(&self, dc: HDC, r: RECT) {
        let px = |v: i32| self.px(v);
        let cy = (r.top + r.bottom) / 2;
        let pen = CreatePen(PS_SOLID, self.hairline(), rgb(TEXT2));
        let old_pen = SelectObject(dc, pen);
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(dc, r.left + px(1), cy - px(6), r.left + px(15), cy + px(6));
        let (x, y) = (r.left + px(8), cy);
        let _ = MoveToEx(dc, x - px(3), y, None);
        let _ = LineTo(dc, x + px(4), y);
        let _ = MoveToEx(dc, x, y - px(3), None);
        let _ = LineTo(dc, x, y + px(4));
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(pen);
    }

    /// A magnifier from a circle and a handle, for when no icon font exists.
    unsafe fn magnifier_lines(&self, dc: HDC, r: RECT, colour: u32) {
        let px = |v: i32| self.px(v);
        let (x, cy) = (r.left + px(2), (r.top + r.bottom) / 2);
        let pen = CreatePen(PS_SOLID, self.hairline(), rgb(colour));
        let old_pen = SelectObject(dc, pen);
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let _ = Ellipse(dc, x, cy - px(7), x + px(10), cy + px(3));
        let _ = MoveToEx(dc, x + px(8), cy + px(1), None);
        let _ = LineTo(dc, x + px(13), cy + px(6));
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(pen);
    }

    /// The footer: a divider line, then each hint as an outlined key and its
    /// meaning.
    unsafe fn draw_footer(&self, dc: HDC, footer: RECT, hints: &[(&str, &str)]) {
        let px = |v: i32| self.px(v);
        fill(dc, RECT { bottom: footer.top + self.hairline(), ..footer }, DIVIDER);
        let cy = (footer.top + footer.bottom) / 2;
        let mut x = footer.left + px(FOOTER_LEFT);
        for (key, meaning) in hints {
            let width = self.text_width(dc, key, self.detail_font) + 2 * px(KBD_PAD);
            let k = RECT { left: x, right: x + width, top: cy - px(KBD_HEIGHT) / 2, bottom: cy + px(KBD_HEIGHT) / 2 };
            outline_round(dc, k, px(KBD_RADIUS), self.hairline(), BORDER);
            self.text(dc, key, self.detail_font, TEXT3B, k, DT_CENTER | DT_VCENTER);
            x = k.right + px(KBD_PAD);
            let width = self.text_width(dc, meaning, self.detail_font);
            let m = RECT { left: x, right: x + width, ..footer };
            self.text(dc, meaning, self.detail_font, TEXT3B, m, DT_VCENTER);
            x += width + px(HINT_GAP);
        }
    }

    /// Paints list row `i` of `rows`: its group title above it if it opens a
    /// group (never when `ranked`), then the row itself (selection fill, square or tree lines,
    /// title, detail or app label, tag). `rows` is empty or `i` past its end
    /// for an empty list's focus rectangle.
    pub fn draw_row(&self, d: &DRAWITEMSTRUCT, rows: &[Entry], i: usize, accent: u32, ranked: bool) {
        let entry = rows.get(i);
        let titled = starts_group(rows, i, ranked);
        let selected = entry.is_some() && (d.itemState.0 & ODS_SELECTED.0) != 0;
        let px = |v: i32| self.px(v);
        let dc = d.hDC;
        let row = RECT { top: d.rcItem.top + if titled { px(GROUP_HEIGHT) } else { 0 }, ..d.rcItem };
        unsafe {
            FillRect(dc, &d.rcItem, self.background);
            let Some(e) = entry else { return };
            if selected {
                let inset = px(SELECTION_INSET);
                fill_round(dc, RECT { left: row.left + inset, right: row.right - inset, ..row }, px(SELECTION_RADIUS), SELECTION);
            }
            SetBkMode(dc, TRANSPARENT);
            if titled {
                let g = RECT { left: row.left + px(SQUARE_LEFT), top: d.rcItem.top, bottom: row.top - px(4), ..row };
                self.text(dc, e.kind.group_title(), self.group_font, TEXT4, g, DT_BOTTOM);
            }
            let fill = if selected { SELECTION } else { BACKGROUND };
            match e.kind {
                EntryKind::Window => self.window_row(dc, row, rows, i, accent, fill),
                EntryKind::Live | EntryKind::Unmanaged | EntryKind::Closed => {
                    let listed = rows[i + 1..].iter().take_while(|n| n.kind == EntryKind::Window).count();
                    self.entry_row(dc, row, e, selected, listed)
                }
            }
        }
    }

    /// A desktop or workspace row: square, title over line 2, tag at the right.
    /// Line 2 is, with windows: a chevron, then (collapsed) their icons, `+N`
    /// and the hit or path, or (`listed` > 0 window rows follow) the window
    /// count and path. Closed rows show the path only.
    unsafe fn entry_row(&self, dc: HDC, row: RECT, e: &Entry, selected: bool, listed: usize) {
        let expanded = listed > 0;
        let px = |v: i32| self.px(v);
        let closed = e.kind == EntryKind::Closed;
        if let Some(c) = e.color.filter(|_| e.kind != EntryKind::Unmanaged) {
            let top = (row.top + row.bottom - px(SQUARE)) / 2;
            let left = row.left + px(SQUARE_LEFT);
            let sq = RECT { left, top, right: left + px(SQUARE), bottom: top + px(SQUARE) };
            if closed {
                outline_round(dc, sq, px(SQUARE_RADIUS), px(2), c);
            } else {
                fill_round(dc, sq, px(SQUARE_RADIUS), c);
            }
        }
        let mut right = row.right - px(TEXT_RIGHT);
        if let Some(t) = tag(e) {
            let width = self.text_width(dc, &t, self.detail_font);
            self.text(dc, &t, self.detail_font, TEXT3, RECT { left: right - width, right, ..row }, DT_VCENTER);
            right -= width + px(LABEL_GAP);
        }
        let left = row.left + px(TEXT_LEFT);
        let title_font = if e.current { self.title_bold } else { self.title_font };
        let title = RECT { left, right, top: row.top + px(5), bottom: row.top + px(24) };
        self.text(dc, &e.title, title_font, if closed { CLOSED_TITLE } else { TEXT }, title, DT_END_ELLIPSIS);
        let colour = if closed { TEXT4 } else if selected { TEXT2 } else { TEXT3 };
        let mut r = RECT { left, right, top: row.top + px(24), bottom: row.bottom };
        let mut tail;
        if !closed && !e.windows.is_empty() {
            self.chevron(dc, RECT { right: r.left + px(CHEVRON_WIDTH), ..r }, expanded, TEXT4);
            r.left += px(CHEVRON_WIDTH);
            let sep = |t: String| if t.is_empty() { t } else { format!("  ·  {t}") };
            let path = if e.kind == EntryKind::Unmanaged { String::new() } else { e.path.clone() };
            if expanded {
                tail = windows_label(listed, e.windows.len());
                tail.push_str(&sep(path));
            } else {
                tail = String::new();
                let (shown, more) = chips(e.windows.len());
                for w in &e.windows[..shown] {
                    self.app_icon(dc, r.left, r, &w.app, selected, w.hwnd);
                    r.left += px(APP_ICON + APP_ICON_GAP);
                }
                let rest = match &e.hit {
                    Some(h) => format!("{}  ·  {}", h.title, h.app),
                    None => path,
                };
                if more > 0 {
                    tail = format!("+{more}");
                }
                tail.push_str(&sep(rest));
            }
        } else {
            tail = match (&e.hit, e.kind) {
                (Some(h), _) => format!("{}  ·  {}", h.title, h.app),
                (None, EntryKind::Unmanaged) => "Desktop".into(),
                (None, _) => e.path.clone(),
            };
        }
        self.text(dc, &tail, self.detail_font, colour, r, DT_END_ELLIPSIS);
    }

    /// A chevron at the left of `r`, vertically centred: down when
    /// `expanded`, else right.
    unsafe fn chevron(&self, dc: HDC, r: RECT, expanded: bool, colour: u32) {
        match self.chevron_font {
            Some(f) => self.text(dc, if expanded { CHEVRON_DOWN } else { CHEVRON_RIGHT }, f, colour, r, DT_VCENTER),
            None => self.text(dc, if expanded { "⌄" } else { "›" }, self.detail_font, colour, r, DT_VCENTER),
        }
    }

    /// A 14 px icon for window `hwnd` at `x`, centred in `line`; without one,
    /// a rounded tile with the first letter of `app`.
    unsafe fn app_icon(&self, dc: HDC, x: i32, line: RECT, app: &str, selected: bool, hwnd: i64) {
        let size = self.px(APP_ICON);
        let top = (line.top + line.bottom - size) / 2;
        match icons::cached(hwnd) {
            Some(icon) => {
                let _ = DrawIconEx(dc, x, top, icon, size, size, 0, None, DI_NORMAL);
            }
            None => {
                let tile = RECT { left: x, top, right: x + size, bottom: top + size };
                // The selection fill would hide a SELECTION tile.
                fill_round(dc, tile, self.px(SQUARE_RADIUS), if selected { DIVIDER } else { SELECTION });
                let letter = app.chars().next().map_or("?".to_string(), |c| c.to_uppercase().to_string());
                self.text(dc, &letter, self.detail_font, TEXT2, tile, DT_CENTER | DT_VCENTER);
            }
        }
    }

    /// A window row under its entry (`rows[i]`): tree lines in its
    /// workspace's faded colour, title, app label at the right. The window
    /// that was focused has a semibold title and `<App>*` in colour text.
    unsafe fn window_row(&self, dc: HDC, row: RECT, rows: &[Entry], i: usize, accent: u32, fill_colour: u32) {
        let px = |v: i32| self.px(v);
        let e = &rows[i];
        let parent = rows[..i].iter().rev().find(|p| p.kind != EntryKind::Window);
        let colour = parent.and_then(|p| p.color);
        let line = colour.map_or(DIVIDER, faded);
        let last = rows.get(i + 1).is_none_or(|n| n.kind != EntryKind::Window);
        let (x, mid, thin) = (row.left + px(TREE_X), (row.top + row.bottom) / 2, self.hairline());
        fill(dc, RECT { left: x, right: x + thin, top: row.top, bottom: if last { mid + thin } else { row.bottom } }, line);
        fill(dc, RECT { left: x, right: x + px(TICK), top: mid, bottom: mid + thin }, line);

        let (title, app) = window_parts_at(rows, i);
        let mut right = row.right - px(TEXT_RIGHT);
        if !app.is_empty() {
            let (label, label_colour) = if e.focused {
                (format!("{app}*"), colour_text(colour.unwrap_or(accent), fill_colour))
            } else {
                (app.to_string(), TEXT4)
            };
            let width = self.text_width(dc, &label, self.detail_font);
            self.text(dc, &label, self.detail_font, label_colour, RECT { left: right - width, right, ..row }, DT_VCENTER);
            right -= width + px(LABEL_GAP);
        }
        let font = if e.focused { self.window_bold } else { self.window_font };
        if let Target::Window { hwnd } = e.target {
            self.app_icon(dc, row.left + px(TEXT_LEFT), row, app, fill_colour == SELECTION, hwnd);
        }
        let r = RECT { left: row.left + px(TEXT_LEFT + APP_ICON + APP_ICON_GAP), right, ..row };
        self.text(dc, title, font, TEXT, r, DT_VCENTER | DT_END_ELLIPSIS);
    }

    unsafe fn text(&self, dc: HDC, s: &str, font: HFONT, colour: u32, mut r: RECT, align: DRAW_TEXT_FORMAT) {
        let old = SelectObject(dc, font);
        SetTextColor(dc, rgb(colour));
        draw_text(dc, s, &mut r, DT_SINGLELINE | DT_TOP | DT_LEFT | DT_NOPREFIX | align);
        SelectObject(dc, old);
    }

    unsafe fn text_width(&self, dc: HDC, s: &str, font: HFONT) -> i32 {
        extent(dc, font, s)
    }
}

/// `DrawTextW` for `s`; the only place palette text is drawn. Returns the text height, 0 for "".
/// `DrawTextW` reads the buffer pointer even with a zero count and an empty Rust buffer's
/// pointer is dangling, so an empty `s` crashes USER32.
pub(crate) unsafe fn draw_text(dc: HDC, s: &str, r: &mut RECT, format: DRAW_TEXT_FORMAT) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut buf: Vec<u16> = s.encode_utf16().collect();
    DrawTextW(dc, &mut buf, r, format)
}

/// The width of `s` in `font` on `dc`. `GetTextExtentPoint32W` is skipped for "" (same trap as `draw_text`).
unsafe fn extent(dc: HDC, font: HFONT, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let old = SelectObject(dc, font);
    let buf: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &buf, &mut size);
    SelectObject(dc, old);
    size.cx
}

impl Drop for Look {
    fn drop(&mut self) {
        unsafe {
            let fonts = [
                self.search_font,
                self.title_font,
                self.title_bold,
                self.window_font,
                self.window_bold,
                self.detail_font,
                self.group_font,
            ];
            for font in fonts.into_iter().chain(self.icon_font).chain(self.chevron_font) {
                let _ = DeleteObject(font);
            }
            for brush in [self.background, self.field] {
                let _ = DeleteObject(brush);
            }
        }
    }
}

unsafe fn fill(dc: HDC, r: RECT, colour: u32) {
    let brush = CreateSolidBrush(rgb(colour));
    FillRect(dc, &r, brush);
    let _ = DeleteObject(brush);
}

/// `r` filled in `colour` with corners of `radius`.
unsafe fn fill_round(dc: HDC, r: RECT, radius: i32, colour: u32) {
    let brush = CreateSolidBrush(rgb(colour));
    let pen = CreatePen(PS_SOLID, 1, rgb(colour));
    let (old_brush, old_pen) = (SelectObject(dc, brush), SelectObject(dc, pen));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, 2 * radius, 2 * radius);
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    let _ = DeleteObject(brush);
    let _ = DeleteObject(pen);
}

/// A `width`-thick outline just inside `r`, corners of `radius`.
unsafe fn outline_round(dc: HDC, r: RECT, radius: i32, width: i32, colour: u32) {
    let pen = CreatePen(PS_INSIDEFRAME, width, rgb(colour));
    let (old_brush, old_pen) = (SelectObject(dc, GetStockObject(NULL_BRUSH)), SelectObject(dc, pen));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, 2 * radius, 2 * radius);
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    let _ = DeleteObject(pen);
}

/// `N windows` (`1 window`), or `M of N windows` when only `listed` of the
/// `total` are shown.
fn windows_label(listed: usize, total: usize) -> String {
    let noun = if total == 1 { "window" } else { "windows" };
    if listed < total { format!("{listed} of {total} {noun}") } else { format!("{total} {noun}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::WindowHit;
    use windows::Win32::Graphics::Gdi::DEFAULT_GUI_FONT;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn draw_text_skips_an_empty_string() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut r = rect(0, 0, 100, 20);
            assert_eq!(draw_text(dc, "", &mut r, DT_SINGLELINE | DT_NOPREFIX), 0);
            assert!(draw_text(dc, "x", &mut r, DT_SINGLELINE | DT_NOPREFIX) > 0);
            let _ = DeleteDC(dc);
        }
    }

    #[test]
    fn extent_of_an_empty_string_is_zero() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let font = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
            assert_eq!(extent(dc, font, ""), 0);
            let _ = DeleteDC(dc);
        }
    }

    #[test]
    fn rgb_swaps_to_bgr() {
        assert_eq!(rgb(0x2D4F7C), COLORREF(0x7C4F2D));
    }

    const LIVE: (EntryKind, bool) = (EntryKind::Live, false);

    #[test]
    fn search_text_sits_right_of_the_magnifier_centred() {
        assert_eq!(search_text(rect(8, 8, 632, 48), 96), rect(44, 16, 620, 40));
    }

    #[test]
    fn height_follows_row_count() {
        let l = layout(96, &[LIVE; 3], Panels::None);
        assert_eq!(l.width, 640);
        assert_eq!(l.search, rect(8, 8, 632, 48));
        assert_eq!(l.list, rect(0, 56, 640, 56 + 3 * 44));
        assert_eq!(l.height, 56 + 3 * 44 + 32 + 8);
    }

    #[test]
    fn titled_rows_are_taller() {
        let l = layout(96, &[(EntryKind::Live, true), LIVE, (EntryKind::Closed, true)], Panels::None);
        assert_eq!(l.list.bottom - l.list.top, 3 * 44 + 2 * 28);
        assert_eq!(row_height(144, EntryKind::Live, true), 108);
    }

    #[test]
    fn windows_label_cases() {
        assert_eq!(windows_label(1, 1), "1 window");
        assert_eq!(windows_label(3, 3), "3 windows");
        assert_eq!(windows_label(1, 4), "1 of 4 windows");
    }

    #[test]
    fn window_rows_are_one_line() {
        assert_eq!(row_height(96, EntryKind::Window, false), 32);
        let l = layout(96, &[LIVE, (EntryKind::Window, false)], Panels::None);
        assert_eq!(l.list.bottom - l.list.top, 44 + 32);
    }

    #[test]
    fn no_rows_leaves_the_search_box_and_footer() {
        let l = layout(96, &[], Panels::None);
        assert_eq!(l.list.bottom - l.list.top, 0);
        assert_eq!(l.height, 8 + 40 + 8 + 32 + 8);
    }

    #[test]
    fn at_most_eight_rows_visible() {
        assert_eq!(layout(96, &[LIVE; 20], Panels::None), layout(96, &[LIVE; 8], Panels::None));
        assert!(layout(96, &[LIVE; 8], Panels::None) != layout(96, &[LIVE; 7], Panels::None));
        // A title on a row past the eighth adds nothing.
        let mut rows = [LIVE; 9];
        rows[8].1 = true;
        assert_eq!(layout(96, &rows, Panels::None), layout(96, &[LIVE; 8], Panels::None));
    }

    #[test]
    fn sizes_scale_with_dpi() {
        let l = layout(144, &[LIVE; 2], Panels::None);
        assert_eq!(l.width, 960);
        assert_eq!(l.list.bottom - l.list.top, 2 * 66);
    }

    #[test]
    fn placed_centred_in_upper_part_of_work_area() {
        assert_eq!(place(rect(0, 0, 1920, 1040), 640, 200), (640, 260));
        // Second monitor to the left, with a taskbar at its top.
        assert_eq!(place(rect(-1280, 40, 0, 1024), 640, 200), (-960, 40 + 246));
    }

    #[test]
    fn toast_is_320_by_82_with_path_and_shorter_without() {
        let l = toast_layout(true, true, 96, 1920);
        assert_eq!((l.width, l.height), (320, 82));
        let sq = l.square.unwrap();
        assert_eq!((sq.right - sq.left, sq.top), (14, 34));
        assert_eq!(l.name.left, 42);
        assert!(l.path.is_some());
        let l = toast_layout(false, false, 96, 1920);
        assert_eq!((l.width, l.height), (320, 66));
        assert_eq!((l.square, l.path, l.name.left), (None, None, 16));
    }

    #[test]
    fn toast_scales_and_fits_work_area() {
        assert_eq!(toast_layout(true, true, 144, 1920).height, 123);
        assert_eq!(toast_layout(true, true, 96, 200).width, 200);
    }

    fn entry(kind: EntryKind, current: bool, color: Option<u32>) -> Entry {
        Entry {
            target: Target::Desktop { guid: String::new() },
            kind,
            title: String::new(),
            search: String::new(),
            current,
            previous: false,
            windows: vec![],
            hit: None,
            focused: false,
            terminal_hwnd: None,
            color,
            pr: None,
            path: String::new(),
            first_desktop: false,
        }
    }

    #[test]
    fn accent_prefers_current_workspace_colour() {
        let es = [
            entry(EntryKind::Live, false, Some(0x111111)),
            entry(EntryKind::Live, true, Some(0x3355B5)),
        ];
        assert_eq!(accent(&es, 0x4C8DF6), 0x3355B5);
    }

    #[test]
    fn accent_falls_back_to_system() {
        let plain = [entry(EntryKind::Unmanaged, true, None), entry(EntryKind::Live, false, Some(0x111111))];
        assert_eq!(accent(&plain, 0x4C8DF6), 0x4C8DF6);
        assert_eq!(accent(&[], 0x123456), 0x123456);
    }

    #[test]
    fn hints_list_follow_right_and_collapse() {
        use crate::palette::RightAction::*;
        assert_eq!(
            hints(HintMode::List, Expand, false, false),
            [("↑↓", "Select"), ("Enter", "Open"), ("→", "Expand"), ("Esc", "Close")]
        );
        assert_eq!(
            hints(HintMode::List, Actions, true, true),
            [("↑↓", "Select"), ("Enter", "Open"), ("→", "Actions"), ("←", "Collapse"), ("Esc", "Clear")]
        );
        assert_eq!(hints(HintMode::List, Nothing, false, false), [("↑↓", "Select"), ("Enter", "Open"), ("Esc", "Close")]);
        assert_eq!(
            hints(HintMode::List, Nothing, true, false),
            [("↑↓", "Select"), ("Enter", "Open"), ("←", "Collapse"), ("Esc", "Close")]
        );
    }

    #[test]
    fn hints_menu() {
        use crate::palette::RightAction::*;
        assert_eq!(
            hints(HintMode::Menu { cascades: false }, Actions, true, false),
            [("↑↓", "Select"), ("Enter", "Run"), ("←", "Back"), ("Esc", "Back")]
        );
        assert_eq!(
            hints(HintMode::Menu { cascades: true }, Actions, true, false),
            [("↑↓", "Select"), ("→", "Open"), ("Enter", "Run"), ("←", "Back"), ("Esc", "Back")]
        );
    }

    #[test]
    fn hints_rename_follow_focus() {
        use crate::palette::RightAction::Nothing;
        let h = |f| hints(HintMode::Rename(f), Nothing, false, false);
        assert_eq!(h(RenameFocus::Field), [("Enter", "Save"), ("↑↓", "Move"), ("Esc", "Back")]);
        assert_eq!(h(RenameFocus::Back), [("Enter", "Back"), ("↓", "Name"), ("Esc", "Back")]);
        assert_eq!(h(RenameFocus::Button), [("Enter", "Save"), ("↑", "Name"), ("Esc", "Back")]);
    }

    #[test]
    fn rename_parts_stack_inside_the_panel() {
        let panel = rect(382, 56, 640, 56 + 210);
        let (back, field, button) = (rename_back(panel, 96), rename_field(panel, 96), rename_button(panel, 96));
        assert!(back.bottom <= field.top && field.bottom < button.top);
        assert_eq!(button.right, panel.right - 12);
        assert_eq!((back.left, back.right), (panel.left + 4, panel.right - 4));
        assert_eq!((button.right - button.left, button.bottom - button.top), (88, 32));
        for r in [back, field, button] {
            assert!(r.left > panel.left && r.right <= panel.right && r.top > panel.top && r.bottom <= panel.bottom - 12, "{r:?}");
        }
    }

    #[test]
    fn layout_has_footer_below_list() {
        let l = layout(96, &[LIVE; 2], Panels::None);
        assert_eq!(l.footer, rect(0, l.list.bottom, 640, l.list.bottom + 32));
        assert_eq!(l.height, l.list.bottom + 32 + 8);
        let empty = layout(96, &[], Panels::None);
        assert_eq!(empty.footer.bottom - empty.footer.top, 32);
        assert_eq!(empty.height, empty.list.bottom + 32 + 8);
    }

    fn win(left: i32, right: i32) -> RECT {
        rect(left, 0, right, 400)
    }

    #[test]
    fn cascade_widens_when_there_is_room() {
        assert_eq!(cascade(win(100, 740), rect(0, 0, 1920, 1080), 258), Cascade::Widen);
        assert_eq!(cascade(win(100, 740), rect(0, 0, 998, 1080), 258), Cascade::Widen);
    }

    #[test]
    fn cascade_shifts_at_the_right_edge() {
        assert_eq!(cascade(win(100, 740), rect(0, 0, 997, 1080), 258), Cascade::Shift);
        assert_eq!(cascade(win(3100, 3740), rect(1920, 0, 3840, 1080), 258), Cascade::Shift);
    }

    #[test]
    fn layout_two_widen_adds_a_panel_to_the_right() {
        let one = layout(96, &[LIVE], Panels::One);
        let two = layout(96, &[LIVE], Panels::Two(Cascade::Widen));
        assert_eq!(two.width, one.width + 258);
        assert_eq!((two.search, two.list, two.rows), (one.search, one.list, one.rows));
        assert_eq!(two.panel, one.panel);
        assert_eq!(two.move_to.unwrap().left, two.panel.unwrap().right);
        assert_eq!(two.move_to.unwrap().right, two.width);
        assert_eq!(two.footer.right, two.width);
    }

    #[test]
    fn layout_two_shift_moves_the_actions_panel_left() {
        let one = layout(96, &[LIVE], Panels::One);
        let two = layout(96, &[LIVE], Panels::Two(Cascade::Shift));
        assert_eq!(two.width, one.width);
        assert_eq!(two.move_to, one.panel);
        assert_eq!(two.panel.unwrap().right, two.move_to.unwrap().left);
        assert!(two.rows.right <= two.panel.unwrap().left);
        assert_eq!(layout(96, &[LIVE], Panels::None).panel, None);
    }

    #[test]
    fn hints_move_to() {
        assert_eq!(
            hints(HintMode::MoveTo, RightAction::Actions, true, false),
            [("↑↓", "Select"), ("Enter", "Move"), ("←", "Back"), ("Esc", "Back")]
        );
    }

    #[test]
    fn panel_rect_right_aligned_and_offset() {
        let list = rect(0, 56, 640, 226);
        assert_eq!(panel_rect(list, 96, 0), rect(382, 56, 640, 226));
        assert_eq!(panel_rect(list, 96, 258).left, 640);
        assert_eq!(panel_rect(list, 144, 0).left, 640 - 387);
    }

    #[test]
    fn slide_offset_finishes_after_150ms() {
        assert_eq!(slide_offset(150, 258, true, true), None);
        assert_eq!(slide_offset(400, 258, false, true), None);
        assert_eq!(slide_offset(0, 258, true, true), Some(258));
        assert_eq!(slide_offset(0, 258, false, true), Some(0));
    }

    #[test]
    fn slide_offset_eases_out() {
        let opening = slide_offset(75, 258, true, true).unwrap();
        assert!(opening < 258 / 2, "{opening}");
        let closing = slide_offset(75, 258, false, true).unwrap();
        assert!(closing > 258 / 2, "{closing}");
    }

    #[test]
    fn slide_offset_without_animation_is_immediate() {
        assert_eq!(slide_offset(0, 258, true, false), None);
        assert_eq!(slide_offset(0, 258, false, false), None);
    }

    #[test]
    fn slide_resumes_from_the_offset_it_reversed_at() {
        for (offset, opening) in [(0, true), (258, true), (100, true), (100, false), (200, false)] {
            let t = slide_elapsed(offset, 258, opening);
            let at = slide_offset(t, 258, opening, true).unwrap_or(if opening { 0 } else { 258 });
            assert!((at - offset).abs() <= 6, "{offset} {opening}: {t} ms gives {at}");
        }
    }

    #[test]
    fn layout_with_panel_min_height() {
        let l = layout(96, &[LIVE], Panels::One);
        assert!(l.list.bottom - l.list.top >= 210);
        assert_eq!(l.rows, rect(0, l.list.top, 382, l.list.bottom));
        assert_eq!(l.footer.top, l.list.bottom);
        // Tall enough already: only the rows narrow.
        let tall = layout(96, &[LIVE; 5], Panels::One);
        assert_eq!(tall.list, layout(96, &[LIVE; 5], Panels::None).list);
        assert_eq!(layout(96, &[LIVE], Panels::None).rows, layout(96, &[LIVE], Panels::None).list);
    }

    #[test]
    fn panel_parts_sit_inside_the_panel() {
        let panel = rect(382, 56, 640, 226);
        let field = rename_field(panel, 96);
        assert_eq!(field.bottom - field.top, 36);
        assert!(field.left > panel.left && field.right < panel.right && field.bottom < panel.bottom);
        let item = panel_item(panel, 96, 0);
        assert!(item.top >= panel.top && item.bottom <= panel.bottom);
        assert_eq!(panel_item(panel, 96, 1).top, item.bottom);
    }

    #[test]
    fn move_to_parts_stack_inside_the_panel() {
        let panel = rect(640, 56, 898, 56 + 210);
        let field = move_field(panel, 96);
        assert_eq!((field.left, field.right), (panel.left + 12, panel.right - 12));
        assert_eq!(field.bottom - field.top, 32);
        let (first, second) = (move_row(panel, 96, 0), move_row(panel, 96, 1));
        assert!(field.top > panel.top && field.bottom < first.top, "{field:?} {first:?}");
        assert_eq!((first.left, first.right), (panel.left + 4, panel.right - 4));
        assert_eq!((first.bottom - first.top, second.top), (40, first.bottom));
        assert_eq!(move_rows_view(panel, 96), panel.bottom - first.top);
        assert_eq!(move_row_height(144), 60);
        // Three rows fit at the panel's least height.
        assert!(move_rows_view(panel, 96) >= 3 * 40);
        assert_eq!(panel_edit(field, 96), rect(field.left + 10, field.top + 4, field.right - 12, field.top + 28));
    }

    #[test]
    fn window_parts_come_from_the_parent_workspace() {
        let mut ws = entry(EntryKind::Live, true, None);
        ws.windows = vec![WindowHit { hwnd: 7, label: "a  ·  Chrome".into(), title: "a".into(), app: "Chrome".into() }];
        let mut win = entry(EntryKind::Window, false, None);
        win.target = Target::Window { hwnd: 7 };
        win.title = "a  ·  Chrome".into();
        let rows = [ws, win];
        assert_eq!(window_parts_at(&rows, 1), ("a", "Chrome"));
        assert_eq!(window_parts_at(&rows[1..], 0), ("a  ·  Chrome", ""));
    }

    #[test]
    fn placed_inside_a_short_work_area() {
        assert_eq!(place(rect(0, 0, 800, 300), 640, 280), (80, 20));
    }
}
