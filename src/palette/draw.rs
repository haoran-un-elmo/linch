//! Palette look: fonts, DPI-scaled layout, the owner-drawn list rows, and the
//! window frame around them (search box and key-hint footer).
use windows::core::HSTRING;
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW,
    Ellipse, FillRect, GetStockObject, GetTextExtentPoint32W, GetTextFaceW, LineTo, MoveToEx,
    RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_BOTTOM, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_TOP, DT_VCENTER, FF_DONTCARE, FONT_WEIGHT, FW_NORMAL, FW_SEMIBOLD,
    HBRUSH, HDC, HFONT, NULL_BRUSH, OUT_DEFAULT_PRECIS, PS_INSIDEFRAME, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_SELECTED};

use super::theme::{
    colour_text, faded, BACKGROUND, BORDER, CLOSED_TITLE, DIVIDER, FIELD, SELECTION, TEXT, TEXT2,
    TEXT3, TEXT3B, TEXT4,
};
use super::{starts_group, tag, Entry, EntryKind, Target};

/// The accent when Windows reports none.
pub const SYSTEM_ACCENT: u32 = 0x4C8DF6;
pub const SEARCH_CUE: &str = "Search workspaces and windows";

// Sizes in px at 96 DPI.
const WIDTH: i32 = 640;
const PAD: i32 = 8;
const SEARCH_HEIGHT: i32 = 40;
const GAP: i32 = 8;
const GROUP_HEIGHT: i32 = 28;
const ROW_HEIGHT: i32 = 44;
/// Window and menu rows: one line.
const SHORT_ROW_HEIGHT: i32 = 32;
const FOOTER_HEIGHT: i32 = 32;
/// Rename mode's label above the search box, including its gap.
const LABEL_HEIGHT: i32 = 22;
const MAX_ROWS: usize = 8;
const SEARCH_RADIUS: i32 = 4;
const UNDERLINE: i32 = 2;
/// The search box's magnifier column, then its text.
const ICON_LEFT: i32 = 12;
const ICON_SIZE: i32 = 16;
const SEARCH_TEXT_LEFT: i32 = 36;
const SEARCH_TEXT_HEIGHT: i32 = 24;
/// Row parts, from the row's left edge: the workspace square, the tree line
/// through its centre, then the text column every row shares.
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
pub const TOAST_FONT: i32 = 20;
const TOAST_PAD_X: i32 = 24;
const TOAST_PAD_Y: i32 = 12;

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

/// Which keys the footer explains.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HintMode {
    List,
    Menu,
    Rename,
}

/// The footer's (key, what it does) pairs; `has_actions` is whether Right
/// would open the selected row's menu.
pub fn hints(mode: HintMode, has_actions: bool) -> &'static [(&'static str, &'static str)] {
    match (mode, has_actions) {
        (HintMode::List, true) => &[("↑↓", "Select"), ("Enter", "Open"), ("→", "Actions"), ("Esc", "Close")],
        (HintMode::List, false) => &[("↑↓", "Select"), ("Enter", "Open"), ("Esc", "Close")],
        (HintMode::Menu, _) => &[("Enter", "Run"), ("←", "Back"), ("Esc", "Close")],
        (HintMode::Rename, _) => &[("Enter", "Save"), ("←", "Back (at start)"), ("Esc", "Close")],
    }
}

/// Client-area geometry for a palette showing `rows` entries.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    /// Rename mode's label; empty when there is none.
    pub label: RECT,
    /// The search box's field; its EDIT sits inside at `search_text`.
    pub search: RECT,
    pub list: RECT,
    pub footer: RECT,
}

/// Height of one list row of `kind`; `titled` rows carry their group's title on top.
pub fn row_height(dpi: u32, kind: EntryKind, titled: bool) -> i32 {
    let base = match kind {
        EntryKind::Window | EntryKind::Menu => SHORT_ROW_HEIGHT,
        EntryKind::Live | EntryKind::Unmanaged | EntryKind::Closed => ROW_HEIGHT,
    };
    scale(base + if titled { GROUP_HEIGHT } else { 0 }, dpi)
}

/// The window keeps a fixed width; its height follows the rows, up to 8,
/// with the footer below them. `rows` has each row's kind and whether it
/// carries a group title; `labelled` puts the label above the search box.
pub fn layout(dpi: u32, rows: &[(EntryKind, bool)], labelled: bool) -> Layout {
    let px = |v: i32| scale(v, dpi);
    let width = px(WIDTH);
    let label_height = if labelled { px(LABEL_HEIGHT) } else { 0 };
    let label = RECT { left: px(PAD), top: px(PAD), right: width - px(PAD), bottom: px(PAD) + label_height };
    let search = RECT { top: label.bottom, bottom: label.bottom + px(SEARCH_HEIGHT), ..label };
    let top = search.bottom + px(GAP);
    let list = RECT {
        left: 0,
        top,
        right: width,
        bottom: top + rows.iter().take(MAX_ROWS).map(|&(k, t)| row_height(dpi, k, t)).sum::<i32>(),
    };
    let footer = RECT { top: list.bottom, bottom: list.bottom + px(FOOTER_HEIGHT), ..list };
    Layout { width, height: footer.bottom + px(PAD), label, search, list, footer }
}

/// Where the search EDIT goes inside the `search` field: right of the
/// magnifier, vertically centred.
pub fn search_text(search: RECT, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi);
    let top = (search.top + search.bottom - px(SEARCH_TEXT_HEIGHT)) / 2;
    RECT {
        left: search.left + px(SEARCH_TEXT_LEFT),
        right: search.right - px(TEXT_RIGHT),
        top,
        bottom: top + px(SEARCH_TEXT_HEIGHT),
    }
}

/// Top-left corner for a `width` x `height` window: centred horizontally in
/// the work area `work`, a quarter of the way down, kept inside it.
pub fn place(work: RECT, width: i32, height: i32) -> (i32, i32) {
    let x = work.left + (work.right - work.left - width) / 2;
    let y = (work.top + (work.bottom - work.top) / 4).min(work.bottom - height).max(work.top);
    (x, y)
}

/// Outer size of a toast whose text measures `text` (width, height in px at
/// `dpi`): padded, and no wider than `max_width`.
pub fn toast_size(text: (i32, i32), dpi: u32, max_width: i32) -> (i32, i32) {
    let (w, h) = text;
    ((w + 2 * scale(TOAST_PAD_X, dpi)).min(max_width), h + 2 * scale(TOAST_PAD_Y, dpi))
}

/// Segoe UI, `px` tall at 96 DPI, for `dpi`. The caller deletes it.
pub fn font(px: i32, dpi: u32) -> HFONT {
    face_font("Segoe UI", px, dpi, FW_NORMAL)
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

/// GDI objects for one DPI; deleted on drop.
pub struct Look {
    pub dpi: u32,
    pub search_font: HFONT,
    title_font: HFONT,
    title_bold: HFONT,
    window_font: HFONT,
    window_bold: HFONT,
    /// Details, tags, the footer and the rename label.
    pub detail_font: HFONT,
    group_font: HFONT,
    /// `None`: the magnifier is drawn with lines.
    icon_font: Option<HFONT>,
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
    /// the search field (magnifier, `accent` underline) and the footer.
    pub fn draw_frame(&self, dc: HDC, client: RECT, l: &Layout, accent: u32, hints: &[(&str, &str)]) {
        let px = |v: i32| self.px(v);
        unsafe {
            FillRect(dc, &client, self.background);
            SetBkMode(dc, TRANSPARENT);
            let s = l.search;
            fill_round(dc, s, px(SEARCH_RADIUS), FIELD);
            // Inset so the line stays inside the field's rounded corners.
            let underline = RECT { left: s.left + px(2), right: s.right - px(2), top: s.bottom - px(UNDERLINE), bottom: s.bottom };
            fill(dc, underline, accent);
            let icon = RECT { left: s.left + px(ICON_LEFT), right: s.left + px(ICON_LEFT + ICON_SIZE), ..s };
            match self.icon_font {
                Some(f) => self.text(dc, MAGNIFIER, f, TEXT3, icon, DT_CENTER | DT_VCENTER),
                None => self.magnifier_lines(dc, icon),
            }
            self.draw_footer(dc, l.footer, hints);
        }
    }

    /// A magnifier from a circle and a handle, for when no icon font exists.
    unsafe fn magnifier_lines(&self, dc: HDC, r: RECT) {
        let px = |v: i32| self.px(v);
        let (x, cy) = (r.left + px(2), (r.top + r.bottom) / 2);
        let pen = CreatePen(PS_SOLID, self.hairline(), rgb(TEXT3));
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
    /// group, then the row itself (selection fill, square or tree lines,
    /// title, detail or app label, tag). `rows` is empty or `i` past its end
    /// for an empty list's focus rectangle.
    pub fn draw_row(&self, d: &DRAWITEMSTRUCT, rows: &[Entry], i: usize, accent: u32) {
        let entry = rows.get(i);
        let titled = starts_group(rows, i);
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
                EntryKind::Menu => {
                    let t = RECT { left: row.left + px(TEXT_LEFT), right: row.right - px(TEXT_RIGHT), ..row };
                    self.text(dc, &e.title, self.title_font, TEXT, t, DT_VCENTER | DT_END_ELLIPSIS);
                }
                EntryKind::Live | EntryKind::Unmanaged | EntryKind::Closed => self.entry_row(dc, row, e, selected),
            }
        }
    }

    /// A desktop or workspace row: square, title over detail, tag at the right.
    unsafe fn entry_row(&self, dc: HDC, row: RECT, e: &Entry, selected: bool) {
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
        let detail = match (&e.hit, e.kind) {
            (Some(h), _) => format!("{}  ·  {}", h.title, h.app),
            (None, EntryKind::Unmanaged) => "Desktop".into(),
            (None, _) => e.path.clone(),
        };
        let colour = if closed { TEXT4 } else if selected { TEXT2 } else { TEXT3 };
        let r = RECT { left, right, top: row.top + px(24), bottom: row.bottom };
        self.text(dc, &detail, self.detail_font, colour, r, DT_END_ELLIPSIS);
    }

    /// A window row under the current entry (`rows[i]`): tree lines in its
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

        // The row's own title is `title  ·  app`; the parent's windows hold the parts.
        let window = parent.and_then(|p| p.windows.iter().find(|w| e.target == Target::Window { hwnd: w.hwnd }));
        let (title, app) = window.map_or((e.title.as_str(), ""), |w| (w.title.as_str(), w.app.as_str()));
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
        let r = RECT { left: row.left + px(TEXT_LEFT), right, ..row };
        self.text(dc, title, font, TEXT, r, DT_VCENTER | DT_END_ELLIPSIS);
    }

    unsafe fn text(&self, dc: HDC, s: &str, font: HFONT, colour: u32, mut r: RECT, align: DRAW_TEXT_FORMAT) {
        let old = SelectObject(dc, font);
        SetTextColor(dc, rgb(colour));
        let mut buf: Vec<u16> = s.encode_utf16().collect();
        DrawTextW(dc, &mut buf, &mut r, DT_SINGLELINE | DT_TOP | DT_LEFT | DT_NOPREFIX | align);
        SelectObject(dc, old);
    }

    unsafe fn text_width(&self, dc: HDC, s: &str, font: HFONT) -> i32 {
        let old = SelectObject(dc, font);
        let buf: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &buf, &mut size);
        SelectObject(dc, old);
        size.cx
    }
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
            for font in fonts.into_iter().chain(self.icon_font) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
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
        let l = layout(96, &[LIVE; 3], false);
        assert_eq!(l.width, 640);
        assert_eq!(l.search, rect(8, 8, 632, 48));
        assert_eq!(l.list, rect(0, 56, 640, 56 + 3 * 44));
        assert_eq!(l.height, 56 + 3 * 44 + 32 + 8);
    }

    #[test]
    fn titled_rows_are_taller() {
        let l = layout(96, &[(EntryKind::Live, true), LIVE, (EntryKind::Closed, true)], false);
        assert_eq!(l.list.bottom - l.list.top, 3 * 44 + 2 * 28);
        assert_eq!(row_height(144, EntryKind::Live, true), 108);
    }

    #[test]
    fn window_and_menu_rows_are_one_line() {
        assert_eq!(row_height(96, EntryKind::Window, false), 32);
        assert_eq!(row_height(96, EntryKind::Menu, true), 32 + 28);
        let l = layout(96, &[LIVE, (EntryKind::Window, false)], false);
        assert_eq!(l.list.bottom - l.list.top, 44 + 32);
    }

    #[test]
    fn label_pushes_the_search_box_down() {
        let l = layout(96, &[], true);
        assert_eq!(l.label, rect(8, 8, 632, 30));
        assert_eq!(l.search, rect(8, 30, 632, 70));
        assert_eq!(l.height, 8 + 22 + 40 + 8 + 32 + 8);
        let l = layout(96, &[], false);
        assert_eq!(l.label.bottom, l.label.top);
    }

    #[test]
    fn no_rows_leaves_the_search_box_and_footer() {
        let l = layout(96, &[], false);
        assert_eq!(l.list.bottom - l.list.top, 0);
        assert_eq!(l.height, 8 + 40 + 8 + 32 + 8);
    }

    #[test]
    fn at_most_eight_rows_visible() {
        assert_eq!(layout(96, &[LIVE; 20], false), layout(96, &[LIVE; 8], false));
        assert!(layout(96, &[LIVE; 8], false) != layout(96, &[LIVE; 7], false));
        // A title on a row past the eighth adds nothing.
        let mut rows = [LIVE; 9];
        rows[8].1 = true;
        assert_eq!(layout(96, &rows, false), layout(96, &[LIVE; 8], false));
    }

    #[test]
    fn sizes_scale_with_dpi() {
        let l = layout(144, &[LIVE; 2], false);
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
    fn toast_pads_text_and_scales() {
        assert_eq!(toast_size((100, 27), 96, 1920), (148, 51));
        assert_eq!(toast_size((150, 40), 144, 1920), (150 + 72, 40 + 36));
    }

    #[test]
    fn toast_no_wider_than_work_area() {
        assert_eq!(toast_size((3000, 27), 96, 1920), (1920, 51));
    }

    fn entry(kind: EntryKind, current: bool, color: Option<u32>) -> Entry {
        Entry {
            target: Target::Desktop { guid: String::new() },
            kind,
            title: String::new(),
            detail: String::new(),
            search: String::new(),
            current,
            windows: vec![],
            hit: None,
            focused: false,
            terminal_hwnd: None,
            color,
            pr: None,
            path: String::new(),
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
    fn hints_list_with_and_without_actions() {
        assert_eq!(
            hints(HintMode::List, true),
            [("↑↓", "Select"), ("Enter", "Open"), ("→", "Actions"), ("Esc", "Close")]
        );
        assert_eq!(hints(HintMode::List, false), [("↑↓", "Select"), ("Enter", "Open"), ("Esc", "Close")]);
    }

    #[test]
    fn hints_menu() {
        assert_eq!(hints(HintMode::Menu, true), [("Enter", "Run"), ("←", "Back"), ("Esc", "Close")]);
    }

    #[test]
    fn hints_rename() {
        assert_eq!(
            hints(HintMode::Rename, false),
            [("Enter", "Save"), ("←", "Back (at start)"), ("Esc", "Close")]
        );
    }

    #[test]
    fn layout_has_footer_below_list() {
        let l = layout(96, &[LIVE; 2], false);
        assert_eq!(l.footer, rect(0, l.list.bottom, 640, l.list.bottom + 32));
        assert_eq!(l.height, l.list.bottom + 32 + 8);
        let empty = layout(96, &[], false);
        assert_eq!(empty.footer.bottom - empty.footer.top, 32);
        assert_eq!(empty.height, empty.list.bottom + 32 + 8);
    }

    #[test]
    fn placed_inside_a_short_work_area() {
        assert_eq!(place(rect(0, 0, 800, 300), 640, 280), (80, 20));
    }
}
