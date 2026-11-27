//! The palette UI thread: a hidden topmost popup with a search box and an
//! owner-drawn list, shown by the Win+Alt+Space hotkey and hidden, never
//! destroyed, between uses. Right Arrow swaps the rows for the selected
//! row's actions (`Mode::Menu`), one of which renames a workspace in the
//! search box (`Mode::Rename`). The thread also owns the switch toast. It
//! reaches the daemon worker only via `Dispatch`, which blocks without
//! pumping messages (see `switch` for how a desktop switch copes with that).
use std::cell::{Cell, RefCell};
use std::sync::Once;
use std::thread::LocalKey;

use windows::core::{w, Error, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SetBkColor, SetTextColor,
    HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    SetWindowTheme, DRAWITEMSTRUCT, EM_GETSEL, EM_SETREADONLY, EM_SETSEL, MEASUREITEMSTRUCT,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_WIN, VIRTUAL_KEY,
    VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DisableProcessWindowsGhosting,
    DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, GetShellWindow,
    GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow, PeekMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, EN_CHANGE,
    ES_AUTOHSCROLL, GWLP_WNDPROC, GWL_EXSTYLE, HWND_TOPMOST, IDC_ARROW,
    LBS_NOINTEGRALHEIGHT, LBS_OWNERDRAWVARIABLE, LB_ADDSTRING, LB_GETCURSEL, LB_ITEMFROMPOINT,
    LB_RESETCONTENT, LB_SETCURSEL, LWA_ALPHA, MB_ICONWARNING, MSG, PM_REMOVE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNA, WA_INACTIVE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYFIRST, WM_KEYLAST, WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MOUSEFIRST, WM_MOUSELAST,
    WM_SETFONT, WNDCLASSEXW, WNDPROC, WS_BORDER, WS_CHILD, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};

use super::draw::{layout, place, rgb, row_height, Look, BACKGROUND, DETAIL, TEXT};
use super::{
    initial_selection, menu_for, rows, starts_group, toast, Entry, EntryKind, MenuItem, Target,
};
use crate::daemon::{log, set_hotkey_status, Dispatch};
use crate::ipc::Request;
use crate::winsys::{RealWinSys, WinSys};

const HOTKEY_ID: i32 = 1;
const CLASS: PCWSTR = w!("linch-palette");
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_BORDER.0);
/// Layered so `switch` can make it invisible without hiding it.
const EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0);

struct Palette {
    dispatch: Dispatch,
    hwnd: HWND,
    search: HWND,
    /// "Workspace name", above the search box in Rename mode only.
    label: HWND,
    list: HWND,
    look: Look,
    /// From the last `Entries` request.
    entries: Vec<Entry>,
    /// The list's rows: `rows` of `entries` for the search box, or the menu.
    shown: Vec<Entry>,
    /// The foreground window when the hotkey was pressed.
    focused: Option<i64>,
    mode: Mode,
    /// In Menu mode: the actions, one per row.
    menu: Vec<MenuItem>,
    /// Outside List mode: the list to return to.
    saved: Option<Saved>,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Rows filtered by the search box.
    List,
    /// The saved row's actions; the search box is read-only.
    Menu,
    /// The search box edits the saved workspace's name; no rows.
    Rename,
}

/// The list as it was when the menu opened.
struct Saved {
    query: String,
    selection: usize,
    row: Entry,
}

thread_local! {
    static PALETTE: RefCell<Option<Palette>> = const { RefCell::new(None) };
    static SEARCH_PROC: Cell<isize> = const { Cell::new(0) };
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
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        // Lives as long as the class, i.e. the process.
        hbrBackground: CreateSolidBrush(rgb(BACKGROUND)),
        lpszClassName: CLASS,
        ..Default::default()
    };
    if RegisterClassExW(&class) == 0 {
        let e = Error::from_win32();
        if e.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
            return Err(e);
        }
    }
    let look = Look::new(GetDpiForSystem());
    let l = layout(look.dpi, &[], false);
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
    let label = child(w!("STATIC"), 0)?;
    let _ = SetWindowTextW(label, w!("Workspace name"));
    let list = child(
        w!("LISTBOX"),
        WS_VSCROLL.0 | (LBS_OWNERDRAWVARIABLE | LBS_NOINTEGRALHEIGHT) as u32,
    )?;
    let _ = SetWindowTheme(list, w!("DarkMode_Explorer"), None);
    SEARCH_PROC.set(SetWindowLongPtrW(search, GWLP_WNDPROC, search_proc as *const () as isize));
    LIST_PROC.set(SetWindowLongPtrW(list, GWLP_WNDPROC, list_proc as *const () as isize));
    apply_look(search, label, &look);
    PALETTE.set(Some(Palette {
        dispatch,
        hwnd,
        search,
        label,
        list,
        look,
        entries: Vec::new(),
        shown: Vec::new(),
        focused: None,
        mode: Mode::List,
        menu: Vec::new(),
        saved: None,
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

/// Points the search box and label at `look`'s fonts. List rows take
/// `look`'s size when `show_rows` adds them.
unsafe fn apply_look(search: HWND, label: HWND, look: &Look) {
    SendMessageW(search, WM_SETFONT, WPARAM(look.search_font.0 as usize), LPARAM(1));
    SendMessageW(label, WM_SETFONT, WPARAM(look.detail_font.0 as usize), LPARAM(1));
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => show(),
        // Menu mode's text is read-only; Rename mode's text is a name, not a query.
        WM_COMMAND if hiword(wp.0) == EN_CHANGE => {
            if with(|p| p.mode) == Some(Mode::List) {
                refill();
            }
        }
        WM_ACTIVATE if loword(wp.0) == WA_INACTIVE => hide(),
        WM_ACTIVATE => {
            if let Some(search) = with(|p| p.search) {
                let _ = SetFocus(search);
            }
        }
        // Alt+F4 must not destroy the palette.
        WM_CLOSE => hide(),
        WM_DESTROY => PostQuitMessage(0),
        // Layout is recomputed for the target monitor on every show.
        WM_DPICHANGED => {}
        // A read-only edit (Menu mode) asks with WM_CTLCOLORSTATIC, as does the label.
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            let Some((brush, label)) = with(|p| (p.look.background, p.label)) else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, rgb(if lp.0 == label.0 as isize { DETAIL } else { TEXT }));
            SetBkColor(dc, rgb(BACKGROUND));
            return LRESULT(brush.0 as isize);
        }
        // Sent for each row `show_rows` adds; the fallback covers any sent before
        // the palette state exists.
        WM_MEASUREITEM => {
            let m = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
            let i = m.itemID as usize;
            let h = with(|p| {
                let kind = p.shown.get(i).map_or(EntryKind::Live, |e| e.kind);
                row_height(p.look.dpi, kind, starts_group(&p.shown, i))
            })
            .unwrap_or_else(|| row_height(GetDpiForWindow(hwnd), EntryKind::Live, false));
            m.itemHeight = h as u32;
            return LRESULT(1);
        }
        WM_DRAWITEM => {
            let d = &*(lp.0 as *const DRAWITEMSTRUCT);
            let i = d.itemID as usize;
            with(|p| p.look.draw_row(d, p.shown.get(i), starts_group(&p.shown, i)));
            return LRESULT(1);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// Search box keys. Esc hides. List: Up/Down move the selection, Enter
/// activates, Right at the end of the text opens the row's menu. Menu:
/// Up/Down/Enter pick an action, Left goes back. Rename: Enter saves, Left at
/// the start goes back. Other keys edit the text, except in Menu mode.
unsafe extern "system" fn search_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mode = with(|p| p.mode).unwrap_or(Mode::List);
    let key = (msg == WM_KEYDOWN).then_some(VIRTUAL_KEY(wp.0 as u16));
    match (key, mode) {
        (Some(VK_ESCAPE), _) => hide(),
        (Some(VK_UP), Mode::List | Mode::Menu) => move_selection(false),
        (Some(VK_DOWN), Mode::List | Mode::Menu) => move_selection(true),
        (Some(VK_RETURN), Mode::List) => activate_selected(),
        (Some(VK_RETURN), Mode::Menu) => run_selected_item(),
        (Some(VK_RETURN), Mode::Rename) => save_rename(),
        (Some(VK_RIGHT), Mode::List)
            if opens_menu(caret(hwnd), GetWindowTextLengthW(hwnd) as u32) =>
        {
            if !open_menu() {
                return CallWindowProcW(old_proc(&SEARCH_PROC), hwnd, msg, wp, lp);
            }
        }
        (Some(VK_LEFT), Mode::Menu) => back_to_list(),
        (Some(VK_LEFT), Mode::Rename) if leaves_rename(caret(hwnd)) => back_to_list(),
        (Some(_), Mode::Menu) => {}
        // The edit control beeps at Enter and Esc, and at any key when read-only.
        _ if msg == WM_CHAR && (wp.0 == 0x0D || wp.0 == 0x1B || mode == Mode::Menu) => {}
        _ => return CallWindowProcW(old_proc(&SEARCH_PROC), hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// List: a click activates the row (or runs the action) under the mouse.
/// Swallowing the click keeps keyboard focus in the search box.
unsafe extern "system" fn list_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_LBUTTONDOWN {
        let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, WPARAM(0), lp).0 as usize;
        // High word set: below the last row.
        if hiword(hit) == 0 {
            let i = loword(hit) as usize;
            match with(|p| p.mode) {
                Some(Mode::List) => activate(i),
                Some(Mode::Menu) => run_item(i),
                _ => {}
            }
        }
        return LRESULT(0);
    }
    CallWindowProcW(old_proc(&LIST_PROC), hwnd, msg, wp, lp)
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

/// Right Arrow opens the menu only with a bare caret at the end of the
/// `len`-long text; elsewhere it moves the caret.
fn opens_menu(caret: (u32, u32), len: u32) -> bool {
    caret == (len, len)
}

/// Left Arrow leaves Rename mode only with a bare caret at the start;
/// elsewhere it moves the caret.
fn leaves_rename(caret: (u32, u32)) -> bool {
    caret == (0, 0)
}

/// The name to save when `typed` replaces `old`: trimmed; `None` when blank
/// or unchanged.
fn rename_to(old: &str, typed: &str) -> Option<String> {
    let name = typed.trim();
    (!name.is_empty() && name != old).then(|| name.to_string())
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
    let Some((hwnd, search, label, dispatch)) =
        with(|p| (p.hwnd, p.search, p.label, p.dispatch.clone()))
    else {
        return;
    };
    reset_mode();
    // The window the user was in; the palette itself if already shown, so keep the last.
    let fg = GetForegroundWindow();
    if fg != hwnd {
        with(|p| p.focused = (!fg.0.is_null()).then_some(fg.0 as i64));
    }
    let (work, dpi) = monitor_under_cursor();
    if with(|p| p.look.dpi) != Some(dpi) {
        let look = Look::new(dpi);
        apply_look(search, label, &look);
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
        }
        None => {
            hide();
            log(&format!("palette: entries failed: {}", resp.message));
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

/// The work area and effective DPI of the monitor under the cursor.
pub(super) unsafe fn monitor_under_cursor() -> (RECT, u32) {
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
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

/// Back to List mode without touching the rows: search box editable, label hidden.
unsafe fn reset_mode() {
    let Some((search, label)) = with(|p| {
        p.mode = Mode::List;
        p.menu.clear();
        p.saved = None;
        (p.search, p.label)
    }) else {
        return;
    };
    SendMessageW(search, EM_SETREADONLY, WPARAM(0), LPARAM(0));
    let _ = ShowWindow(label, SW_HIDE);
}

/// Lists the rows for the search box, selecting `initial_selection`.
unsafe fn refill() {
    let Some(search) = with(|p| p.search) else { return };
    let query = window_text(search);
    let Some(selection) = with(|p| {
        p.shown = rows(&p.entries, &query, p.focused);
        initial_selection(&p.shown, &query)
    }) else {
        return;
    };
    show_rows(selection);
}

/// Puts `shown` in the list, selects row `selection` (or the last) and
/// resizes the window to fit, keeping its top-left corner. In Rename mode
/// there are no rows and the label shows above the search box.
unsafe fn show_rows(selection: usize) {
    let Some((hwnd, search, label, list, shapes, dpi, labelled)) = with(|p| {
        let shapes: Vec<(EntryKind, bool)> =
            (0..p.shown.len()).map(|i| (p.shown[i].kind, starts_group(&p.shown, i))).collect();
        (p.hwnd, p.search, p.label, p.list, shapes, p.look.dpi, p.mode == Mode::Rename)
    }) else {
        return;
    };
    let count = shapes.len();
    // Rows have variable heights, so each is added (and measured) on its own.
    SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for _ in 0..count {
        SendMessageW(list, LB_ADDSTRING, WPARAM(0), LPARAM(0));
    }
    if count > 0 {
        SendMessageW(list, LB_SETCURSEL, WPARAM(selection.min(count - 1)), LPARAM(0));
    }
    let _ = InvalidateRect(list, None, BOOL(1));

    let l = layout(dpi, &shapes, labelled);
    let mut outer = RECT { left: 0, top: 0, right: l.width, bottom: l.height };
    let _ = AdjustWindowRectExForDpi(&mut outer, STYLE, BOOL(0), EX_STYLE, dpi);
    let (w, h) = (outer.right - outer.left, outer.bottom - outer.top);
    let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    for (child, r) in [(label, l.label), (search, l.search), (list, l.list)] {
        let _ = MoveWindow(child, r.left, r.top, r.right - r.left, r.bottom - r.top, BOOL(1));
    }
    let _ = ShowWindow(label, if labelled { SW_SHOWNA } else { SW_HIDE });
    let _ = ShowWindow(list, if count > 0 { SW_SHOWNA } else { SW_HIDE });
}

unsafe fn window_text(hwnd: HWND) -> String {
    let mut buf = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// The list's selected row, if any.
unsafe fn selected(list: HWND) -> Option<usize> {
    usize::try_from(SendMessageW(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0).ok()
}

/// Right Arrow in List mode: shows the selected row's actions in place of
/// the rows. False when it has none.
unsafe fn open_menu() -> bool {
    let Some((search, list)) = with(|p| (p.search, p.list)) else { return false };
    let Some(selection) = selected(list) else { return false };
    let query = window_text(search);
    let opened = with(|p| {
        let items = menu_for(&p.shown, selection);
        if items.is_empty() {
            return false;
        }
        let row = p.shown[selection].clone();
        p.shown = items.iter().map(|&item| menu_row(&row, item)).collect();
        p.menu = items;
        p.saved = Some(Saved { query, selection, row });
        p.mode = Mode::Menu;
        true
    });
    if opened != Some(true) {
        return false;
    }
    SendMessageW(search, EM_SETREADONLY, WPARAM(1), LPARAM(0));
    show_rows(0);
    true
}

/// A Menu-mode row for `item`, acting on `row`.
fn menu_row(row: &Entry, item: MenuItem) -> Entry {
    Entry {
        target: row.target.clone(),
        kind: EntryKind::Menu,
        title: item.label().into(),
        detail: String::new(),
        search: String::new(),
        current: false,
        windows: vec![],
        hit: None,
        focused: false,
        terminal_hwnd: None,
        color: None,
        pr: None,
        path: String::new(),
    }
}

/// Back to List mode from a menu or rename: the saved query, with the saved
/// row selected (found by target, as a rename may move it).
unsafe fn back_to_list() {
    let Some((search, saved)) = with(|p| (p.search, p.saved.take())) else { return };
    let Some(saved) = saved else {
        reset_mode();
        return refill();
    };
    // Still out of List mode, so this EN_CHANGE does not refill.
    let _ = SetWindowTextW(search, &HSTRING::from(saved.query.as_str()));
    reset_mode();
    let end = GetWindowTextLengthW(search) as usize;
    SendMessageW(search, EM_SETSEL, WPARAM(end), LPARAM(end as isize));
    let Some(selection) = with(|p| {
        p.shown = rows(&p.entries, &saved.query, p.focused);
        p.shown.iter().position(|e| e.target == saved.row.target).unwrap_or(saved.selection)
    }) else {
        return;
    };
    show_rows(selection);
}

/// Enter in Menu mode: runs the selected action.
unsafe fn run_selected_item() {
    let Some(list) = with(|p| p.list) else { return };
    if let Some(i) = selected(list) {
        run_item(i);
    }
}

/// Runs menu action `i` on the saved row.
unsafe fn run_item(i: usize) {
    let Some((item, target)) =
        with(|p| Some((*p.menu.get(i)?, p.saved.as_ref()?.row.target.clone()))).flatten()
    else {
        return;
    };
    match (item, target) {
        (MenuItem::OpenInNewWorkspace, Target::Window { hwnd }) => {
            switch(Request::NewWorkspace { hwnd }, None)
        }
        (MenuItem::Rename, _) => enter_rename(),
        _ => {}
    }
}

/// Rename mode: the search box holds the saved workspace's name, all selected.
unsafe fn enter_rename() {
    let Some((search, name)) = with(|p| {
        p.mode = Mode::Rename;
        p.shown.clear();
        (p.search, p.saved.as_ref().map(|s| s.row.title.clone()).unwrap_or_default())
    }) else {
        return;
    };
    // EN_CHANGE in Rename mode does not refill.
    let _ = SetWindowTextW(search, &HSTRING::from(name.as_str()));
    SendMessageW(search, EM_SETREADONLY, WPARAM(0), LPARAM(0));
    SendMessageW(search, EM_SETSEL, WPARAM(0), LPARAM(-1));
    show_rows(0);
}

/// Enter in Rename mode: saves the typed name and returns to the list with
/// fresh entries; blank or unchanged returns without saving. A failed save
/// beeps and stays.
unsafe fn save_rename() {
    let Some((search, dispatch, row)) =
        with(|p| Some((p.search, p.dispatch.clone(), p.saved.as_ref()?.row.clone()))).flatten()
    else {
        return;
    };
    let Target::Workspace { id } = row.target else { return back_to_list() };
    let Some(name) = rename_to(&row.title, &window_text(search)) else { return back_to_list() };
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
    back_to_list();
}

unsafe fn move_selection(down: bool) {
    let Some((list, count)) = with(|p| (p.list, p.shown.len())) else { return };
    if let Some(i) = moved(selected(list), down, count) {
        SendMessageW(list, LB_SETCURSEL, WPARAM(i), LPARAM(0));
    }
}

/// Enter: activates the selected row; with no rows it only beeps.
unsafe fn activate_selected() {
    let Some(list) = with(|p| p.list) else { return };
    match selected(list) {
        Some(i) => activate(i),
        None => {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

/// Activates row `i`: `switch` to it, focusing the window the row matched.
unsafe fn activate(i: usize) {
    let Some(row) =
        with(|p| p.shown.get(i).map(|e| (e.target.clone(), e.hit.as_ref().map(|h| h.hwnd))))
    else {
        return;
    };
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

    use std::sync::{mpsc, Arc};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

    use crate::daemon::hotkey_status;
    use crate::ipc::Response;

    #[test]
    fn selection_moves_without_wrapping() {
        assert_eq!(moved(Some(0), true, 3), Some(1));
        assert_eq!(moved(Some(2), true, 3), Some(2));
        assert_eq!(moved(Some(1), false, 3), Some(0));
        assert_eq!(moved(Some(0), false, 3), Some(0));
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
        assert!(leaves_rename((0, 0)));
        assert!(!leaves_rename((2, 2)));
        assert!(!leaves_rename((0, 4)));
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
