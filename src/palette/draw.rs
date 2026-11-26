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
const DETAIL: u32 = 0xA0A0A0;
const SELECTION: u32 = 0x2D4F7C;
const CLOSED_TITLE: u32 = 0x8A8A8A;
const CURRENT_MARK: u32 = 0x6FCF97;

// Sizes in px at 96 DPI.
const WIDTH: i32 = 640;
const PAD: i32 = 10;
const SEARCH_HEIGHT: i32 = 32;
const GAP: i32 = 6;
pub const ROW_HEIGHT: i32 = 44;
const MAX_ROWS: usize = 8;
const TEXT_INSET: i32 = 12;
const SEARCH_FONT: i32 = 20;
const TITLE_FONT: i32 = 15;
const DETAIL_FONT: i32 = 12;
/// Left gutter on every row for the current-desktop check mark, so titles stay aligned.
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
    pub search: RECT,
    pub list: RECT,
}

/// The window keeps a fixed width; its height follows the row count, up to 8 rows.
pub fn layout(dpi: u32, rows: usize) -> Layout {
    let px = |v: i32| scale(v, dpi);
    let width = px(WIDTH);
    let search = RECT {
        left: px(PAD),
        top: px(PAD),
        right: width - px(PAD),
        bottom: px(PAD + SEARCH_HEIGHT),
    };
    let top = search.bottom + px(GAP);
    let list = RECT {
        left: 0,
        top,
        right: width,
        bottom: top + px(ROW_HEIGHT) * rows.min(MAX_ROWS) as i32,
    };
    let height = if rows == 0 { search.bottom } else { list.bottom } + px(PAD);
    Layout { width, height, search, list }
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
    unsafe {
        CreateFontW(
            -scale(px, dpi),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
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
    detail_font: HFONT,
    pub background: HBRUSH,
    selection: HBRUSH,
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
                background: CreateSolidBrush(rgb(BACKGROUND)),
                selection: CreateSolidBrush(rgb(SELECTION)),
            }
        }
    }

    /// Paints one list row: title line, then a smaller detail line.
    /// `entry` is `None` for an empty list's focus rectangle.
    pub fn draw_row(&self, d: &DRAWITEMSTRUCT, entry: Option<&Entry>) {
        let selected = entry.is_some() && (d.itemState.0 & ODS_SELECTED.0) != 0;
        let brush = if selected { self.selection } else { self.background };
        unsafe {
            FillRect(d.hDC, &d.rcItem, brush);
            let Some(e) = entry else { return };
            SetBkMode(d.hDC, TRANSPARENT);
            let inset = scale(TEXT_INSET, self.dpi);
            let gutter = d.rcItem.left + inset;
            let mut r = RECT {
                left: gutter + scale(MARK_WIDTH, self.dpi),
                right: d.rcItem.right - inset,
                top: d.rcItem.top + scale(5, self.dpi),
                bottom: d.rcItem.bottom,
            };
            let title = if e.kind == EntryKind::Closed { CLOSED_TITLE } else { TEXT };
            if e.current {
                let mut m = RECT { left: gutter, right: r.left, ..r };
                self.text(d, "\u{2713}", self.title_font, CURRENT_MARK, &mut m, DT_LEFT);
            }
            self.text(d, &e.title, self.title_font, title, &mut r, DT_END_ELLIPSIS);
            r.right = d.rcItem.right - inset;
            r.top = d.rcItem.top + scale(25, self.dpi);
            self.text(d, &e.detail, self.detail_font, DETAIL, &mut r, DT_END_ELLIPSIS);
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
            for font in [self.search_font, self.title_font, self.detail_font] {
                let _ = DeleteObject(font);
            }
            for brush in [self.background, self.selection] {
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

    #[test]
    fn height_follows_row_count() {
        let l = layout(96, 3);
        assert_eq!(l.width, 640);
        assert_eq!(l.search, rect(10, 10, 630, 42));
        assert_eq!(l.list, rect(0, 48, 640, 48 + 3 * 44));
        assert_eq!(l.height, 48 + 3 * 44 + 10);
    }

    #[test]
    fn no_rows_leaves_only_the_search_box() {
        let l = layout(96, 0);
        assert_eq!(l.list.bottom - l.list.top, 0);
        assert_eq!(l.height, 10 + 32 + 10);
    }

    #[test]
    fn at_most_eight_rows_visible() {
        assert_eq!(layout(96, 20), layout(96, 8));
        assert!(layout(96, 8) != layout(96, 7));
    }

    #[test]
    fn sizes_scale_with_dpi() {
        let l = layout(144, 2);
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
