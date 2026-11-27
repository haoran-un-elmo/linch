//! Palette look: colours, fonts, DPI-scaled layout and owner-drawn rows.
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, SelectObject, SetBkMode,
    SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DT_END_ELLIPSIS,
    DT_NOPREFIX, DT_LEFT, DT_SINGLELINE, DT_TOP, DRAW_TEXT_FORMAT, FF_DONTCARE, FW_NORMAL, HBRUSH, HFONT, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_SELECTED};

use super::{Entry, EntryKind};

pub const BACKGROUND: u32 = 0x1F1F1F;
pub const TEXT: u32 = 0xE8E8E8;
pub const DETAIL: u32 = 0xA0A0A0;
const SELECTION: u32 = 0x2D4F7C;
const CLOSED_TITLE: u32 = 0x8A8A8A;
const CURRENT_MARK: u32 = 0x6FCF97;
const GROUP_TITLE: u32 = 0xFFFFFF;
const SEPARATOR: u32 = 0x3C3C3C;

// Sizes in px at 96 DPI.
const WIDTH: i32 = 640;
const PAD: i32 = 10;
const SEARCH_HEIGHT: i32 = 32;
const GAP: i32 = 6;
pub const ROW_HEIGHT: i32 = 44;
/// Window and menu rows: one line.
const SHORT_ROW_HEIGHT: i32 = 28;
/// Rename mode's label above the search box, including its gap.
const LABEL_HEIGHT: i32 = 22;
const MAX_ROWS: usize = 8;
const TEXT_INSET: i32 = 12;
const SEARCH_FONT: i32 = 20;
const TITLE_FONT: i32 = 15;
const DETAIL_FONT: i32 = 12;
/// Group title: italic, about 0.65x the row title, in the check-mark column,
/// in extra height on top of its group's first row.
const GROUP_FONT: i32 = 10;
const GROUP_HEIGHT: i32 = 18;
const GROUP_TEXT_TOP: i32 = 6;
/// Left gutter on every row for the current-desktop check mark, so titles
/// stay aligned. Window rows are indented by one more, for the focus arrow.
const MARK_WIDTH: i32 = 22;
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

/// Client-area geometry for a palette showing `rows` entries.
#[derive(Debug, PartialEq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    /// Rename mode's label; empty when there is none.
    pub label: RECT,
    pub search: RECT,
    pub list: RECT,
}

/// Height of one list row of `kind`; `titled` rows carry their group's title on top.
pub fn row_height(dpi: u32, kind: EntryKind, titled: bool) -> i32 {
    let base = match kind {
        EntryKind::Window | EntryKind::Menu => SHORT_ROW_HEIGHT,
        EntryKind::Live | EntryKind::Unmanaged | EntryKind::Closed => ROW_HEIGHT,
    };
    scale(base + if titled { GROUP_HEIGHT } else { 0 }, dpi)
}

/// The window keeps a fixed width; its height follows the rows, up to 8.
/// `rows` has each row's kind and whether it carries a group title;
/// `labelled` puts the label above the search box.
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
    let height = if rows.is_empty() { search.bottom } else { list.bottom } + px(PAD);
    Layout { width, height, label, search, list }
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
    styled_font(px, dpi, false)
}

/// `font`, optionally italic.
fn styled_font(px: i32, dpi: u32, italic: bool) -> HFONT {
    unsafe {
        CreateFontW(
            -scale(px, dpi),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            italic as u32,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            FF_DONTCARE.0 as u32,
            w!("Segoe UI"),
        )
    }
}

/// GDI objects for one DPI; deleted on drop.
pub struct Look {
    pub dpi: u32,
    pub search_font: HFONT,
    title_font: HFONT,
    /// Also the rename label's font.
    pub detail_font: HFONT,
    group_font: HFONT,
    pub background: HBRUSH,
    selection: HBRUSH,
    separator: HBRUSH,
}

impl Look {
    pub fn new(dpi: u32) -> Self {
        let font = |px: i32| font(px, dpi);
        unsafe {
            Look {
                dpi,
                search_font: font(SEARCH_FONT),
                title_font: font(TITLE_FONT),
                detail_font: font(DETAIL_FONT),
                group_font: styled_font(GROUP_FONT, dpi, true),
                background: CreateSolidBrush(rgb(BACKGROUND)),
                selection: CreateSolidBrush(rgb(SELECTION)),
                separator: CreateSolidBrush(rgb(SEPARATOR)),
            }
        }
    }

    /// Paints one list row: title line, then a smaller detail line; `titled`
    /// rows first draw their group's title above, outside the selection, and
    /// below the top row a thin line over it. Window and menu rows are the
    /// title line alone; a window row is indented, with an arrow if focused.
    /// `entry` is `None` for an empty list's focus rectangle.
    pub fn draw_row(&self, d: &DRAWITEMSTRUCT, entry: Option<&Entry>, titled: bool) {
        let selected = entry.is_some() && (d.itemState.0 & ODS_SELECTED.0) != 0;
        let px = |v: i32| scale(v, self.dpi);
        let row = RECT { top: d.rcItem.top + if titled { px(GROUP_HEIGHT) } else { 0 }, ..d.rcItem };
        unsafe {
            FillRect(d.hDC, &d.rcItem, self.background);
            if selected {
                FillRect(d.hDC, &row, self.selection);
            }
            let Some(e) = entry else { return };
            SetBkMode(d.hDC, TRANSPARENT);
            let inset = px(TEXT_INSET);
            let gutter = d.rcItem.left + inset;
            if titled && d.itemID > 0 {
                let line = RECT { left: gutter, right: d.rcItem.right - inset, top: d.rcItem.top, bottom: d.rcItem.top + px(1).max(1) };
                FillRect(d.hDC, &line, self.separator);
            }
            if titled {
                let mut g = RECT { left: gutter, right: d.rcItem.right - inset, top: d.rcItem.top + px(GROUP_TEXT_TOP), bottom: row.top };
                self.text(d, e.kind.group_title(), self.group_font, GROUP_TITLE, &mut g, DT_LEFT);
            }
            let window = e.kind == EntryKind::Window;
            let mark_left = if window { gutter + px(MARK_WIDTH) } else { gutter };
            let mut r = RECT {
                left: mark_left + px(MARK_WIDTH),
                right: d.rcItem.right - inset,
                top: row.top + px(5),
                bottom: d.rcItem.bottom,
            };
            let title = if e.kind == EntryKind::Closed { CLOSED_TITLE } else { TEXT };
            let mark = if e.current { Some("\u{2713}") } else if e.focused { Some("\u{27A1}") } else { None };
            if let Some(mark) = mark {
                let mut m = RECT { left: mark_left, right: r.left, ..r };
                self.text(d, mark, self.title_font, CURRENT_MARK, &mut m, DT_LEFT);
            }
            self.text(d, &e.title, self.title_font, title, &mut r, DT_END_ELLIPSIS);
            if matches!(e.kind, EntryKind::Window | EntryKind::Menu) {
                return;
            }
            r.right = d.rcItem.right - inset;
            r.top = row.top + px(25);
            self.text(d, e.hit.as_ref().map_or(&e.detail, |h| &h.label), self.detail_font, DETAIL, &mut r, DT_END_ELLIPSIS);
        }
    }

    unsafe fn text(&self, d: &DRAWITEMSTRUCT, s: &str, font: HFONT, colour: u32, r: &mut RECT, align: DRAW_TEXT_FORMAT) {
        let old = SelectObject(d.hDC, font);
        SetTextColor(d.hDC, rgb(colour));
        let mut buf: Vec<u16> = s.encode_utf16().collect();
        DrawTextW(d.hDC, &mut buf, r, DT_SINGLELINE | DT_TOP | DT_NOPREFIX | align);
        SelectObject(d.hDC, old);
    }
}

impl Drop for Look {
    fn drop(&mut self) {
        unsafe {
            for font in [self.search_font, self.title_font, self.detail_font, self.group_font] {
                let _ = DeleteObject(font);
            }
            for brush in [self.background, self.selection, self.separator] {
                let _ = DeleteObject(brush);
            }
        }
    }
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
    fn height_follows_row_count() {
        let l = layout(96, &[LIVE; 3], false);
        assert_eq!(l.width, 640);
        assert_eq!(l.search, rect(10, 10, 630, 42));
        assert_eq!(l.list, rect(0, 48, 640, 48 + 3 * 44));
        assert_eq!(l.height, 48 + 3 * 44 + 10);
    }

    #[test]
    fn titled_rows_are_taller() {
        let l = layout(96, &[(EntryKind::Live, true), LIVE, (EntryKind::Closed, true)], false);
        assert_eq!(l.list.bottom - l.list.top, 3 * 44 + 2 * 18);
        assert_eq!(row_height(144, EntryKind::Live, true), 93);
    }

    #[test]
    fn window_and_menu_rows_are_one_line() {
        assert_eq!(row_height(96, EntryKind::Window, false), 28);
        assert_eq!(row_height(96, EntryKind::Menu, true), 28 + 18);
        let l = layout(96, &[LIVE, (EntryKind::Window, false)], false);
        assert_eq!(l.list.bottom - l.list.top, 44 + 28);
    }

    #[test]
    fn label_pushes_the_search_box_down() {
        let l = layout(96, &[], true);
        assert_eq!(l.label, rect(10, 10, 630, 32));
        assert_eq!(l.search, rect(10, 32, 630, 64));
        assert_eq!(l.height, 10 + 22 + 32 + 10);
        let l = layout(96, &[], false);
        assert_eq!(l.label.bottom, l.label.top);
    }

    #[test]
    fn no_rows_leaves_only_the_search_box() {
        let l = layout(96, &[], false);
        assert_eq!(l.list.bottom - l.list.top, 0);
        assert_eq!(l.height, 10 + 32 + 10);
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

    #[test]
    fn placed_inside_a_short_work_area() {
        assert_eq!(place(rect(0, 0, 800, 300), 640, 280), (80, 20));
    }
}
