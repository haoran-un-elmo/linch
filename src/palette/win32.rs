//! The palette UI thread: a hidden topmost popup with a search box and an
//! owner-drawn list, shown by the Win+Alt+Space hotkey and hidden, never
//! destroyed, between uses. Modes: List; Menu and Rename, a side panel over
//! the list's right (`panel_key`); MoveTo, a second panel cascading beside
//! the menu (`open_move_to`). Esc steps back a mode, then hides. The thread
//! also owns the switch toast and reaches the daemon worker only via
//! `Dispatch`, which blocks without pumping messages (see `switch`).
use std::cell::{Cell, RefCell};
use std::sync::Once;
use std::thread::LocalKey;
use std::time::Instant;

use windows::core::{w, Error, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetColorizationColor, DwmSetWindowAttribute, DWMWA_BORDER_COLOR,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, GetDC, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
    MonitorFromWindow, ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_NOPREFIX,
    DT_SINGLELINE, HDC, HFONT, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    SetWindowTheme, DRAWITEMSTRUCT, EM_GETRECT, EM_GETSEL, EM_SETCUEBANNER, EM_SETREADONLY,
    EM_SETSEL, MEASUREITEMSTRUCT,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_WIN, VIRTUAL_KEY,
    VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DisableProcessWindowsGhosting,
    DispatchMessageW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    HideCaret, KillTimer, LoadCursorW, MoveWindow, PeekMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowCaret, ShowWindow,
    SystemParametersInfoW, TranslateMessage, EN_CHANGE, ES_AUTOHSCROLL, GWLP_WNDPROC,
    GWL_EXSTYLE, HWND_TOP, HWND_TOPMOST, IDC_ARROW, LBS_NOINTEGRALHEIGHT, LBS_OWNERDRAWVARIABLE,
    LB_ADDSTRING, LB_GETCURSEL, LB_GETTOPINDEX, LB_ITEMFROMPOINT, LB_RESETCONTENT, LB_SETCURSEL, LB_SETTOPINDEX, LWA_ALPHA,
    MB_ICONWARNING, MSG, PM_REMOVE, SPI_GETCLIENTAREAANIMATION, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED,
    WM_DRAWITEM, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_KEYFIRST, WM_KEYLAST, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MOUSEFIRST, WM_MOUSELAST, WM_PAINT, WM_SETFOCUS, WM_SETFONT,
    WM_TIMER,
    WNDCLASSEXW, WNDPROC, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};

use super::draw::{
    accent, cascade, draw_text, hints, layout, move_field, move_row, move_row_height, move_rows_view, panel_edit,
    panel_item, panel_rect, place, rename_back, rename_button, rename_field, rgb, row_height, scale, search_text,
    slide_elapsed, slide_offset, window_parts_at, Cascade, HintMode, Layout, Look, Panels, PanelView, RenameFocus,
    FILTER_CUE, PANEL_WIDTH, SEARCH_CUE, SYSTEM_ACCENT,
};
use super::icons;
use super::theme::{BACKGROUND, BORDER, FIELD, TEXT, TEXT4};
use super::{
    chips, collapses, initial_selection, is_expanded, parent_of, is_ranked, menu_for, pick_rows, right_action, rows, RightAction, starts_group, tab_target, toast, Entry, EntryKind, Expansion, MenuItem,
    Target,
};
use crate::daemon::{log, set_hotkey_status, Dispatch};
use crate::ipc::Request;
use crate::winsys::{RealWinSys, WinSys};

const HOTKEY_ID: i32 = 1;
const CLASS: PCWSTR = w!("linch-palette");
const PANEL_CLASS: PCWSTR = w!("linch-panel");
/// No `WS_BORDER`: DWM draws the border and rounds the corners. Children
/// are clipped so repainting the frame does not flicker them.
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_CLIPCHILDREN.0);
/// Layered so `switch` can make it invisible without hiding it.
const EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0);
/// The slide timers of the side panel and the `Move to` panel, and their
/// frame interval.
const PANEL_TIMER: usize = 1;
const MOVE_TIMER: usize = 2;
const FRAME_MS: u32 = 16;

struct Palette {
    dispatch: Dispatch,
    hwnd: HWND,
    search: HWND,
    /// The side panel's window, over the right of the list while it shows.
    panel_window: HWND,
    /// The rename field, over the panel's field in Rename mode, and disabled
    /// while that panel slides out.
    rename: HWND,
    /// The `Move to` panel's window, right of the side panel while it shows.
    move_panel: HWND,
    /// The `Move to` filter field, over that panel's field, and disabled
    /// while it slides out.
    filter: HWND,
    list: HWND,
    look: Look,
    /// Where `show_rows` last put the children; `paint` draws around them.
    layout: Layout,
    /// The Windows accent, read on each show; `accent` prefers the current
    /// workspace's colour.
    system_accent: u32,
    /// The search box's cue is painted by `search_proc`, as the EDIT does not
    /// support `EM_SETCUEBANNER` (no comctl32 v6 manifest).
    paints_cue: bool,
    /// Whether the search box was empty at its last `EN_CHANGE`.
    search_empty: bool,
    /// From the last `Entries` request.
    entries: Vec<Entry>,
    /// The list's rows: `rows` of `entries` for the search box.
    shown: Vec<Entry>,
    /// Whether `shown` has no group titles: ranked by match quality.
    ranked: bool,
    /// Rows the user expanded or collapsed by hand; reset on show and on each query change.
    expansion: Expansion,
    /// The foreground window when the hotkey was pressed.
    focused: Option<i64>,
    /// Which control takes keys. Set at once on open and close; the panel
    /// only follows it on screen.
    mode: Mode,
    /// The side panel, while open or sliding out.
    panel: Option<Panel>,
    /// How far right of its open position the panel is, in px.
    offset: i32,
    slide: Option<Slide>,
    /// The `Move to` panel, while open or sliding out; its offset and slide
    /// as the side panel's.
    move_to: Option<MoveTo>,
    move_offset: i32,
    move_slide: Option<Slide>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// Rows filtered by the search box, which has the focus.
    List,
    /// The panel lists a workspace's or window's actions; the palette window
    /// takes keys and the search box is read-only.
    Menu,
    /// The panel's rename field has the focus; the search box is read-only.
    Rename,
    /// The `Move to` panel's filter field has the focus; the side panel keeps
    /// showing the window's menu, and the search box is read-only.
    MoveTo,
}

/// What the side panel acts on and shows. The list keeps its rows and
/// selection (on `row`) underneath.
struct Panel {
    /// `Menu`, `Rename`, or `MoveTo` while the `Move to` panel is open beside
    /// the menu.
    mode: Mode,
    /// The row Right was pressed on.
    row: Entry,
    items: Vec<MenuItem>,
    /// The selected item in `items`.
    item: usize,
    view: PanelView,
    /// A rename form opened from the workspace menu; Back returns to the menu.
    from_menu: bool,
}

impl Panel {
    /// Turns a workspace menu into its rename form, in place.
    fn rename_from_menu(&mut self) {
        self.mode = Mode::Rename;
        self.view = rename_view(&self.row);
        self.from_menu = true;
    }

    /// Selects `item`, if the panel offers it.
    fn select(&mut self, item: MenuItem) {
        self.item = self.items.iter().position(|&i| i == item).unwrap_or(self.item);
    }

    /// A window menu with the `Move to` panel opening beside it: the menu
    /// stays on show with `Move to workspace` selected.
    fn move_to_from_menu(&mut self) {
        self.mode = Mode::MoveTo;
        self.select(MenuItem::MoveToWorkspace);
    }
}

/// The `Move to` panel: the window it moves and the targets it can go to
/// (the first desktop, then live workspaces), filtered by the panel's own
/// field.
struct MoveTo {
    hwnd: i64,
    /// The window's own row (workspace or first desktop), left out of `rows`.
    exclude: Option<Target>,
    /// How the panel fits beside the menu, fixed while it shows.
    cascade: Cascade,
    filter: String,
    rows: Vec<Entry>,
    selected: usize,
    /// The first visible row.
    top: usize,
}

impl MoveTo {
    /// For window row `rows[i]`, leaving out its parent row. No rows until
    /// `set_filter`.
    fn for_row(rows: &[Entry], i: usize, cascade: Cascade) -> Option<MoveTo> {
        let Target::Window { hwnd } = rows.get(i)?.target else { return None };
        let parent = parent_of(rows, i).map(|p| &rows[p]);
        let exclude = parent.map(|e| e.target.clone());
        Some(MoveTo { hwnd, exclude, cascade, filter: String::new(), rows: vec![], selected: 0, top: 0 })
    }

    /// Lists `pick_rows` of `entries` for `filter`, the first selected.
    fn set_filter(&mut self, entries: &[Entry], filter: &str) {
        self.filter = filter.to_string();
        self.rows = pick_rows(entries, filter, self.exclude.as_ref());
        self.selected = 0;
        self.top = 0;
    }

    /// Moves the selection one row, stopping at either end, and scrolls to
    /// keep a row of margin in a `view` px tall list of `row_height` rows
    /// (`scroll_top`). False when the selection did not move.
    fn step(&mut self, down: bool, row_height: i32, view: i32) -> bool {
        let Some(i) = moved(Some(self.selected), down, self.rows.len()) else { return false };
        if i == self.selected {
            return false;
        }
        self.selected = i;
        self.top = scroll_top(i, self.top, &vec![row_height; self.rows.len()], view);
        true
    }
}

/// A running slide of the panel, in or out.
#[derive(Clone, Copy)]
struct Slide {
    start: Instant,
    /// Milliseconds already done: a reversed slide starts part way.
    skip: u32,
    opening: bool,
    /// Off when Windows' animation effects are off: the panel jumps.
    animate: bool,
}

impl Slide {
    fn elapsed_ms(&self) -> u32 {
        let ms = u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.skip.saturating_add(ms)
    }
}

thread_local! {
    static PALETTE: RefCell<Option<Palette>> = const { RefCell::new(None) };
    static SEARCH_PROC: Cell<isize> = const { Cell::new(0) };
    static RENAME_PROC: Cell<isize> = const { Cell::new(0) };
    static FILTER_PROC: Cell<isize> = const { Cell::new(0) };
    static LIST_PROC: Cell<isize> = const { Cell::new(0) };
}

/// Runs `f` on the palette state; `None` if there is none or it is already
/// borrowed (a re-entrant message). Never call Win32 from `f`: most calls
/// send messages, which would re-enter.
fn with<R>(f: impl FnOnce(&mut Palette) -> R) -> Option<R> {
    PALETTE.with(|p| p.try_borrow_mut().ok()?.as_mut().map(f))
}

/// The UI thread body: creates the palette, registers the hotkey (recording
/// the outcome with `set_hotkey_status`) and pumps messages. Returns only if
/// the window cannot be created (also recorded) or on `WM_QUIT`.
pub fn run(dispatch: Dispatch) {
    if let Err(e) = unsafe { run_window(dispatch) } {
        set_hotkey_status(format!("failed: palette window: {}", e.message()));
    }
}

unsafe fn run_window(dispatch: Dispatch) -> windows::core::Result<()> {
    static DPI_AWARE: Once = Once::new();
    DPI_AWARE.call_once(|| {
        // Fails if already set (e.g. by a manifest); the palette still works, only blurrier.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The palette stays foreground but invisible while blocked in Dispatch during a long
        // restore; without this Windows may draw a "Not Responding" ghost over it.
        DisableProcessWindowsGhosting();
    });
    let instance = GetModuleHandleW(None)?;
    for (name, proc) in [(CLASS, window_proc as WindowProc), (PANEL_CLASS, panel_proc)] {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // Lives as long as the class, i.e. the process.
            hbrBackground: CreateSolidBrush(rgb(BACKGROUND)),
            lpszClassName: name,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            let e = Error::from_win32();
            if e.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(e);
            }
        }
    }
    let look = Look::new(GetDpiForSystem());
    let l = layout(look.dpi, &[], Panels::None);
    let hwnd = CreateWindowExW(
        EX_STYLE,
        CLASS,
        w!("linch"),
        STYLE,
        0,
        0,
        l.width,
        l.height,
        None,
        None,
        instance,
        None,
    )?;
    // A layered window is not drawn until its attributes are set.
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    // Both fail before Windows 11; the window is then square and borderless.
    let round = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
    let border = rgb(BORDER);
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
    let child = |class: PCWSTR, style: u32| {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!(""),
            WINDOW_STYLE(WS_CHILD.0 | style),
            0,
            0,
            0,
            0,
            hwnd,
            None,
            instance,
            None,
        )
    };
    let search = child(w!("EDIT"), WS_VISIBLE.0 | ES_AUTOHSCROLL as u32)?;
    // Shown even while focused (wParam 1), which the search box always is.
    let cue = HSTRING::from(SEARCH_CUE);
    let paints_cue = SendMessageW(search, EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.as_ptr() as isize)).0 == 0;
    let rename = child(w!("EDIT"), ES_AUTOHSCROLL as u32)?;
    let filter = child(w!("EDIT"), ES_AUTOHSCROLL as u32)?;
    let filter_cue = HSTRING::from(FILTER_CUE);
    SendMessageW(filter, EM_SETCUEBANNER, WPARAM(1), LPARAM(filter_cue.as_ptr() as isize));
    // Siblings overlap while the panels slide: the list under the panels,
    // the panels under their fields. Each clips out the ones above it.
    let list = child(
        w!("LISTBOX"),
        WS_CLIPSIBLINGS.0 | WS_VSCROLL.0 | (LBS_OWNERDRAWVARIABLE | LBS_NOINTEGRALHEIGHT) as u32,
    )?;
    let panel_window = child(PANEL_CLASS, WS_CLIPSIBLINGS.0)?;
    let move_panel = child(PANEL_CLASS, WS_CLIPSIBLINGS.0)?;
    for top in [panel_window, move_panel, rename, filter] {
        let _ = SetWindowPos(top, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    let _ = SetWindowTheme(list, w!("DarkMode_Explorer"), None);
    SEARCH_PROC.set(SetWindowLongPtrW(search, GWLP_WNDPROC, search_proc as *const () as isize));
    RENAME_PROC.set(SetWindowLongPtrW(rename, GWLP_WNDPROC, rename_proc as *const () as isize));
    FILTER_PROC.set(SetWindowLongPtrW(filter, GWLP_WNDPROC, filter_proc as *const () as isize));
    LIST_PROC.set(SetWindowLongPtrW(list, GWLP_WNDPROC, list_proc as *const () as isize));
    apply_look(search, &[rename, filter], &look);
    PALETTE.set(Some(Palette {
        dispatch,
        hwnd,
        search,
        panel_window,
        rename,
        move_panel,
        filter,
        list,
        look,
        layout: l,
        system_accent: SYSTEM_ACCENT,
        paints_cue,
        search_empty: true,
        entries: Vec::new(),
        shown: Vec::new(),
        ranked: false,
        expansion: Expansion::default(),
        focused: None,
        mode: Mode::List,
        panel: None,
        offset: 0,
        slide: None,
        move_to: None,
        move_offset: 0,
        move_slide: None,
    }));

    if let Err(e) = toast::create(instance.into()) {
        log(&format!("palette: no switch toast: {}", e.message()));
    }

    match RegisterHotKey(hwnd, HOTKEY_ID, MOD_WIN | MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32) {
        Ok(()) => set_hotkey_status("registered Win+Alt+Space".into()),
        Err(e) => set_hotkey_status(format!("failed: {}", e.message())),
    }

    let mut msg = MSG::default();
    // -1 is an error, 0 is WM_QUIT.
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    toast::destroy();
    let _ = DestroyWindow(hwnd);
    PALETTE.set(None);
    Ok(())
}

/// Points the search box and the panels' fields at `look`'s fonts. List
/// rows take `look`'s size when `show_rows` adds them.
unsafe fn apply_look(search: HWND, fields: &[HWND], look: &Look) {
    SendMessageW(search, WM_SETFONT, WPARAM(look.search_font.0 as usize), LPARAM(1));
    for &field in fields {
        SendMessageW(field, WM_SETFONT, WPARAM(look.title_font.0 as usize), LPARAM(1));
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => show(),
        // The search box and the `Move to` filter: the rename field's text is
        // a name, not a query, and a read-only search box (panel open) is not
        // edited.
        WM_COMMAND if hiword(wp.0) == EN_CHANGE && with(|p| p.search.0 as isize) == Some(lp.0) => {
            refresh_cue();
            if with(|p| p.mode) == Some(Mode::List) {
                refill();
            }
        }
        WM_COMMAND if hiword(wp.0) == EN_CHANGE && with(|p| p.filter.0 as isize) == Some(lp.0) => refilter(),
        WM_ACTIVATE if loword(wp.0) == WA_INACTIVE => hide(),
        WM_ACTIVATE => {
            if let Some(target) = with(|p| keys_to(p)) {
                let _ = SetFocus(target);
            }
        }
        // The palette window itself has the focus in Menu mode and when the
        // rename panel's back row or button has it.
        WM_KEYDOWN => panel_window_key(VIRTUAL_KEY(wp.0 as u16)),
        WM_TIMER if wp.0 == PANEL_TIMER => slide_step(),
        WM_TIMER if wp.0 == MOVE_TIMER => move_slide_step(),
        // Alt+F4 must not destroy the palette.
        WM_CLOSE => hide(),
        WM_DESTROY => PostQuitMessage(0),
        // Layout is recomputed for the target monitor on every show.
        WM_DPICHANGED => {}
        WM_PAINT => paint(hwnd),
        // `paint` fills the whole client area itself.
        WM_ERASEBKGND => return LRESULT(1),
        // A read-only edit (the search box while the panel is open) asks with
        // WM_CTLCOLORSTATIC; its text is dimmed then.
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            let Some((search, fields, editable, background, field)) = with(|p| {
                (p.search, [p.rename, p.filter], edits_query(p.mode), p.look.background, p.look.field)
            }) else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            let child = lp.0;
            let (brush, fill, text) = if child == search.0 as isize {
                (field, FIELD, if editable { TEXT } else { TEXT4 })
            } else if fields.iter().any(|f| f.0 as isize == child) {
                (field, FIELD, TEXT)
            } else {
                (background, BACKGROUND, TEXT)
            };
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, rgb(text));
            SetBkColor(dc, rgb(fill));
            return LRESULT(brush.0 as isize);
        }
        // Sent for each row `show_rows` adds; the fallback covers any sent before
        // the palette state exists.
        WM_MEASUREITEM => {
            let m = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
            let i = m.itemID as usize;
            let h = with(|p| {
                let kind = p.shown.get(i).map_or(EntryKind::Live, |e| e.kind);
                row_height(p.look.dpi, kind, starts_group(&p.shown, i, p.ranked))
            })
            .unwrap_or_else(|| row_height(GetDpiForWindow(hwnd), EntryKind::Live, false));
            m.itemHeight = h as u32;
            return LRESULT(1);
        }
        WM_DRAWITEM => {
            let d = &*(lp.0 as *const DRAWITEMSTRUCT);
            let i = d.itemID as usize;
            // Icons are looked up first: the lookup sends messages, which `with` must not.
            let hwnds = with(|p| row_icon_windows(&p.shown, i)).unwrap_or_default();
            icons::prefetch(hwnds);
            with(|p| p.look.draw_row(d, &p.shown, i, accent(&p.entries, p.system_accent), p.ranked));
            return LRESULT(1);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// The windows whose icons `shown[i]` draws: a window row's own, or the
/// first few of a collapsed entry row.
fn row_icon_windows(shown: &[Entry], i: usize) -> Vec<i64> {
    let Some(e) = shown.get(i) else { return vec![] };
    match e.target {
        Target::Window { hwnd } => vec![hwnd],
        _ => e.windows.iter().take(chips(e.windows.len()).0).map(|w| w.hwnd).collect(),
    }
}

/// What Esc does in List mode.
#[derive(Debug, PartialEq)]
enum ListEscape {
    Clear,
    Hide,
}

/// Esc empties a search box with any text (whitespace included), else hides.
fn list_escape(query: &str) -> ListEscape {
    if query.is_empty() {
        ListEscape::Hide
    } else {
        ListEscape::Clear
    }
}

/// Search box: paints the cue over the EDIT's own painting (see `paints_cue`)
/// and, in List mode, handles Esc (clear the text, else hide), Up/Down, Enter
/// (activate), Right at the end of the text (expand the row, else open its
/// panel) and Left at the start (collapse). Other keys edit the text. While
/// a panel is open it takes only Esc and ignores clicks.
unsafe extern "system" fn search_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let r = CallWindowProcW(old_proc(&SEARCH_PROC), hwnd, msg, wp, lp);
        if let Some((true, font)) = with(|p| (p.paints_cue && edits_query(p.mode), p.look.search_font)) {
            paint_cue(hwnd, SEARCH_CUE, font);
        }
        return r;
    }
    let mode = with(|p| p.mode).unwrap_or(Mode::List);
    let panel_open = !edits_query(mode);
    let key = (msg == WM_KEYDOWN).then_some(VIRTUAL_KEY(wp.0 as u16));
    match (key, mode) {
        (Some(VK_ESCAPE), Mode::List) => match list_escape(&window_text(hwnd)) {
            // The text change refills the list and repaints the footer.
            ListEscape::Clear => {
                let _ = SetWindowTextW(hwnd, w!(""));
            }
            ListEscape::Hide => hide(),
        },
        (Some(VK_ESCAPE), _) => apply_panel_action(PanelAction::Back),
        (Some(VK_UP), Mode::List) => move_selection(false),
        (Some(VK_DOWN), Mode::List) => move_selection(true),
        (Some(VK_TAB), Mode::List) => tab_selection(),
        (Some(VK_RETURN), Mode::List) => activate_selected(),
        (Some(VK_RIGHT), Mode::List)
            if opens_menu(caret(hwnd), GetWindowTextLengthW(hwnd) as u32) && right_pressed() => {}
        (Some(VK_LEFT), Mode::List) if collapses_by_left(caret(hwnd)) && left_pressed() => {}
        (Some(_), _) if panel_open => {}
        _ if panel_open && matches!(msg, WM_CHAR | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) => {}
        // The edit control beeps at Enter, Esc and Tab.
        _ if msg == WM_CHAR && (wp.0 == 0x0D || wp.0 == 0x1B || wp.0 == 0x09) => {}
        _ => return CallWindowProcW(old_proc(&SEARCH_PROC), hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// Rename field: keys other than editing go through `panel_key` (Enter
/// saves, Esc or Left at the start goes back (to the menu when the rename
/// was opened from it, else the list), Up/Down move focus to the back row or
/// button). Other keys edit the name.
unsafe extern "system" fn rename_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_KEYDOWN {
        let key = VIRTUAL_KEY(wp.0 as u16);
        let action = panel_key(Mode::Rename, RenameFocus::Field, key, leaves_field(caret(hwnd)));
        if action == PanelAction::Edit {
            return CallWindowProcW(old_proc(&RENAME_PROC), hwnd, msg, wp, lp);
        }
        apply_panel_action(action);
        return LRESULT(0);
    }
    // A click into the field while Back or the button has the focus spot.
    if msg == WM_SETFOCUS {
        sync_field_focus();
    }
    // The edit control beeps at Enter and Esc, and Tab would insert a tab.
    if msg == WM_CHAR && (wp.0 == 0x0D || wp.0 == 0x1B || wp.0 == 0x09) {
        return LRESULT(0);
    }
    CallWindowProcW(old_proc(&RENAME_PROC), hwnd, msg, wp, lp)
}

/// `Move to` filter field: paints its cue (see `paints_cue`); keys other
/// than editing go through `panel_key` (Up/Down select, Enter moves, Esc or
/// Left at the start goes back to the menu). Other keys edit the filter.
unsafe extern "system" fn filter_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let r = CallWindowProcW(old_proc(&FILTER_PROC), hwnd, msg, wp, lp);
        if let Some((true, font)) = with(|p| (p.paints_cue, p.look.title_font)) {
            paint_cue(hwnd, FILTER_CUE, font);
        }
        return r;
    }
    if msg == WM_KEYDOWN {
        let key = VIRTUAL_KEY(wp.0 as u16);
        let action = panel_key(Mode::MoveTo, RenameFocus::Field, key, leaves_field(caret(hwnd)));
        if action == PanelAction::Edit {
            return CallWindowProcW(old_proc(&FILTER_PROC), hwnd, msg, wp, lp);
        }
        apply_panel_action(action);
        return LRESULT(0);
    }
    // The edit control beeps at Enter and Esc, and Tab would insert a tab.
    if msg == WM_CHAR && (wp.0 == 0x0D || wp.0 == 0x1B || wp.0 == 0x09) {
        return LRESULT(0);
    }
    CallWindowProcW(old_proc(&FILTER_PROC), hwnd, msg, wp, lp)
}

/// List: a click activates the row under the mouse (List mode only).
/// Swallowing the click keeps keyboard focus where it is.
unsafe extern "system" fn list_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
        let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, WPARAM(0), lp).0 as usize;
        // High word set: below the last row.
        if hiword(hit) == 0 && with(|p| edits_query(p.mode)) == Some(true) {
            activate(loword(hit) as usize);
        }
        return LRESULT(0);
    }
    CallWindowProcW(old_proc(&LIST_PROC), hwnd, msg, wp, lp)
}

/// The control that takes keys in `p`'s mode (in Rename mode, the field
/// while it has the focus spot, else the palette window).
fn keys_to(p: &Palette) -> HWND {
    match p.mode {
        Mode::List => p.search,
        Mode::Menu => p.hwnd,
        Mode::Rename if rename_focus(p) == RenameFocus::Field => p.rename,
        Mode::Rename => p.hwnd,
        Mode::MoveTo => p.filter,
    }
}

/// Whether the search box takes typing in `mode`: no panel is open.
fn edits_query(mode: Mode) -> bool {
    mode == Mode::List
}

/// The focus spot of the rename panel (`Field` when it is not showing).
fn rename_focus(p: &Palette) -> RenameFocus {
    match p.panel.as_ref().map(|panel| &panel.view) {
        Some(PanelView::Rename { focus, .. }) => *focus,
        _ => RenameFocus::Field,
    }
}

type WindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// The side panel's and the `Move to` panel's window. The side panel paints
/// `Palette.panel`, runs a clicked menu item, and handles clicks on `‹ Back`
/// and `Rename` in the rename view (`click_panel`); the `Move to` panel
/// paints `Palette.move_to` and moves the window to a clicked row
/// (`click_move_to`). Clicks leave the focus where it is.
unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => buffered_paint(hwnd, |dc, client| {
            with(|p| {
                let accent = accent(&p.entries, p.system_accent);
                if hwnd == p.move_panel {
                    if let Some(m) = &p.move_to {
                        p.look.draw_move_to(dc, client, &m.rows, m.selected, m.top, accent);
                    }
                } else if let Some(panel) = &p.panel {
                    p.look.draw_panel(dc, client, &panel.view, panel.item, accent, p.mode != Mode::MoveTo);
                }
            });
        }),
        // `draw_panel` and `draw_move_to` fill the whole client area themselves.
        WM_ERASEBKGND => return LRESULT(1),
        WM_LBUTTONDOWN if with(|p| p.move_panel) == Some(hwnd) => click_move_to(lp),
        WM_LBUTTONDOWN => click_panel(lp),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// `WM_PAINT` for the palette window: everything around the children (see
/// `Look::draw_frame`), with the footer's hints for the mode and selection.
unsafe fn paint(hwnd: HWND) {
    let selection = with(|p| p.list).and_then(|list| selected(list));
    let query = with(|p| p.search).map(|search| window_text(search)).unwrap_or_default();
    let has_query = !query.is_empty();
    buffered_paint(hwnd, |dc, client| {
        with(|p| {
            let mode = match p.mode {
                Mode::List => HintMode::List,
                Mode::Menu => HintMode::Menu {
                    cascades: p.panel.as_ref().and_then(|panel| panel.items.get(panel.item)).is_some_and(|item| item.cascades()),
                },
                Mode::Rename => HintMode::Rename(rename_focus(p)),
                Mode::MoveTo => HintMode::MoveTo,
            };
            let right = selection.map_or(RightAction::Nothing, |i| right_action(&p.shown, i, &query, &p.expansion, &p.entries));
            let collapse = selection.is_some_and(|i| collapses(&p.shown, i, &query, &p.expansion).is_some());
            let accent = accent(&p.entries, p.system_accent);
            let dimmed = !edits_query(p.mode);
            let footer = hints(mode, right, collapse, has_query);
            p.look.draw_frame(dc, client, &p.layout, accent, &footer, dimmed);
        });
    });
}

/// Handles `WM_PAINT` by running `draw` on an off-screen copy of the client
/// area, then copying the part to update, so no pixel shows twice (a slide
/// repaints the panel every frame).
unsafe fn buffered_paint(hwnd: HWND, draw: impl FnOnce(HDC, RECT)) {
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let mem = CreateCompatibleDC(dc);
    let bitmap = CreateCompatibleBitmap(dc, client.right, client.bottom);
    let old = SelectObject(mem, bitmap);
    draw(mem, client);
    let r = ps.rcPaint;
    let _ = BitBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, mem, r.left, r.top, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bitmap);
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

/// Draws `text` in `font` as the cue of the empty `edit`, for when the EDIT
/// cannot (see `paints_cue`).
unsafe fn paint_cue(edit: HWND, text: &str, font: HFONT) {
    if GetWindowTextLengthW(edit) > 0 {
        return;
    }
    let mut r = RECT::default();
    SendMessageW(edit, EM_GETRECT, WPARAM(0), LPARAM(&mut r as *mut RECT as isize));
    // The caret blinks by inverting pixels; drawn over, it would leave marks.
    let _ = HideCaret(edit);
    let dc = GetDC(edit);
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, rgb(TEXT4));
    draw_text(dc, text, &mut r, DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
    ReleaseDC(edit, dc);
    let _ = ShowCaret(edit);
}

/// Repaints the whole search box when its text turns empty or non-empty:
/// the EDIT redraws only the text it changed, which would leave the cue
/// half drawn or missing (a paste can add many characters at once).
unsafe fn refresh_cue() {
    let Some(search) = with(|p| p.search) else { return };
    let empty = GetWindowTextLengthW(search) == 0;
    if with(|p| std::mem::replace(&mut p.search_empty, empty)) != Some(empty) {
        let _ = InvalidateRect(search, None, BOOL(1));
    }
}

/// The control's own window procedure, saved when it was subclassed.
fn old_proc(saved: &'static LocalKey<Cell<isize>>) -> WNDPROC {
    // SAFETY: the value came from `SetWindowLongPtrW(GWLP_WNDPROC)`.
    unsafe { std::mem::transmute::<isize, WNDPROC>(saved.get()) }
}

fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

fn hiword(v: usize) -> u32 {
    ((v >> 16) & 0xFFFF) as u32
}

/// The edit control's selection, (start, end); equal when it is a bare caret.
unsafe fn caret(edit: HWND) -> (u32, u32) {
    let (mut start, mut end) = (0u32, 0u32);
    let (s, e) = (&mut start as *mut u32, &mut end as *mut u32);
    SendMessageW(edit, EM_GETSEL, WPARAM(s as usize), LPARAM(e as isize));
    (start, end)
}

/// Right Arrow expands the row or opens its panel only with a bare caret at
/// the end of the `len`-long text; elsewhere it moves the caret.
fn opens_menu(caret: (u32, u32), len: u32) -> bool {
    caret == (len, len)
}

/// Left Arrow collapses a row only with a bare caret at the start of the
/// text; elsewhere it moves the caret.
fn collapses_by_left(caret: (u32, u32)) -> bool {
    caret == (0, 0)
}

/// Left Arrow leaves a panel's field (rename, `Move to` filter) only with a
/// bare caret at the start; elsewhere it moves the caret.
fn leaves_field(caret: (u32, u32)) -> bool {
    caret == (0, 0)
}

/// What a key does in a side panel.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PanelAction {
    /// Move the menu selection.
    Move { down: bool },
    /// Run the selected menu item; in MoveTo, move the window to the
    /// selected workspace.
    Run,
    /// Open the selected menu item's second panel, if it has one.
    Open,
    /// Move the rename panel's focus spot.
    Focus(RenameFocus),
    /// Save the rename.
    Save,
    /// Step back one level: the menu a rename or `Move to` was opened from,
    /// else the list.
    Back,
    /// Let the field (rename, `Move to` filter) edit.
    Edit,
    Ignore,
}

/// The panel key table. In Rename mode `focus` is the spot with the focus;
/// in Rename and MoveTo `at_start` is whether the field has a bare caret at
/// 0. `focus` is ignored in Menu and MoveTo modes.
fn panel_key(mode: Mode, focus: RenameFocus, key: VIRTUAL_KEY, at_start: bool) -> PanelAction {
    use PanelAction::*;
    use RenameFocus::{Back as BackRow, Button, Field};
    match (mode, key) {
        (Mode::Menu | Mode::Rename | Mode::MoveTo, VK_ESCAPE) => Back,
        (Mode::Menu | Mode::MoveTo, VK_UP | VK_DOWN) => Move { down: key == VK_DOWN },
        (Mode::Menu | Mode::MoveTo, VK_RETURN) => Run,
        // Tab does nothing in a panel (it moves the list's selection only).
        (Mode::Menu | Mode::Rename | Mode::MoveTo, VK_TAB) => Ignore,
        (Mode::Menu, VK_RIGHT) => Open,
        (Mode::Menu, VK_LEFT) => Back,
        (Mode::MoveTo, VK_LEFT) if at_start => Back,
        (Mode::MoveTo, _) => Edit,
        (Mode::Rename, VK_UP) => match focus {
            Field => Focus(BackRow),
            Button => Focus(Field),
            BackRow => Ignore,
        },
        (Mode::Rename, VK_DOWN) => match focus {
            Field => Focus(Button),
            BackRow => Focus(Field),
            Button => Ignore,
        },
        // Space presses Back or the button, as on a Windows button; in the field it types.
        (Mode::Rename, VK_SPACE) if focus == Field => Edit,
        (Mode::Rename, VK_RETURN | VK_SPACE) => match focus {
            BackRow => Back,
            Field | Button => Save,
        },
        (Mode::Rename, VK_LEFT) => match focus {
            BackRow => Back,
            Field if at_start => Back,
            Field => Edit,
            Button => Ignore,
        },
        (Mode::Rename, _) if focus == Field => Edit,
        _ => Ignore,
    }
}

/// The name to save when `typed` replaces `old`: trimmed; `None` when blank
/// or unchanged.
fn rename_to(old: &str, typed: &str) -> Option<String> {
    let name = typed.trim();
    (!name.is_empty() && name != old).then(|| name.to_string())
}

/// What of the window frame to repaint when the layout goes from `old` to
/// `new`: all of it (`None`) if anything moved, else only the footer.
fn repaint_area(old: &Layout, new: &Layout) -> Option<RECT> {
    (old == new).then_some(new.footer)
}

/// The selection after one step up or down among `count` rows, stopping at
/// either end; `None` when there are no rows.
fn moved(current: Option<usize>, down: bool, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match current {
        None => 0,
        Some(i) if down => (i + 1).min(last),
        Some(i) => i.saturating_sub(1).min(last),
    })
}

/// `WM_HOTKEY`: shows the palette on the monitor under the cursor, in List
/// mode, search reset and listing the last entries, takes the focus, then
/// fetches fresh entries. Focus comes first so keys typed straight after the
/// hotkey queue up here, not in the previous window; they apply after the
/// refill.
unsafe fn show() {
    let Some((hwnd, search, fields, dispatch)) =
        with(|p| (p.hwnd, p.search, [p.rename, p.filter], p.dispatch.clone()))
    else {
        return;
    };
    reset_mode();
    with(|p| p.expansion = Expansion::default());
    icons::clear();
    // The window the user was in; the palette itself if already shown, so keep the last.
    let fg = GetForegroundWindow();
    if fg != hwnd {
        with(|p| p.focused = (!fg.0.is_null()).then_some(fg.0 as i64));
    }
    let system_accent = windows_accent();
    with(|p| p.system_accent = system_accent);
    let (work, dpi) = monitor_under_cursor();
    if with(|p| p.look.dpi) != Some(dpi) {
        let look = Look::new(dpi);
        apply_look(search, &fields, &look);
        // The old look is dropped only after the controls stopped using its font.
        let _old = with(|p| std::mem::replace(&mut p.look, look));
    }

    // Sends EN_CHANGE, which refills and resizes the window.
    let _ = SetWindowTextW(search, w!(""));
    let mut r = RECT::default();
    let _ = GetWindowRect(hwnd, &mut r);
    let (x, y) = place(work, r.right - r.left, r.bottom - r.top);
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    // Tool windows are not tied to a virtual desktop, so it shows on the current one.
    let _ = ShowWindow(hwnd, SW_SHOW);

    // Without the focus it cannot take keys, so it would be stuck on screen.
    if !SetForegroundWindow(hwnd).as_bool() {
        hide();
        log("palette: SetForegroundWindow refused; hidden");
        let _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let _ = SetFocus(search);

    let resp = dispatch(Request::Entries);
    match resp.entries.filter(|_| resp.ok) {
        Some(entries) => {
            with(|p| p.entries = entries);
            refill();
            // The accent follows the current entry, so the underline may change.
            let _ = InvalidateRect(hwnd, None, BOOL(0));
        }
        None => {
            hide();
            log(&format!("palette: entries failed: {}", resp.message));
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

/// The Windows accent as `0xRRGGBB` (DWM's colour is `0xAARRGGBB`), else
/// `SYSTEM_ACCENT`.
unsafe fn windows_accent() -> u32 {
    let (mut colour, mut opaque) = (0u32, BOOL(0));
    match DwmGetColorizationColor(&mut colour, &mut opaque) {
        Ok(()) => colour & 0xFF_FFFF,
        Err(_) => SYSTEM_ACCENT,
    }
}

/// The work area and effective DPI of the monitor under the cursor.
pub(super) unsafe fn monitor_under_cursor() -> (RECT, u32) {
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    monitor_work(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST))
}

/// The work area and effective DPI of `monitor`.
unsafe fn monitor_work(monitor: HMONITOR) -> (RECT, u32) {
    let mut info =
        MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(monitor, &mut info);
    let (mut dpi, mut dpi_y) = (96, 96);
    let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
    (info.rcWork, dpi)
}

unsafe fn hide() {
    if let Some(hwnd) = with(|p| p.hwnd) {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    reset_mode();
}

/// Back to List mode with no panels, without touching the rows: search box
/// editable, panels and their fields hidden, any slide stopped. A `Move to`
/// panel's widening is undone at once (`relayout`); otherwise the rows widen at the next `show_rows`.
unsafe fn reset_mode() {
    let Some((hwnd, search, hidden, had_move_to)) = with(|p| {
        p.mode = Mode::List;
        p.panel = None;
        p.slide = None;
        p.offset = 0;
        let had_move_to = p.move_to.take().is_some();
        p.move_slide = None;
        p.move_offset = 0;
        (p.hwnd, p.search, [p.panel_window, p.rename, p.move_panel, p.filter], had_move_to)
    }) else {
        return;
    };
    for timer in [PANEL_TIMER, MOVE_TIMER] {
        let _ = KillTimer(hwnd, timer);
    }
    SendMessageW(search, EM_SETREADONLY, WPARAM(0), LPARAM(0));
    for window in hidden {
        let _ = ShowWindow(window, SW_HIDE);
    }
    if had_move_to {
        relayout();
    }
}

/// Lists the rows for the search box, selecting `initial_selection`.
unsafe fn refill() {
    let Some(search) = with(|p| p.search) else { return };
    let query = window_text(search);
    let Some(selection) = with(|p| {
        p.expansion.collapsed.clear();
        p.shown = rows(&p.entries, &query, p.focused, &p.expansion);
        p.ranked = is_ranked(&query);
        initial_selection(&p.shown, &query)
    }) else {
        return;
    };
    show_rows(selection, None);
}

/// Marks `target` expanded by hand.
fn expand_row(view: &mut Expansion, target: &Target) {
    view.collapsed.remove(target);
    view.expanded.insert(target.clone());
}

/// Collapses what Left collapses on `rows[i]` (see `collapses`) and returns
/// that row's index, the one to keep selected. A row that would stay
/// expanded automatically is also marked collapsed.
fn collapse_row(view: &mut Expansion, rows: &[Entry], i: usize, query: &str) -> Option<usize> {
    let at = collapses(rows, i, query, view)?;
    let row = &rows[at];
    view.expanded.remove(&row.target);
    if is_expanded(row, query, view) {
        view.collapsed.insert(row.target.clone());
    }
    Some(at)
}

/// What Enter on `rows[i]` sends and focuses: a window row activates its
/// parent row and focuses that window; other rows their own target and the
/// window they matched.
fn activation(rows: &[Entry], i: usize) -> Option<(Target, Option<i64>)> {
    let row = rows.get(i)?;
    match row.target {
        Target::Window { hwnd } => {
            let parent = parent_of(rows, i)?;
            Some((rows[parent].target.clone(), Some(hwnd)))
        }
        _ => Some((row.target.clone(), row.hit.as_ref().map(|h| h.hwnd))),
    }
}

/// Rebuilds `shown` from the current expansion and query, keeping the row
/// for `target` selected and the list scrolled where it was. With `expanded`
/// it scrolls to fit the new window rows under `target` (see `expand_top`).
unsafe fn reshow(target: &Target, expanded: bool) {
    let Some((search, list)) = with(|p| (p.search, p.list)) else { return };
    let query = window_text(search);
    let top = SendMessageW(list, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0.max(0) as usize;
    let Some(top) = with(|p| {
        p.shown = rows(&p.entries, &query, p.focused, &p.expansion);
        let at = p.shown.iter().position(|e| &e.target == target).unwrap_or(0);
        let children = p.shown[at + 1..].iter().take_while(|e| e.kind == EntryKind::Window).count();
        let (heights, view) = row_metrics(p);
        let top = if expanded { expand_top(at, children, top, &heights, view) } else { top };
        (at, top)
    }) else {
        return;
    };
    show_rows(top.0, Some(top.1));
}

/// Right in List mode (caret at the end): expands the selected row or opens
/// its panel. False when it does neither.
unsafe fn right_pressed() -> bool {
    let Some((list, search)) = with(|p| (p.list, p.search)) else { return false };
    let Some(i) = selected(list) else { return false };
    let query = window_text(search);
    let Some(action) = with(|p| right_action(&p.shown, i, &query, &p.expansion, &p.entries)) else { return false };
    match action {
        RightAction::Expand => {
            let Some(target) = with(|p| {
                let target = p.shown[i].target.clone();
                expand_row(&mut p.expansion, &target);
                target
            }) else {
                return false;
            };
            reshow(&target, true);
            true
        }
        RightAction::Actions => open_panel(),
        RightAction::Nothing => false,
    }
}

/// Left in List mode (caret at the start): collapses the selected row or,
/// for a window row, its parent, which gets the selection. False when
/// nothing collapses.
unsafe fn left_pressed() -> bool {
    let Some((list, search)) = with(|p| (p.list, p.search)) else { return false };
    let Some(i) = selected(list) else { return false };
    let query = window_text(search);
    let Some(Some(target)) = with(|p| {
        let at = collapse_row(&mut p.expansion, &p.shown, i, &query)?;
        Some(p.shown[at].target.clone())
    }) else {
        return false;
    };
    reshow(&target, false);
    true
}

/// First visible row after the selection moves to `selection`, keeping one
/// row of margin above and below it where the list has them. `heights` are
/// the row heights, `view` the visible list height, `top` the current first row.
fn scroll_top(selection: usize, top: usize, heights: &[i32], view: i32) -> usize {
    let want_top = selection.saturating_sub(1);
    if top > want_top {
        return want_top;
    }
    let want_bottom = (selection + 1).min(heights.len().saturating_sub(1));
    let mut top = top;
    while top < want_top && heights[top..=want_bottom].iter().sum::<i32>() > view {
        top += 1;
    }
    top
}

/// First visible row after row `parent` gains `children` rows below it: as
/// many of them as fit in `view`, but never scrolling past `parent`.
fn expand_top(parent: usize, children: usize, top: usize, heights: &[i32], view: i32) -> usize {
    let mut top = top.min(parent);
    let last = (parent + children).min(heights.len().saturating_sub(1));
    while top < parent && heights[top..=last].iter().sum::<i32>() > view {
        top += 1;
    }
    top
}

/// The current row heights and the visible list height.
fn row_metrics(p: &Palette) -> (Vec<i32>, i32) {
    let heights = (0..p.shown.len())
        .map(|i| row_height(p.look.dpi, p.shown[i].kind, starts_group(&p.shown, i, p.ranked)))
        .collect();
    (heights, p.layout.rows.bottom - p.layout.rows.top)
}

/// Scrolls the list so the selection keeps a row of margin (see `scroll_top`).
unsafe fn apply_scroll_margin() {
    let Some((list, heights, view)) = with(|p| {
        let (heights, view) = row_metrics(p);
        (p.list, heights, view)
    }) else {
        return;
    };
    let Some(selection) = selected(list) else { return };
    let top = SendMessageW(list, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0.max(0) as usize;
    let want = scroll_top(selection, top, &heights, view);
    if want != top {
        SendMessageW(list, LB_SETTOPINDEX, WPARAM(want), LPARAM(0));
    }
}

/// Puts `shown` in the list, selects row `selection` (or the last), then
/// `relayout`s. The refill scrolls to the top, so `top` (if any) is
/// restored before the selection's scroll margin applies.
unsafe fn show_rows(selection: usize, top: Option<usize>) {
    let Some((list, count)) = with(|p| (p.list, p.shown.len())) else { return };
    // Rows have variable heights, so each is added (and measured) on its own.
    SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for _ in 0..count {
        SendMessageW(list, LB_ADDSTRING, WPARAM(0), LPARAM(0));
    }
    if count > 0 {
        SendMessageW(list, LB_SETCURSEL, WPARAM(selection.min(count - 1)), LPARAM(0));
    }
    let _ = InvalidateRect(list, None, BOOL(1));
    relayout();
    if let (Some(top), true) = (top, count > 0) {
        SendMessageW(list, LB_SETTOPINDEX, WPARAM(top.min(count - 1)), LPARAM(0));
    }
    apply_scroll_margin();
}

/// Resizes the window to fit the rows and the panels while they show
/// (wider for a `Widen` cascade), keeping its top-left corner, and moves the
/// children into place. The rows narrow for a panel only once it is fully
/// open and has the keys: while it slides it covers them.
unsafe fn relayout() {
    let Some((hwnd, search, list, shapes, dpi, panels, narrow)) = with(|p| {
        let shapes: Vec<(EntryKind, bool)> =
            (0..p.shown.len()).map(|i| (p.shown[i].kind, starts_group(&p.shown, i, p.ranked))).collect();
        let panels = match (&p.move_to, &p.panel) {
            (Some(m), _) => Panels::Two(m.cascade),
            (None, Some(_)) => Panels::One,
            (None, None) => Panels::None,
        };
        let side_in = p.panel.is_some() && p.slide.is_none() && p.mode != Mode::List;
        let move_in = p.move_slide.is_none() && p.mode == Mode::MoveTo;
        let narrow = match (side_in, move_in) {
            (false, _) => Panels::None,
            (true, true) => panels,
            (true, false) => Panels::One,
        };
        (p.hwnd, p.search, p.list, shapes, p.look.dpi, panels, narrow)
    }) else {
        return;
    };
    let mut l = layout(dpi, &shapes, panels);
    l.rows = match narrow {
        Panels::None => l.list,
        n if n == panels => l.rows,
        n => layout(dpi, &shapes, n).rows,
    };
    let old = with(|p| std::mem::replace(&mut p.layout, l)).unwrap_or_default();
    let mut outer = RECT { left: 0, top: 0, right: l.width, bottom: l.height };
    let _ = AdjustWindowRectExForDpi(&mut outer, STYLE, BOOL(0), EX_STYLE, dpi);
    let (w, h) = (outer.right - outer.left, outer.bottom - outer.top);
    let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    for (child, r) in [(search, search_text(l.search, dpi)), (list, l.rows)] {
        let _ = MoveWindow(child, r.left, r.top, r.right - r.left, r.bottom - r.top, BOOL(1));
    }
    if old.rows.right != l.rows.right {
        // Every row lays out again at the new width.
        let _ = InvalidateRect(list, None, BOOL(0));
    }
    // The footer's hints follow the mode and selection; the rest of the
    // frame only moves with the layout.
    let area = repaint_area(&old, &l);
    let _ = InvalidateRect(hwnd, area.as_ref().map(|r| r as *const RECT), BOOL(0));
    let _ = ShowWindow(list, if shapes.is_empty() { SW_HIDE } else { SW_SHOWNA });
    place_panel();
}

unsafe fn window_text(hwnd: HWND) -> String {
    let mut buf = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// The list's first visible row.
unsafe fn list_top() -> usize {
    let Some(list) = with(|p| p.list) else { return 0 };
    SendMessageW(list, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0.max(0) as usize
}

/// The list's selected row, if any.
unsafe fn selected(list: HWND) -> Option<usize> {
    usize::try_from(SendMessageW(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0).ok()
}

/// The rename form for a workspace row; live rows also rename their desktop.
fn rename_view(row: &Entry) -> PanelView {
    PanelView::Rename { desktop: row.kind == EntryKind::Live, focus: RenameFocus::Field }
}

/// What Right opens on `rows[i]`: a rename field for a closed workspace
/// (its only action), else a menu of the row's actions; `None` when it has
/// none.
fn panel_for(rows: &[Entry], i: usize, entries: &[Entry]) -> Option<Panel> {
    let items = menu_for(rows, i, entries);
    let row = rows.get(i)?.clone();
    if items.is_empty() {
        return None;
    }
    let (mode, view) = if items == [MenuItem::Rename] {
        (Mode::Rename, rename_view(&row))
    } else if row.kind == EntryKind::Window {
        let (title, app) = window_parts_at(rows, i);
        let header = if app.is_empty() { "Window".to_string() } else { format!("{app} window") };
        (Mode::Menu, PanelView::Menu { header, title: title.into(), items: items.clone() })
    } else {
        (Mode::Menu, PanelView::Menu { header: "Workspace".into(), title: row.title.clone(), items: items.clone() })
    };
    Some(Panel { mode, row, items, item: 0, view, from_menu: false })
}

/// Whether Windows' "Animation effects" is on; the panel slides only then.
unsafe fn animation_effects() -> bool {
    let mut on = BOOL(1);
    let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let ok = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut BOOL as _), flags);
    ok.is_err() || on.as_bool()
}

/// Right Arrow in List mode: slides the side panel in for the selected row,
/// its first item selected, and moves the keys to it at once. False when
/// the row has no actions.
unsafe fn open_panel() -> bool {
    let Some((hwnd, search, rename, list)) = with(|p| (p.hwnd, p.search, p.rename, p.list)) else {
        return false;
    };
    let Some(selection) = selected(list) else { return false };
    let animate = animation_effects();
    let opened = with(|p| {
        let panel = panel_for(&p.shown, selection, &p.entries)?;
        let width = scale(PANEL_WIDTH, p.look.dpi);
        // A panel still sliding out comes back from where it is.
        let from = if p.panel.is_some() { p.offset } else { width };
        p.offset = from;
        let skip = slide_elapsed(from, width, true);
        p.slide = Some(Slide { start: Instant::now(), skip, opening: true, animate });
        p.mode = panel.mode;
        let name = panel.row.title.clone();
        p.panel = Some(panel);
        Some((p.mode, name))
    })
    .flatten();
    let Some((mode, name)) = opened else { return false };
    SendMessageW(search, EM_SETREADONLY, WPARAM(1), LPARAM(0));
    // Dims its text (and drops the cue).
    let _ = InvalidateRect(search, None, BOOL(1));
    if mode == Mode::Rename {
        show_rename_field(&name);
    } else {
        let _ = ShowWindow(rename, SW_HIDE);
        let _ = SetFocus(hwnd);
    }
    relayout();
    if let Some(panel_window) = with(|p| p.panel_window) {
        // New content, possibly over a panel that was sliding out.
        let _ = InvalidateRect(panel_window, None, BOOL(0));
        let _ = ShowWindow(panel_window, SW_SHOWNA);
    }
    repaint_chrome();
    start_slide(hwnd);
    true
}

/// Fills the rename field with `name`, selected, and gives it the focus.
unsafe fn show_rename_field(name: &str) {
    let Some(rename) = with(|p| p.rename) else { return };
    let _ = SetWindowTextW(rename, &HSTRING::from(name));
    SendMessageW(rename, EM_SETSEL, WPARAM(0), LPARAM(-1));
    let _ = EnableWindow(rename, BOOL(1));
    let _ = ShowWindow(rename, SW_SHOWNA);
    let _ = SetFocus(rename);
}

/// The `Rename` menu item: turns the open menu panel into the rename form
/// for its row, without restarting the slide.
unsafe fn menu_to_rename() {
    let Some((name, panel_window)) = with(|p| {
        let panel = p.panel.as_mut()?;
        panel.rename_from_menu();
        let name = panel.row.title.clone();
        p.mode = Mode::Rename;
        Some((name, p.panel_window))
    })
    .flatten() else {
        return;
    };
    show_rename_field(&name);
    let _ = InvalidateRect(panel_window, None, BOOL(0));
    repaint_chrome();
}

/// The panel Back returns to: the menu a rename form (`Rename` selected) or
/// the `Move to` panel (`Move to workspace` selected) was opened from;
/// `None` (the list) otherwise.
fn back_panel(rows: &[Entry], entries: &[Entry], panel: &Panel) -> Option<Panel> {
    let item = match panel.mode {
        Mode::Rename if panel.from_menu => MenuItem::Rename,
        Mode::MoveTo => MenuItem::MoveToWorkspace,
        _ => return None,
    };
    let at = rows.iter().position(|e| e.target == panel.row.target)?;
    let mut menu = panel_for(rows, at, entries).filter(|menu| menu.mode == Mode::Menu)?;
    menu.select(item);
    Some(menu)
}

/// Esc, `‹ Back` or Left in a panel (Left in the field only at caret 0):
/// shows the `back_panel` menu in place, else closes the panel.
unsafe fn panel_back() {
    let Some(Some((hwnd, rename, panel_window))) = with(|p| {
        let menu = back_panel(&p.shown, &p.entries, p.panel.as_ref()?)?;
        p.mode = menu.mode;
        p.panel = Some(menu);
        Some((p.hwnd, p.rename, p.panel_window))
    }) else {
        return close_panel();
    };
    let _ = SetFocus(hwnd);
    let _ = ShowWindow(rename, SW_HIDE);
    let _ = InvalidateRect(panel_window, None, BOOL(0));
    repaint_chrome();
}

/// Back from a panel to the list (see `panel_back`), a blank or unchanged
/// rename, or after a save or close: back to List mode at once
/// (search box editable and focused, list selection as it was, rows
/// full width under the panel) while the panel slides out. The rename
/// field is disabled so a click cannot focus it on its way out.
unsafe fn close_panel() {
    let animate = animation_effects();
    let Some((hwnd, search, rename)) = with(|p| {
        let width = scale(PANEL_WIDTH, p.look.dpi);
        p.mode = Mode::List;
        let skip = slide_elapsed(p.offset, width, false);
        p.slide = p.panel.is_some().then(|| Slide { start: Instant::now(), skip, opening: false, animate });
        (p.hwnd, p.search, p.rename)
    }) else {
        return;
    };
    SendMessageW(search, EM_SETREADONLY, WPARAM(0), LPARAM(0));
    let _ = InvalidateRect(search, None, BOOL(1));
    let _ = SetFocus(search);
    let _ = EnableWindow(rename, BOOL(0));
    relayout();
    repaint_chrome();
    start_slide(hwnd);
}

/// The end of a slide out: drops the panel and shrinks the window back to
/// the rows.
unsafe fn finish_close() {
    let Some((panel_window, rename)) = with(|p| {
        p.panel = None;
        p.offset = 0;
        (p.panel_window, p.rename)
    }) else {
        return;
    };
    let _ = ShowWindow(panel_window, SW_HIDE);
    let _ = ShowWindow(rename, SW_HIDE);
    relayout();
}

/// Repaints the parts of the frame that follow the mode: the search field
/// (dimmed while the panel is open) and the footer's hints.
unsafe fn repaint_chrome() {
    let Some((hwnd, l)) = with(|p| (p.hwnd, p.layout)) else { return };
    for r in [l.search, l.footer] {
        let _ = InvalidateRect(hwnd, Some(&r), BOOL(0));
    }
}

/// Runs the slide timer and takes the first step (which, without
/// animation, is also the last).
unsafe fn start_slide(hwnd: HWND) {
    SetTimer(hwnd, PANEL_TIMER, FRAME_MS, None);
    slide_step();
}

/// Moves `offset` to where `slide` is now across a `width` px panel, and
/// ends the slide once it is over. Returns (still sliding, opening); `None`
/// with no slide.
fn advance(slide: &mut Option<Slide>, offset: &mut i32, width: i32) -> Option<(bool, bool)> {
    let s = (*slide)?;
    let next = slide_offset(s.elapsed_ms(), width, s.opening, s.animate);
    *offset = next.unwrap_or(if s.opening { 0 } else { width });
    if next.is_none() {
        *slide = None;
    }
    Some((next.is_some(), s.opening))
}

/// `WM_TIMER`: moves the panel to where its slide is now. At the end (or
/// with no slide) it stops the timer, and after a slide out removes the panel.
unsafe fn slide_step() {
    let Some((hwnd, step)) = with(|p| {
        let width = scale(PANEL_WIDTH, p.look.dpi);
        (p.hwnd, advance(&mut p.slide, &mut p.offset, width))
    }) else {
        return;
    };
    match step {
        Some((true, _)) => place_panel(),
        Some((false, true)) => {
            let _ = KillTimer(hwnd, PANEL_TIMER);
            // Fully open: the rows narrow to the left of it.
            relayout();
        }
        Some((false, false)) => {
            let _ = KillTimer(hwnd, PANEL_TIMER);
            finish_close();
        }
        None => {
            let _ = KillTimer(hwnd, PANEL_TIMER);
        }
    }
}

/// Moves the panel windows to where their slides are (`panel_places`), and
/// each field's EDIT onto its panel's field.
unsafe fn place_panel() {
    let Some(places) = with(|p| {
        let dpi = p.look.dpi;
        let cascade = p.move_to.as_ref().map(|m| m.cascade);
        let (panel, move_panel) = panel_places(&p.layout, dpi, p.offset, p.move_offset, cascade);
        let mut places = vec![(p.panel_window, panel), (p.rename, panel_edit(rename_field(panel, dpi), dpi))];
        if let Some(r) = move_panel {
            places.extend([(p.move_panel, r), (p.filter, panel_edit(move_field(r, dpi), dpi))]);
        }
        places
    }) else {
        return;
    };
    for (window, r) in places {
        let _ = MoveWindow(window, r.left, r.top, r.right - r.left, r.bottom - r.top, BOOL(1));
    }
}

/// Where the side panel and the `Move to` panel (with its `cascade`, while it
/// shows) are now: their places in `l`, each moved right by its slide's
/// offset. With a `Shift` cascade the side panel moves with the `Move to`
/// panel's slide too, so it is back in its one-panel place when that panel
/// is out of sight.
fn panel_places(l: &Layout, dpi: u32, offset: i32, move_offset: i32, cascade: Option<Cascade>) -> (RECT, Option<RECT>) {
    let moved = |r: RECT, dx: i32| RECT { left: r.left + dx, right: r.right + dx, ..r };
    let follow = if cascade == Some(Cascade::Shift) { move_offset } else { 0 };
    let panel = moved(l.panel.unwrap_or_else(|| panel_rect(l.list, dpi, 0)), offset + follow);
    let move_panel = cascade.and(l.move_to).map(|r| moved(r, move_offset));
    (panel, move_panel)
}

/// `WM_KEYDOWN` on the palette window, which has the focus in Menu mode
/// and when the rename panel's back row or button has it: runs the key's
/// `panel_key` action.
unsafe fn panel_window_key(key: VIRTUAL_KEY) {
    let Some((mode, focus)) = with(|p| (p.mode, rename_focus(p))) else { return };
    apply_panel_action(panel_key(mode, focus, key, false));
}

/// Carries out a panel key's action; in MoveTo mode the `Move to` panel's
/// (`step_move_to`, `move_selected`, `close_move_to`).
unsafe fn apply_panel_action(action: PanelAction) {
    let move_to = with(|p| p.mode) == Some(Mode::MoveTo);
    match action {
        PanelAction::Move { down } if move_to => step_move_to(down),
        PanelAction::Run if move_to => move_selected(),
        PanelAction::Back if move_to => close_move_to(),
        PanelAction::Move { down } => {
            let changed = with(|p| {
                let panel = p.panel.as_mut()?;
                let i = moved(Some(panel.item), down, panel.items.len())?;
                let changed = i != panel.item;
                panel.item = i;
                Some(changed)
            });
            if let (Some(Some(true)), Some(panel_window)) = (changed, with(|p| p.panel_window)) {
                let _ = InvalidateRect(panel_window, None, BOOL(0));
                repaint_chrome();
            }
        }
        PanelAction::Run => {
            if let Some(i) = with(|p| p.panel.as_ref().map(|panel| panel.item)).flatten() {
                run_item(i);
            }
        }
        PanelAction::Open => {
            let item = with(|p| p.panel.as_ref().and_then(|panel| panel.items.get(panel.item).copied())).flatten();
            if item.is_some_and(|item| item.cascades()) {
                open_move_to();
            }
        }
        PanelAction::Focus(focus) => set_rename_focus(focus),
        PanelAction::Save => save_rename(),
        PanelAction::Back => panel_back(),
        PanelAction::Edit | PanelAction::Ignore => {}
    }
}

/// The rename field took the keyboard focus: moves the focus spot to it
/// (no `SetFocus`) and repaints, unless it was already there.
unsafe fn sync_field_focus() {
    let Some((panel_window, changed)) = with(|p| {
        let changed = match p.panel.as_mut().map(|panel| &mut panel.view) {
            Some(PanelView::Rename { focus, .. }) if *focus != RenameFocus::Field => {
                *focus = RenameFocus::Field;
                true
            }
            _ => false,
        };
        (p.panel_window, changed)
    }) else {
        return;
    };
    if changed {
        let _ = InvalidateRect(panel_window, None, BOOL(0));
        repaint_chrome();
    }
}

/// Moves the rename panel's focus spot: the field takes keyboard focus, the
/// back row and button leave it on the palette window. Repaints the
/// highlight and footer.
unsafe fn set_rename_focus(focus: RenameFocus) {
    // The view first: SetFocus re-enters the window procs.
    let Some((hwnd, rename, panel_window)) = with(|p| {
        if let Some(PanelView::Rename { focus: f, .. }) = p.panel.as_mut().map(|panel| &mut panel.view) {
            *f = focus;
        }
        (p.hwnd, p.rename, p.panel_window)
    }) else {
        return;
    };
    let _ = SetFocus(if focus == RenameFocus::Field { rename } else { hwnd });
    let _ = InvalidateRect(panel_window, None, BOOL(0));
    repaint_chrome();
}

/// `WM_LBUTTONDOWN` on the panel window: in Menu mode (and MoveTo, whose
/// menu stays on show), runs the item under the mouse; in Rename mode,
/// `‹ Back` goes back (`panel_back`) and the button saves.
unsafe fn click_panel(lp: LPARAM) {
    let (x, y) = (loword(lp.0 as usize) as i16 as i32, hiword(lp.0 as usize) as i16 as i32);
    let hit = with(|p| {
        let panel = p.panel.as_ref()?;
        let r = panel_rect(p.layout.list, p.look.dpi, 0);
        let client = RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top };
        match p.mode {
            Mode::Menu | Mode::MoveTo => {
                let mut items = (0..panel.items.len()).map(|i| panel_item(client, p.look.dpi, i));
                Some(Hit::Item(items.position(|r| contains(&r, x, y))?))
            }
            Mode::Rename => Some(Hit::Rename(rename_hit(client, p.look.dpi, x, y)?)),
            Mode::List => None,
        }
    })
    .flatten();
    match hit {
        Some(Hit::Item(i)) => run_item(i),
        Some(Hit::Rename(RenameFocus::Back)) => panel_back(),
        Some(Hit::Rename(RenameFocus::Button)) => save_rename(),
        _ => {}
    }
}

/// What a click on the panel landed on.
enum Hit {
    Item(usize),
    Rename(RenameFocus),
}

/// The rename panel's `‹ Back` row or button under point (`x`, `y`) of the
/// panel's client rect `client`.
fn rename_hit(client: RECT, dpi: u32, x: i32, y: i32) -> Option<RenameFocus> {
    if contains(&rename_back(client, dpi), x, y) {
        Some(RenameFocus::Back)
    } else if contains(&rename_button(client, dpi), x, y) {
        Some(RenameFocus::Button)
    } else {
        None
    }
}

/// Whether point (`x`, `y`) is inside `r` (right and bottom edges excluded).
fn contains(r: &RECT, x: i32, y: i32) -> bool {
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

/// The daemon request for running `item` on `row`; `None` for items the
/// palette handles itself (`Rename`, `MoveToWorkspace`) or that do not fit
/// the row.
fn request_for(item: MenuItem, row: &Entry) -> Option<Request> {
    match (item, &row.target) {
        (MenuItem::OpenInNewWorkspace, Target::Window { hwnd }) => Some(Request::NewWorkspace { hwnd: *hwnd }),
        (MenuItem::Close, Target::Workspace { id }) => {
            Some(Request::Close { hwnd: None, query: None, all: true, id: Some(id.clone()) })
        }
        _ => None,
    }
}

/// Runs panel item `i` on the panel's row. `Rename` opens the rename form;
/// `MoveToWorkspace` the `Move to` panel; `Close` closes the workspace (and
/// its terminal) and relists in place (the palette stays open); the rest
/// switch desktops and hide it.
unsafe fn run_item(i: usize) {
    let Some((item, row)) =
        with(|p| p.panel.as_ref().and_then(|panel| Some((*panel.items.get(i)?, panel.row.clone()))))
            .flatten()
    else {
        return;
    };
    match item {
        MenuItem::Rename => menu_to_rename(),
        MenuItem::MoveToWorkspace => open_move_to(),
        MenuItem::Close => {
            let Some(req) = request_for(item, &row) else { return };
            let Some((dispatch, list)) = with(|p| (p.dispatch.clone(), p.list)) else { return };
            let (top, old) = (list_top(), selected(list).unwrap_or(0));
            if !dispatch(req).ok {
                let _ = MessageBeep(MB_ICONWARNING);
            }
            // Fetched before the panel closes so its slide does not stall.
            let resp = dispatch(Request::Entries);
            // Keys typed while the palette was blocked.
            discard_input();
            let entries = resp.entries.filter(|_| resp.ok);
            if entries.is_none() {
                log(&format!("palette: entries failed: {}", resp.message));
            }
            close_panel();
            if let Some(entries) = entries {
                relist_keeping_place(entries, &row.target, old, top);
            }
        }
        MenuItem::OpenInNewWorkspace => {
            if let Some(req) = request_for(item, &row) {
                switch(req, None);
            }
        }
    }
}

/// What moving `m`'s window to the workspace or first desktop of row `row`
/// sends.
fn move_request(m: &MoveTo, row: &Entry) -> Option<Request> {
    match &row.target {
        Target::Workspace { id } => Some(Request::MoveWindow { hwnd: m.hwnd, id: id.clone() }),
        Target::Desktop { .. } if row.first_desktop => Some(Request::MoveToFirstDesktop { hwnd: m.hwnd }),
        _ => None,
    }
}

/// Enter or Right on `Move to workspace`, or a click on it: slides the `Move
/// to` panel in right of the menu. Where its monitor's work area has room
/// the palette widens by a panel, keeping its left edge; otherwise it keeps
/// its size and both panels shift left over the rows (`cascade`). The filter
/// field is cleared and takes the keys; the menu stays on show with `Move to
/// workspace` selected.
unsafe fn open_move_to() {
    let Some((hwnd, filter, panel_window, move_panel, open)) =
        with(|p| (p.hwnd, p.filter, p.panel_window, p.move_panel, p.mode == Mode::MoveTo))
    else {
        return;
    };
    if open {
        return;
    }
    let mut window = RECT::default();
    let _ = GetWindowRect(hwnd, &mut window);
    let (work, _) = monitor_work(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
    let animate = animation_effects();
    let opened = with(|p| {
        let panel = p.panel.as_mut()?;
        let at = p.shown.iter().position(|e| e.target == panel.row.target)?;
        let width = scale(PANEL_WIDTH, p.look.dpi);
        // One still sliding out comes back from where it is, the window as it
        // left it (wider, or panels shifted).
        let fit = match &p.move_to {
            Some(m) => m.cascade,
            None => cascade(window, work, width),
        };
        let mut m = MoveTo::for_row(&p.shown, at, fit)?;
        m.set_filter(&p.entries, "");
        panel.move_to_from_menu();
        let from = if p.move_to.is_some() { p.move_offset } else { width };
        p.move_offset = from;
        let skip = slide_elapsed(from, width, true);
        p.move_slide = Some(Slide { start: Instant::now(), skip, opening: true, animate });
        p.move_to = Some(m);
        p.mode = Mode::MoveTo;
        Some(())
    })
    .flatten();
    if opened.is_none() {
        return;
    }
    // Cleared before it shows; EN_CHANGE lists the rows for the empty filter.
    let _ = SetWindowTextW(filter, w!(""));
    let _ = EnableWindow(filter, BOOL(1));
    relayout();
    for window in [move_panel, filter] {
        let _ = InvalidateRect(window, None, BOOL(1));
        let _ = ShowWindow(window, SW_SHOWNA);
    }
    let _ = SetFocus(filter);
    // The menu repaints dimmed: the keys are on the `Move to` panel now.
    let _ = InvalidateRect(panel_window, None, BOOL(0));
    repaint_chrome();
    start_move_slide(hwnd);
}

/// Esc, or Left at the start of the filter: back to the window's menu at
/// once, `Move to workspace` selected (`back_panel`), while the `Move to`
/// panel slides out (`finish_move_close` then narrows a
/// widened palette). The filter field is disabled so a click cannot focus it on its
/// way out.
unsafe fn close_move_to() {
    let animate = animation_effects();
    let Some(Some((hwnd, filter, panel_window))) = with(|p| {
        let menu = back_panel(&p.shown, &p.entries, p.panel.as_ref()?);
        let panel = p.panel.as_mut()?;
        match menu {
            Some(menu) => *panel = menu,
            None => panel.mode = Mode::Menu,
        }
        p.mode = Mode::Menu;
        let width = scale(PANEL_WIDTH, p.look.dpi);
        let skip = slide_elapsed(p.move_offset, width, false);
        p.move_slide = p.move_to.is_some().then(|| Slide { start: Instant::now(), skip, opening: false, animate });
        Some((p.hwnd, p.filter, p.panel_window))
    }) else {
        return;
    };
    let _ = SetFocus(hwnd);
    let _ = EnableWindow(filter, BOOL(0));
    relayout();
    let _ = InvalidateRect(panel_window, None, BOOL(0));
    repaint_chrome();
    start_move_slide(hwnd);
}

/// The end of the `Move to` panel's slide out: drops it, hides its windows
/// and puts the palette back to one panel's size and its old left edge.
unsafe fn finish_move_close() {
    let Some((move_panel, filter)) = with(|p| {
        p.move_to = None;
        p.move_offset = 0;
        (p.move_panel, p.filter)
    }) else {
        return;
    };
    let _ = ShowWindow(move_panel, SW_HIDE);
    let _ = ShowWindow(filter, SW_HIDE);
    relayout();
}

/// Runs the `Move to` slide timer and takes the first step (which, without
/// animation, is also the last).
unsafe fn start_move_slide(hwnd: HWND) {
    SetTimer(hwnd, MOVE_TIMER, FRAME_MS, None);
    move_slide_step();
}

/// `WM_TIMER` for the `Move to` panel: as `slide_step`. Fully open, the rows
/// narrow (a `Shift` cascade's side panel covers more of them); after a
/// slide out, `finish_move_close`.
unsafe fn move_slide_step() {
    let Some((hwnd, step)) = with(|p| {
        let width = scale(PANEL_WIDTH, p.look.dpi);
        (p.hwnd, advance(&mut p.move_slide, &mut p.move_offset, width))
    }) else {
        return;
    };
    match step {
        Some((true, _)) => place_panel(),
        Some((false, true)) => {
            let _ = KillTimer(hwnd, MOVE_TIMER);
            relayout();
        }
        Some((false, false)) => {
            let _ = KillTimer(hwnd, MOVE_TIMER);
            finish_move_close();
        }
        None => {
            let _ = KillTimer(hwnd, MOVE_TIMER);
        }
    }
}

/// `EN_CHANGE` of the filter field in MoveTo mode: lists the rows for its
/// text, the first selected, and repaints the cue when the field turns
/// empty or non-empty (the EDIT redraws only the text it changed).
unsafe fn refilter() {
    let Some(filter) = with(|p| p.filter) else { return };
    let text = window_text(filter);
    let Some(Some((move_panel, cue_changed))) = with(|p| {
        let m = p.move_to.as_mut().filter(|_| p.mode == Mode::MoveTo)?;
        let cue_changed = m.filter.is_empty() != text.is_empty();
        m.set_filter(&p.entries, &text);
        Some((p.move_panel, cue_changed))
    }) else {
        return;
    };
    let _ = InvalidateRect(move_panel, None, BOOL(0));
    if cue_changed {
        let _ = InvalidateRect(filter, None, BOOL(1));
    }
}

/// Up/Down in the filter field: moves the `Move to` selection (see `MoveTo::step`).
unsafe fn step_move_to(down: bool) {
    let Some(Some(move_panel)) = with(|p| {
        let dpi = p.look.dpi;
        let view = move_rows_view(p.layout.move_to?, dpi);
        let m = p.move_to.as_mut()?;
        m.step(down, move_row_height(dpi), view).then_some(p.move_panel)
    }) else {
        return;
    };
    let _ = InvalidateRect(move_panel, None, BOOL(0));
}

/// Enter in the filter field: moves the window to the selected workspace
/// (`move_to_row`); with no rows it only beeps.
unsafe fn move_selected() {
    match with(|p| p.move_to.as_ref().map(|m| (m.selected, m.rows.len()))).flatten() {
        Some((i, count)) if i < count => move_to_row(i),
        _ => {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

/// `WM_LBUTTONDOWN` on the `Move to` panel: moves the window to the row
/// under the mouse.
unsafe fn click_move_to(lp: LPARAM) {
    let (x, y) = (loword(lp.0 as usize) as i16 as i32, hiword(lp.0 as usize) as i16 as i32);
    let hit = with(|p| {
        let m = p.move_to.as_ref().filter(|_| p.mode == Mode::MoveTo)?;
        let r = p.layout.move_to?;
        let client = RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top };
        move_row_at(client, p.look.dpi, m.top, m.rows.len(), x, y)
    })
    .flatten();
    if let Some(i) = hit {
        move_to_row(i);
    }
}

/// The index of the `Move to` row under point (`x`, `y`) of the panel's
/// client rect `client`, with row `top` first and `count` rows.
fn move_row_at(client: RECT, dpi: u32, top: usize, count: usize, x: i32, y: i32) -> Option<usize> {
    (top..count)
        .map(|i| (i, move_row(client, dpi, i - top)))
        .take_while(|(_, r)| r.top < client.bottom)
        .find(|(_, r)| contains(r, x, y))
        .map(|(i, _)| i)
}

/// Moves the window to the workspace of `Move to` row `i`, switches there
/// and focuses the window (see `switch`).
unsafe fn move_to_row(i: usize) {
    let Some(Some((req, hwnd))) = with(|p| {
        let m = p.move_to.as_ref()?;
        Some((move_request(m, m.rows.get(i)?)?, m.hwnd))
    }) else {
        return;
    };
    switch(req, Some(hwnd));
}

/// Lists `entries` again for the current query, keeping hand-collapsed rows,
/// the row for `target` (else the row at `old`) selected and the list
/// scrolled to `top`.
unsafe fn relist_keeping_place(entries: Vec<Entry>, target: &Target, old: usize, top: usize) {
    let Some(search) = with(|p| p.search) else { return };
    let query = window_text(search);
    let Some(selection) = with(|p| {
        p.entries = entries;
        p.shown = rows(&p.entries, &query, p.focused, &p.expansion);
        p.ranked = is_ranked(&query);
        place_of(&p.shown, target, old)
    }) else {
        return;
    };
    show_rows(selection, Some(top));
}

/// The index of the row with `target`, else `old` clamped to the last row.
fn place_of(rows: &[Entry], target: &Target, old: usize) -> usize {
    rows.iter().position(|e| &e.target == target).unwrap_or_else(|| old.min(rows.len().saturating_sub(1)))
}

/// Enter in the rename field or on the `Rename` button, or a click on it:
/// saves the typed name, then closes the panel over fresh rows for the same
/// query, the workspace still selected. Blank or unchanged closes without
/// saving. A failed save beeps and stays.
unsafe fn save_rename() {
    let Some((search, rename, dispatch, row)) = with(|p| {
        Some((p.search, p.rename, p.dispatch.clone(), p.panel.as_ref()?.row.clone()))
    })
    .flatten() else {
        return;
    };
    let Target::Workspace { id } = row.target.clone() else { return close_panel() };
    let Some(name) = rename_to(&row.title, &window_text(rename)) else { return close_panel() };
    if !dispatch(Request::RenameWorkspace { id, name }).ok {
        let _ = MessageBeep(MB_ICONWARNING);
        return;
    }
    let resp = dispatch(Request::Entries);
    match resp.entries.filter(|_| resp.ok) {
        Some(entries) => {
            with(|p| p.entries = entries);
        }
        None => log(&format!("palette: entries failed: {}", resp.message)),
    }
    close_panel();
    let query = window_text(search);
    let list = with(|p| p.list);
    let top = list.map(|l| SendMessageW(l, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0.max(0) as usize);
    let Some(selection) = with(|p| {
        p.shown = rows(&p.entries, &query, p.focused, &p.expansion);
        p.ranked = is_ranked(&query);
        p.shown.iter().position(|e| e.target == row.target).unwrap_or(0)
    }) else {
        return;
    };
    show_rows(selection, top);
}

unsafe fn move_selection(down: bool) {
    let Some((hwnd, list, count, footer)) = with(|p| (p.hwnd, p.list, p.shown.len(), p.layout.footer))
    else {
        return;
    };
    if let Some(i) = moved(selected(list), down, count) {
        // The list repaints the two rows itself; the footer's hints (`→ Expand`,
        // `→ Actions`, `← Collapse`) depend on the selected row.
        SendMessageW(list, LB_SETCURSEL, WPARAM(i), LPARAM(0));
        apply_scroll_margin();
        let _ = InvalidateRect(hwnd, Some(&footer), BOOL(0));
    }
}

/// Tab: selects the previous desktop's row, or the current one when the
/// previous is already selected (see `tab_target`). Leaves the query alone.
unsafe fn tab_selection() {
    let Some((hwnd, list, footer)) = with(|p| (p.hwnd, p.list, p.layout.footer)) else { return };
    let sel = selected(list);
    let Some(i) = with(|p| tab_target(&p.shown, sel)).flatten() else { return };
    SendMessageW(list, LB_SETCURSEL, WPARAM(i), LPARAM(0));
    apply_scroll_margin();
    let _ = InvalidateRect(hwnd, Some(&footer), BOOL(0));
}

/// Enter: activates the selected row (see `activate`); with no rows it only beeps.
unsafe fn activate_selected() {
    let Some(list) = with(|p| p.list) else { return };
    match selected(list) {
        Some(i) => activate(i),
        None => {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

/// Activates row `i` (see `activation`): `switch` to it, focusing the window
/// the row is or matched.
unsafe fn activate(i: usize) {
    let Some(row) = with(|p| activation(&p.shown, i)) else { return };
    match row {
        Some((target, hit)) => switch(Request::Activate(target), hit),
        None => hide(),
    }
}

/// Sends `req`, which may switch desktop. The palette must stay the
/// foreground window until the switch is done: hidden, it would hand the
/// foreground to the previous window, and Windows would follow that window
/// back to its desktop. So it turns invisible and click-through (also for the
/// up to 30 s a restore takes), focuses `hit`, else what the worker names,
/// and only then hides. A failure beeps.
unsafe fn switch(req: Request, hit: Option<i64>) {
    let Some((hwnd, dispatch)) = with(|p| (p.hwnd, p.dispatch.clone())) else { return };
    see_through(hwnd, true);
    let resp = dispatch(req);
    // Typed or clicked into the invisible palette meanwhile; Enter would activate again.
    discard_input();
    if resp.ok {
        focus_after_switch(hit, resp.focus_hwnd);
    } else {
        let _ = MessageBeep(MB_ICONWARNING);
    }
    hide();
    see_through(hwnd, false);
}

/// Makes the palette invisible and click-through (`on`), or normal again.
unsafe fn see_through(hwnd: HWND, on: bool) {
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let t = WS_EX_TRANSPARENT.0 as isize;
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, if on { ex | t } else { ex & !t });
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), if on { 0 } else { 255 }, LWA_ALPHA);
}

/// Drops keyboard and mouse messages queued for this thread.
unsafe fn discard_input() {
    let mut msg = MSG::default();
    for (first, last) in [(WM_KEYFIRST, WM_KEYLAST), (WM_MOUSEFIRST, WM_MOUSELAST)] {
        while PeekMessageW(&mut msg, None, first, last, PM_REMOVE).as_bool() {}
    }
}

/// Windows to try focusing after a switch, in order: the window the row
/// matched (`hit`), what the worker focused (`worker`), the shell window.
/// Drops `None`, 0 and duplicates.
fn focus_candidates(hit: Option<i64>, worker: Option<i64>, shell: i64) -> Vec<i64> {
    let mut out = Vec::new();
    for h in [hit, worker, Some(shell)].into_iter().flatten() {
        if h != 0 && !out.contains(&h) {
            out.push(h);
        }
    }
    out
}

/// Focuses the first of `focus_candidates` that accepts focus, logging each
/// failure. The shell window comes last because Windows itself focuses it on
/// an empty desktop. Allowed while the palette is the foreground window. The
/// worker already focused a workspace's terminal; without a `hit` focusing it
/// again is a no-op. `focus_window` uses no winvd, so calling it here is safe.
unsafe fn focus_after_switch(hit: Option<i64>, worker: Option<i64>) {
    for h in focus_candidates(hit, worker, GetShellWindow().0 as i64) {
        match RealWinSys.focus_window(h) {
            Ok(()) => return,
            Err(e) => log(&format!("palette: {e:#}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_top_keeps_a_row_above_and_below() {
        let h = [10; 20];
        assert_eq!(scroll_top(5, 5, &h, 80), 4);
        assert_eq!(scroll_top(7, 0, &h, 80), 1);
        assert_eq!(scroll_top(0, 3, &h, 80), 0);
        assert_eq!(scroll_top(19, 0, &h, 80), 12);
        assert_eq!(scroll_top(3, 0, &h[..5], 80), 0);
    }

    #[test]
    fn expand_top_fits_the_children_but_keeps_the_parent_visible() {
        let h = [10; 20];
        // View of 8 rows: parent 5 with 3 children needs rows 1..=8.
        assert_eq!(expand_top(5, 3, 0, &h, 80), 1);
        assert_eq!(expand_top(2, 3, 0, &h, 80), 0);
        // Children run past the bottom: scroll down, never past the parent.
        assert_eq!(expand_top(10, 4, 0, &h, 80), 7);
        assert_eq!(expand_top(10, 15, 0, &h, 80), 10);
        // Parent above the view: bring it back.
        assert_eq!(expand_top(2, 1, 5, &h, 80), 2);
        // Children beyond the list end are clamped.
        assert_eq!(expand_top(18, 5, 0, &h, 80), 12);
    }

    #[test]
    fn scroll_top_handles_taller_group_rows() {
        let h = [20, 10, 10, 20, 10, 10, 10, 10];
        assert_eq!(scroll_top(2, 0, &h, 50), 1);
    }

    use std::sync::{mpsc, Arc};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::System::Threading::GetCurrentThreadId;

    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

    use crate::daemon::hotkey_status;
    use crate::ipc::Response;
    use RenameFocus::{Back, Button, Field};

    #[test]
    fn panel_key_ignores_tab_in_every_panel() {
        for mode in [Mode::Menu, Mode::Rename, Mode::MoveTo] {
            for focus in [Back, Field, Button] {
                assert_eq!(panel_key(mode, focus, VK_TAB, false), PanelAction::Ignore);
            }
        }
    }

    #[test]
    fn panel_key_menu() {
        assert_eq!(panel_key(Mode::Menu, Field, VK_UP, false), PanelAction::Move { down: false });
        assert_eq!(panel_key(Mode::Menu, Field, VK_DOWN, false), PanelAction::Move { down: true });
        assert_eq!(panel_key(Mode::Menu, Field, VK_RETURN, false), PanelAction::Run);
        assert_eq!(panel_key(Mode::Menu, Field, VK_LEFT, false), PanelAction::Back);
        assert_eq!(panel_key(Mode::Menu, Field, VK_ESCAPE, false), PanelAction::Back);
    }

    #[test]
    fn panel_key_rename_moves_between_spots() {
        assert_eq!(panel_key(Mode::Rename, Field, VK_UP, false), PanelAction::Focus(Back));
        assert_eq!(panel_key(Mode::Rename, Field, VK_DOWN, false), PanelAction::Focus(Button));
        assert_eq!(panel_key(Mode::Rename, Back, VK_DOWN, false), PanelAction::Focus(Field));
        assert_eq!(panel_key(Mode::Rename, Button, VK_UP, false), PanelAction::Focus(Field));
        assert_eq!(panel_key(Mode::Rename, Back, VK_UP, false), PanelAction::Ignore);
        assert_eq!(panel_key(Mode::Rename, Button, VK_DOWN, false), PanelAction::Ignore);
    }

    #[test]
    fn panel_key_rename_enter_left_esc() {
        assert_eq!(panel_key(Mode::Rename, Field, VK_RETURN, false), PanelAction::Save);
        assert_eq!(panel_key(Mode::Rename, Button, VK_RETURN, false), PanelAction::Save);
        assert_eq!(panel_key(Mode::Rename, Back, VK_RETURN, false), PanelAction::Back);
        assert_eq!(panel_key(Mode::Rename, Back, VK_LEFT, false), PanelAction::Back);
        assert_eq!(panel_key(Mode::Rename, Field, VK_LEFT, true), PanelAction::Back);
        assert_eq!(panel_key(Mode::Rename, Field, VK_LEFT, false), PanelAction::Edit);
        assert_eq!(panel_key(Mode::Rename, Button, VK_LEFT, false), PanelAction::Ignore);
        for focus in [Back, Field, Button] {
            assert_eq!(panel_key(Mode::Rename, focus, VK_ESCAPE, false), PanelAction::Back);
        }
    }

    #[test]
    fn panel_key_space_presses_back_and_the_button() {
        assert_eq!(panel_key(Mode::Rename, Button, VK_SPACE, false), PanelAction::Save);
        assert_eq!(panel_key(Mode::Rename, Back, VK_SPACE, false), PanelAction::Back);
        assert_eq!(panel_key(Mode::Rename, Field, VK_SPACE, false), PanelAction::Edit);
    }

    #[test]
    fn panel_key_ignores_other_keys_off_the_field() {
        let a = VIRTUAL_KEY(b'A' as u16);
        assert_eq!(panel_key(Mode::Rename, Field, a, false), PanelAction::Edit);
        assert_eq!(panel_key(Mode::Rename, Back, a, false), PanelAction::Ignore);
        assert_eq!(panel_key(Mode::Rename, Button, a, false), PanelAction::Ignore);
        assert_eq!(panel_key(Mode::Menu, Field, a, false), PanelAction::Ignore);
    }

    #[test]
    fn rename_hit_finds_back_and_button() {
        let client = RECT { left: 0, top: 0, right: 258, bottom: 210 };
        let (back, button) = (rename_back(client, 96), rename_button(client, 96));
        assert_eq!(rename_hit(client, 96, back.left + 1, back.top + 1), Some(RenameFocus::Back));
        assert_eq!(rename_hit(client, 96, button.left + 1, button.top + 1), Some(RenameFocus::Button));
        assert_eq!(rename_hit(client, 96, 1, 1), None);
    }

    #[test]
    fn selection_moves_without_wrapping() {
        assert_eq!(moved(Some(0), true, 3), Some(1));
        assert_eq!(moved(Some(2), true, 3), Some(2));
        assert_eq!(moved(Some(1), false, 3), Some(0));
        assert_eq!(moved(Some(0), false, 3), Some(0));
    }

    #[test]
    fn escape_clears_a_query_then_hides() {
        assert_eq!(list_escape("abc"), ListEscape::Clear);
        assert_eq!(list_escape(""), ListEscape::Hide);
        assert_eq!(list_escape("  "), ListEscape::Clear);
    }

    #[test]
    fn repaint_area_is_the_footer_unless_the_layout_moved() {
        let one = layout(96, &[(EntryKind::Live, true)], Panels::None);
        let two = layout(96, &[(EntryKind::Live, true), (EntryKind::Live, false)], Panels::None);
        assert_eq!(repaint_area(&one, &one), Some(one.footer));
        assert_eq!(repaint_area(&one, &two), None);
        assert_eq!(repaint_area(&one, &layout(96, &[(EntryKind::Live, true)], Panels::One)), None);
    }

    fn row(kind: EntryKind, target: Target, title: &str) -> Entry {
        Entry {
            target,
            kind,
            title: title.into(),
            search: String::new(),
            current: false,
            previous: false,
            windows: vec![],
            hit: None,
            focused: false,
            terminal_hwnd: None,
            color: None,
            pr: None,
            path: String::new(),
            first_desktop: false,
        }
    }

    fn with_windows(kind: EntryKind, id: &str, hwnds: &[i64]) -> Entry {
        let mut e = row(kind, Target::Workspace { id: id.into() }, id);
        e.windows = hwnds
            .iter()
            .map(|&hwnd| crate::palette::WindowHit { hwnd, label: format!("w{hwnd}"), ..Default::default() })
            .collect();
        e
    }

    #[test]
    fn expanding_keeps_selection_and_collapsing_a_window_row_selects_parent() {
        let all = [with_windows(EntryKind::Live, "a", &[1, 2]), with_windows(EntryKind::Live, "b", &[3])];
        let mut view = Expansion::default();
        expand_row(&mut view, &all[0].target);
        let r = rows(&all, "", None, &view);
        let titles: Vec<&str> = r.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["a", "w1", "w2", "b"]);
        assert_eq!(r[0].target, all[0].target);
        assert_eq!(collapse_row(&mut view, &r, 2, ""), Some(0));
        assert!(!view.expanded.contains(&all[0].target));
        assert_eq!(rows(&all, "", None, &view).len(), 2);
        let collapsed = rows(&all, "", None, &view);
        assert_eq!(collapse_row(&mut view, &collapsed, 1, ""), None);
    }

    #[test]
    fn collapsing_an_auto_expanded_row_marks_it_collapsed() {
        let mut a = with_windows(EntryKind::Live, "a", &[1]);
        a.search = "a".into();
        let all = [a];
        let mut view = Expansion::default();
        let r = rows(&all, "w1", None, &view);
        assert_eq!(r.len(), 2);
        assert_eq!(collapse_row(&mut view, &r, 0, "w1"), Some(0));
        assert!(view.collapsed.contains(&all[0].target));
        assert_eq!(rows(&all, "w1", None, &view).len(), 1);
    }

    #[test]
    fn window_row_activation_targets_its_parent_and_focuses_the_window() {
        let all = [with_windows(EntryKind::Live, "a", &[1, 2]), with_windows(EntryKind::Live, "b", &[3])];
        let mut view = Expansion::default();
        expand_row(&mut view, &all[0].target);
        let r = rows(&all, "", None, &view);
        assert_eq!(activation(&r, 2), Some((all[0].target.clone(), Some(2))));
        assert_eq!(activation(&r, 3), Some((all[1].target.clone(), None)));
        let mut hit = all[1].clone();
        hit.hit = Some(crate::palette::WindowHit { hwnd: 9, ..Default::default() });
        assert_eq!(activation(&[hit.clone()], 0), Some((hit.target, Some(9))));
        assert_eq!(activation(&r, 9), None);
    }

    #[test]
    fn left_collapses_only_with_caret_at_start() {
        assert!(collapses_by_left((0, 0)));
        assert!(!collapses_by_left((2, 2)));
        assert!(!collapses_by_left((0, 4)));
    }

    #[test]
    fn place_of_finds_the_target_else_the_clamped_old_index() {
        let w = |id: &str| row(EntryKind::Live, Target::Workspace { id: id.into() }, id);
        let r = [w("a"), w("b"), w("c")];
        let at = |id: &str, old| place_of(&r, &Target::Workspace { id: id.into() }, old);
        assert_eq!(at("c", 0), 2);
        assert_eq!(at("gone", 1), 1);
        assert_eq!(at("gone", 9), 2);
        assert_eq!(place_of(&[], &Target::Workspace { id: "x".into() }, 4), 0);
    }

    #[test]
    fn panel_for_a_live_workspace_is_a_menu() {
        let rows = [row(EntryKind::Live, Target::Workspace { id: "w".into() }, "salary")];
        let panel = panel_for(&rows, 0, &rows).unwrap();
        assert_eq!(panel.mode, Mode::Menu);
        assert_eq!(panel.items, [MenuItem::Rename, MenuItem::Close]);
        assert_eq!(
            panel.view,
            PanelView::Menu {
                header: "Workspace".into(),
                title: "salary".into(),
                items: vec![MenuItem::Rename, MenuItem::Close]
            }
        );
    }

    #[test]
    fn panel_for_a_closed_workspace_renames_directly() {
        let closed = [row(EntryKind::Closed, Target::Workspace { id: "c".into() }, "old")];
        let panel = panel_for(&closed, 0, &closed).unwrap();
        assert_eq!(panel.mode, Mode::Rename);
        assert_eq!(panel.view, PanelView::Rename { desktop: false, focus: RenameFocus::Field });
        assert_eq!(panel.row.title, "old");
    }

    #[test]
    fn rename_view_of_a_row_marks_live_desktops() {
        let live = row(EntryKind::Live, Target::Workspace { id: "w".into() }, "salary");
        assert_eq!(rename_view(&live), PanelView::Rename { desktop: true, focus: RenameFocus::Field });
    }

    #[test]
    fn close_item_builds_a_close_all_request_for_the_workspace_id() {
        let ws = row(EntryKind::Live, Target::Workspace { id: "w1".into() }, "salary");
        match request_for(MenuItem::Close, &ws) {
            Some(Request::Close { id, all, hwnd: None, query: None }) => {
                assert_eq!(id.as_deref(), Some("w1"));
                assert!(all);
            }
            other => panic!("unexpected {other:?}"),
        }
        let win = row(EntryKind::Window, Target::Window { hwnd: 7 }, "w");
        assert!(request_for(MenuItem::Close, &win).is_none());
        assert!(matches!(request_for(MenuItem::OpenInNewWorkspace, &win), Some(Request::NewWorkspace { hwnd: 7 })));
        assert!(request_for(MenuItem::Rename, &ws).is_none());
    }

    #[test]
    fn panel_for_a_window_lists_its_actions() {
        let mut ws = row(EntryKind::Live, Target::Workspace { id: "w".into() }, "salary");
        ws.windows = vec![crate::palette::WindowHit {
            hwnd: 7,
            label: "PR 1  ·  Chrome".into(),
            title: "PR 1".into(),
            app: "Chrome".into(),
        }];
        let rows = [ws, row(EntryKind::Window, Target::Window { hwnd: 7 }, "PR 1  ·  Chrome")];
        let panel = panel_for(&rows, 1, &rows).unwrap();
        assert_eq!(panel.mode, Mode::Menu);
        let items = vec![MenuItem::OpenInNewWorkspace, MenuItem::MoveToWorkspace];
        assert_eq!(panel.items, items);
        assert_eq!(panel.view, PanelView::Menu { header: "Chrome window".into(), title: "PR 1".into(), items });
    }

    fn move_to(hwnd: i64, exclude: Option<Target>) -> MoveTo {
        MoveTo { hwnd, exclude, cascade: Cascade::Widen, filter: String::new(), rows: vec![], selected: 0, top: 0 }
    }

    /// A live workspace row `title` with id `id`, searchable by its title.
    fn live(id: &str, title: &str) -> Entry {
        let mut e = row(EntryKind::Live, Target::Workspace { id: id.into() }, title);
        e.search = title.to_lowercase();
        e
    }

    fn move_titles(m: &MoveTo) -> Vec<&str> {
        m.rows.iter().map(|e| e.title.as_str()).collect()
    }

    #[test]
    fn move_request_for_a_move_to_row() {
        let ws = row(EntryKind::Live, Target::Workspace { id: "w".into() }, "salary");
        match move_request(&move_to(5, None), &ws) {
            Some(Request::MoveWindow { hwnd, id }) => assert_eq!((hwnd, id.as_str()), (5, "w")),
            other => panic!("unexpected {other:?}"),
        }
        let desk = row(EntryKind::Unmanaged, Target::Desktop { guid: "g".into() }, "Docs");
        assert!(move_request(&move_to(5, None), &desk).is_none());
        let mut first = row(EntryKind::Unmanaged, Target::Desktop { guid: "g0".into() }, "Desktop 1");
        first.first_desktop = true;
        match move_request(&move_to(5, None), &first) {
            Some(Request::MoveToFirstDesktop { hwnd }) => assert_eq!(hwnd, 5),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn move_to_on_desktop_1_has_no_desktop_1_row() {
        // A window listed under the first desktop's row excludes that row.
        let mut first = row(EntryKind::Unmanaged, Target::Desktop { guid: "g0".into() }, "Desktop 1");
        first.first_desktop = true;
        first.windows = vec![crate::palette::WindowHit {
            hwnd: 2,
            label: "n  ·  Notepad".into(),
            title: "n".into(),
            app: "Notepad".into(),
        }];
        let all = [first];
        let mut view = Expansion::default();
        expand_row(&mut view, &all[0].target);
        let r = rows(&all, "", None, &view);
        let mut m = MoveTo::for_row(&r, 1, Cascade::Widen).unwrap();
        assert_eq!(m.exclude, Some(Target::Desktop { guid: "g0".into() }));
        m.set_filter(&all, "");
        assert!(m.rows.is_empty());
    }

    #[test]
    fn move_to_rows_filter_and_keep_selection_in_range() {
        // As `entries` gives them: live workspaces A–Z, then closed ones.
        let mut gone = live("d", "salary-old");
        gone.kind = EntryKind::Closed;
        let all = [live("a", "hrlab"), live("b", "linch"), live("c", "salary"), gone];
        let mut m = move_to(1, Some(Target::Workspace { id: "b".into() }));
        m.set_filter(&all, "");
        assert_eq!(move_titles(&m), ["hrlab", "salary"]);
        m.selected = 1;
        m.top = 1;
        m.set_filter(&all, "sal");
        assert_eq!(move_titles(&m), ["salary"]);
        assert_eq!((m.filter.as_str(), m.selected, m.top), ("sal", 0, 0));
        m.set_filter(&all, "nothing");
        assert!(m.rows.is_empty());
        assert_eq!(m.selected, 0);
        m.set_filter(&all, "");
        assert_eq!(move_titles(&m), ["hrlab", "salary"]);
    }

    #[test]
    fn move_to_back_returns_to_the_menu_on_move() {
        let mut ws = live("w", "salary");
        ws.windows = vec![crate::palette::WindowHit { hwnd: 7, title: "PR 1".into(), app: "Chrome".into(), ..Default::default() }];
        let rows = [ws, row(EntryKind::Window, Target::Window { hwnd: 7 }, "PR 1  ·  Chrome")];
        let mut panel = panel_for(&rows, 1, &rows).unwrap();
        let view = panel.view.clone();
        // Opened by a click on the item while the other one was selected.
        panel.move_to_from_menu();
        assert_eq!((panel.mode, panel.items[panel.item]), (Mode::MoveTo, MenuItem::MoveToWorkspace));
        assert_eq!(panel.view, view, "the actions panel keeps showing the menu");
        let back = back_panel(&rows, &rows, &panel).unwrap();
        assert_eq!((back.mode, back.items[back.item]), (Mode::Menu, MenuItem::MoveToWorkspace));
        assert_eq!(back.view, view);
    }

    #[test]
    fn move_to_selection_scrolls_with_margin() {
        let all: Vec<Entry> = (0..10).map(|i| live(&format!("id{i}"), &format!("w{i}"))).collect();
        let mut m = move_to(1, None);
        m.set_filter(&all, "");
        // Rows 40 px in a 124 px view: three show.
        let step = |m: &mut MoveTo, down| (m.step(down, 40, 124), m.selected, m.top);
        assert_eq!(step(&mut m, true), (true, 1, 0));
        assert_eq!(step(&mut m, true), (true, 2, 1));
        for _ in 0..6 {
            step(&mut m, true);
        }
        assert_eq!((m.selected, m.top), (8, 7));
        assert_eq!(step(&mut m, true), (true, 9, 7));
        assert_eq!(step(&mut m, true), (false, 9, 7), "no wrap at the end");
        assert_eq!(step(&mut m, false), (true, 8, 7));
        assert_eq!(step(&mut m, false), (true, 7, 6));
        let mut none = move_to(1, None);
        assert_eq!(step(&mut none, true), (false, 0, 0));
    }

    #[test]
    fn move_to_click_finds_the_visible_row() {
        let client = RECT { left: 0, top: 0, right: 258, bottom: 210 };
        let first = move_row(client, 96, 0);
        assert_eq!(move_row_at(client, 96, 2, 5, first.left + 1, first.top + 1), Some(2));
        let second = move_row(client, 96, 1);
        assert_eq!(move_row_at(client, 96, 2, 5, second.left + 1, second.top + 1), Some(3));
        assert_eq!(move_row_at(client, 96, 2, 3, second.left + 1, second.top + 1), None, "past the last row");
        assert_eq!(move_row_at(client, 96, 0, 5, first.left + 1, 1), None, "the header");
        assert_eq!(move_row_at(client, 96, 0, 5, client.left + 1, first.top + 1), None, "the inset");
        let partly = move_row(client, 96, 3);
        assert!(partly.top < client.bottom && partly.bottom > client.bottom);
        assert_eq!(move_row_at(client, 96, 0, 9, partly.left + 1, client.bottom - 1), Some(3), "a partly shown row");
    }

    #[test]
    fn panel_key_move_to() {
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_UP, false), PanelAction::Move { down: false });
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_DOWN, false), PanelAction::Move { down: true });
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_RETURN, false), PanelAction::Run);
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_ESCAPE, false), PanelAction::Back);
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_LEFT, true), PanelAction::Back);
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_LEFT, false), PanelAction::Edit);
        assert_eq!(panel_key(Mode::MoveTo, Field, VK_RIGHT, false), PanelAction::Edit);
        assert_eq!(panel_key(Mode::MoveTo, Field, VIRTUAL_KEY(b'A' as u16), false), PanelAction::Edit);
        assert_eq!(panel_key(Mode::Menu, Field, VK_RIGHT, false), PanelAction::Open);
    }

    #[test]
    fn panel_places_follow_the_slides() {
        let width = 258;
        let shift = |r: RECT, dx: i32| RECT { left: r.left + dx, right: r.right + dx, ..r };
        let one = layout(96, &[(EntryKind::Live, true)], Panels::One);
        let first = one.panel.unwrap();
        assert_eq!(panel_places(&one, 96, 40, 0, None), (shift(first, 40), None));

        let widen = layout(96, &[(EntryKind::Live, true)], Panels::Two(Cascade::Widen));
        let to = widen.move_to.unwrap();
        assert_eq!(panel_places(&widen, 96, 0, width, Some(Cascade::Widen)), (first, Some(shift(to, width))));
        assert_eq!(panel_places(&widen, 96, 0, 0, Some(Cascade::Widen)), (first, Some(to)));

        // Shift: the actions panel slides left with the Move to panel.
        let shifted = layout(96, &[(EntryKind::Live, true)], Panels::Two(Cascade::Shift));
        let (actions, to) = (shifted.panel.unwrap(), shifted.move_to.unwrap());
        assert_eq!(panel_places(&shifted, 96, 0, width, Some(Cascade::Shift)), (first, Some(shift(to, width))));
        assert_eq!(panel_places(&shifted, 96, 0, 0, Some(Cascade::Shift)), (actions, Some(to)));
        assert_eq!(panel_places(&shifted, 96, 10, 100, Some(Cascade::Shift)).0, shift(actions, 110));
    }

    #[test]
    fn move_to_excludes_the_window_rows_parent() {
        let ws = with_windows(EntryKind::Live, "a", &[1]);
        let mut desk = row(EntryKind::Unmanaged, Target::Desktop { guid: "g".into() }, "Docs");
        desk.windows = vec![crate::palette::WindowHit {
            hwnd: 2,
            label: "notes  ·  Notepad".into(),
            title: "notes".into(),
            app: "Notepad".into(),
        }];
        let all = [ws, desk];
        let mut view = Expansion::default();
        expand_row(&mut view, &all[0].target);
        expand_row(&mut view, &all[1].target);
        let r = rows(&all, "", None, &view);
        let titles: Vec<&str> = r.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["a", "w1", "Docs", "notes  ·  Notepad"]);

        let in_workspace = MoveTo::for_row(&r, 1, Cascade::Shift).unwrap();
        assert_eq!(in_workspace.exclude, Some(Target::Workspace { id: "a".into() }));
        assert_eq!((in_workspace.hwnd, in_workspace.cascade), (1, Cascade::Shift));
        assert!(in_workspace.rows.is_empty() && in_workspace.filter.is_empty());

        let on_desktop = MoveTo::for_row(&r, 3, Cascade::Widen).unwrap();
        assert_eq!((on_desktop.hwnd, on_desktop.exclude), (2, Some(Target::Desktop { guid: "g".into() })));

        assert!(MoveTo::for_row(&r, 0, Cascade::Widen).is_none());
    }

    #[test]
    fn back_from_a_rename_opened_from_the_menu_returns_to_the_menu() {
        let live = [row(EntryKind::Live, Target::Workspace { id: "w".into() }, "salary")];
        let mut panel = panel_for(&live, 0, &live).unwrap();
        assert!(back_panel(&live, &live, &panel).is_none(), "Back on the menu goes to the list");
        panel.rename_from_menu();
        assert_eq!(panel.mode, Mode::Rename);
        assert_eq!(panel.view, PanelView::Rename { desktop: true, focus: RenameFocus::Field });
        let menu = back_panel(&live, &live, &panel).unwrap();
        assert_eq!((menu.mode, menu.items[menu.item]), (Mode::Menu, MenuItem::Rename));
        assert!(back_panel(&live, &live, &menu).is_none());

        let closed = [row(EntryKind::Closed, Target::Workspace { id: "c".into() }, "old")];
        let direct = panel_for(&closed, 0, &closed).unwrap();
        assert!(back_panel(&closed, &closed, &direct).is_none(), "a direct rename goes back to the list");
    }

    #[test]
    fn panel_select_picks_an_offered_item_only() {
        let mut ws = row(EntryKind::Live, Target::Workspace { id: "w".into() }, "salary");
        ws.windows = vec![crate::palette::WindowHit { hwnd: 7, ..Default::default() }];
        let rows = [ws, row(EntryKind::Window, Target::Window { hwnd: 7 }, "w7")];
        let mut panel = panel_for(&rows, 1, &rows).unwrap();
        panel.select(MenuItem::MoveToWorkspace);
        assert_eq!(panel.item, 1);
        panel.select(MenuItem::Close);
        assert_eq!(panel.item, 1);
    }

    #[test]
    fn panel_for_a_plain_desktop_is_none() {
        let rows = [row(EntryKind::Unmanaged, Target::Desktop { guid: "g".into() }, "Desktop 1")];
        assert!(panel_for(&rows, 0, &rows).is_none());
        assert!(panel_for(&rows, 5, &rows).is_none());
    }

    #[test]
    fn contains_excludes_right_and_bottom_edges() {
        let r = RECT { left: 4, top: 64, right: 254, bottom: 96 };
        assert!(contains(&r, 4, 64));
        assert!(contains(&r, 253, 95));
        assert!(!contains(&r, 254, 70));
        assert!(!contains(&r, 10, 96));
        assert!(!contains(&r, 3, 70));
    }

    #[test]
    fn focus_candidates_order() {
        assert_eq!(focus_candidates(Some(7), Some(3), 9), [7, 3, 9]);
        assert_eq!(focus_candidates(None, Some(3), 9), [3, 9]);
        assert_eq!(focus_candidates(Some(3), Some(3), 0), [3]);
        assert_eq!(focus_candidates(None, None, 0), Vec::<i64>::new());
    }

    #[test]
    fn menu_opens_only_with_caret_at_end() {
        assert!(opens_menu((3, 3), 3));
        assert!(!opens_menu((1, 1), 3));
        assert!(!opens_menu((0, 3), 3));
        assert!(opens_menu((0, 0), 0));
    }

    #[test]
    fn rename_left_leaves_only_with_caret_at_start() {
        assert!(leaves_field((0, 0)));
        assert!(!leaves_field((2, 2)));
        assert!(!leaves_field((0, 4)));
    }

    #[test]
    fn rename_to_trims_and_skips_blank_or_unchanged() {
        assert_eq!(rename_to("a", " b "), Some("b".to_string()));
        assert_eq!(rename_to("a", "a"), None);
        assert_eq!(rename_to("a", "  "), None);
    }

    #[test]
    fn selection_starts_at_first_row_and_needs_rows() {
        assert_eq!(moved(None, true, 3), Some(0));
        assert_eq!(moved(None, false, 3), Some(0));
        assert_eq!(moved(None, true, 0), None);
    }

    #[test]
    #[ignore = "creates a real window and registers the global Win+Alt+Space hotkey"]
    fn palette_window_creates_and_registers() {
        let stub: Dispatch = Arc::new(|_| Response::err("stub"));
        let (tx, rx) = mpsc::channel();
        let ui = thread::spawn(move || {
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            run(stub);
        });
        let thread_id = rx.recv().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while hotkey_status() == "not started" && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let status = hotkey_status();
        println!("hotkey: {status}");
        assert!(status.starts_with("registered") || status.starts_with("failed"), "{status}");
        // Fails harmlessly if `run` already returned.
        let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        ui.join().unwrap();
    }
}
