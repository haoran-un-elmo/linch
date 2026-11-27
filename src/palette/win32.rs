//! The palette UI thread: a hidden topmost popup with a search box and an
//! owner-drawn list, shown by the Win+Alt+Space hotkey and hidden, never
//! destroyed, between uses. The thread also owns the switch toast. It
//! reaches the daemon worker only via `Dispatch`, which blocks without
//! pumping messages (see `activate` for how an `Activate` copes with that).
use std::cell::{Cell, RefCell};
use std::sync::Once;
use std::thread::LocalKey;

use windows::core::{w, Error, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, SetBkColor, SetTextColor,
    HDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{SetWindowTheme, DRAWITEMSTRUCT, MEASUREITEMSTRUCT};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_WIN, VK_DOWN, VK_ESCAPE,
    VK_RETURN, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DisableProcessWindowsGhosting,
    DispatchMessageW, GetCursorPos, GetMessageW, GetShellWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow, PeekMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, EN_CHANGE,
    ES_AUTOHSCROLL, GWLP_WNDPROC, GWL_EXSTYLE, HWND_TOPMOST, IDC_ARROW,
    LBS_NOINTEGRALHEIGHT, LBS_OWNERDRAWVARIABLE, LB_ADDSTRING, LB_GETCURSEL, LB_ITEMFROMPOINT,
    LB_RESETCONTENT, LB_SETCURSEL, LWA_ALPHA, MB_ICONWARNING, MSG, PM_REMOVE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNA, WA_INACTIVE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_CTLCOLORLISTBOX, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYFIRST, WM_KEYLAST, WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MOUSEFIRST, WM_MOUSELAST,
    WM_SETFONT, WNDCLASSEXW, WNDPROC, WS_BORDER, WS_CHILD, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};

use super::draw::{layout, place, rgb, row_height, Look, BACKGROUND, TEXT};
use super::{filter, starts_group, toast, Entry};
use crate::daemon::{log, set_hotkey_status, Dispatch};
use crate::ipc::Request;
use crate::winsys::{RealWinSys, WinSys};

const HOTKEY_ID: i32 = 1;
const CLASS: PCWSTR = w!("linch-palette");
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_BORDER.0);
/// Layered so `activate` can make it invisible without hiding it.
const EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0);

struct Palette {
    dispatch: Dispatch,
    hwnd: HWND,
    search: HWND,
    list: HWND,
    look: Look,
    /// From the last `Entries` request.
    entries: Vec<Entry>,
    /// `entries` filtered by the search box: the list's rows.
    shown: Vec<Entry>,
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
    let l = layout(look.dpi, &[]);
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
    let list = child(
        w!("LISTBOX"),
        WS_VSCROLL.0 | (LBS_OWNERDRAWVARIABLE | LBS_NOINTEGRALHEIGHT) as u32,
    )?;
    let _ = SetWindowTheme(list, w!("DarkMode_Explorer"), None);
    SEARCH_PROC.set(SetWindowLongPtrW(search, GWLP_WNDPROC, search_proc as *const () as isize));
    LIST_PROC.set(SetWindowLongPtrW(list, GWLP_WNDPROC, list_proc as *const () as isize));
    apply_look(search, &look);
    PALETTE.set(Some(Palette {
        dispatch,
        hwnd,
        search,
        list,
        look,
        entries: Vec::new(),
        shown: Vec::new(),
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

/// Points the search box at `look`'s font. List rows take `look`'s size
/// when `refill` adds them.
unsafe fn apply_look(search: HWND, look: &Look) {
    SendMessageW(search, WM_SETFONT, WPARAM(look.search_font.0 as usize), LPARAM(1));
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => show(),
        WM_COMMAND if hiword(wp.0) == EN_CHANGE => refill(),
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
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let Some(brush) = with(|p| p.look.background) else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            let dc = HDC(wp.0 as *mut _);
            SetTextColor(dc, rgb(TEXT));
            SetBkColor(dc, rgb(BACKGROUND));
            return LRESULT(brush.0 as isize);
        }
        // Sent for each row `refill` adds; the fallback covers any sent before
        // the palette state exists.
        WM_MEASUREITEM => {
            let m = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
            let i = m.itemID as usize;
            let h = with(|p| row_height(p.look.dpi, starts_group(&p.shown, i)))
                .unwrap_or_else(|| row_height(GetDpiForWindow(hwnd), false));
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

/// Search box: Up/Down move the selection, Enter activates, Esc hides.
unsafe extern "system" fn search_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_KEYDOWN if wp.0 == VK_UP.0 as usize => move_selection(false),
        WM_KEYDOWN if wp.0 == VK_DOWN.0 as usize => move_selection(true),
        WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => activate_selected(),
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => hide(),
        // The edit control beeps at these.
        WM_CHAR if wp.0 == 0x0D || wp.0 == 0x1B => {}
        _ => return CallWindowProcW(old_proc(&SEARCH_PROC), hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// List: a click activates the row under the mouse. Swallowing the click
/// keeps keyboard focus in the search box.
unsafe extern "system" fn list_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_LBUTTONDOWN {
        let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, WPARAM(0), lp).0 as usize;
        // High word set: below the last row.
        if hiword(hit) == 0 {
            activate(loword(hit) as usize);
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

/// `WM_HOTKEY`: shows the palette on the monitor under the cursor, search
/// reset and listing the last entries, takes the focus, then fetches fresh
/// entries. Focus comes first so keys typed straight after the hotkey queue
/// up here, not in the previous window; they apply after the refill.
unsafe fn show() {
    let Some((hwnd, search, dispatch)) = with(|p| (p.hwnd, p.search, p.dispatch.clone()))
    else {
        return;
    };
    let (work, dpi) = monitor_under_cursor();
    if with(|p| p.look.dpi) != Some(dpi) {
        let look = Look::new(dpi);
        apply_look(search, &look);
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
}

/// Filters the cached entries by the search box, selects the first row and
/// resizes the window to the row count, keeping its top-left corner.
unsafe fn refill() {
    let Some((hwnd, search, list)) = with(|p| (p.hwnd, p.search, p.list)) else { return };
    let query = window_text(search);
    let Some((titled, dpi)) = with(|p| {
        p.shown = filter(&p.entries, &query);
        let titled: Vec<bool> = (0..p.shown.len()).map(|i| starts_group(&p.shown, i)).collect();
        (titled, p.look.dpi)
    }) else {
        return;
    };
    let count = titled.len();
    // Rows have variable heights, so each is added (and measured) on its own.
    SendMessageW(list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
    for _ in 0..count {
        SendMessageW(list, LB_ADDSTRING, WPARAM(0), LPARAM(0));
    }
    if count > 0 {
        SendMessageW(list, LB_SETCURSEL, WPARAM(0), LPARAM(0));
    }
    let _ = InvalidateRect(list, None, BOOL(1));

    let l = layout(dpi, &titled);
    let mut outer = RECT { left: 0, top: 0, right: l.width, bottom: l.height };
    let _ = AdjustWindowRectExForDpi(&mut outer, STYLE, BOOL(0), EX_STYLE, dpi);
    let (w, h) = (outer.right - outer.left, outer.bottom - outer.top);
    let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    for (child, r) in [(search, l.search), (list, l.list)] {
        let _ = MoveWindow(child, r.left, r.top, r.right - r.left, r.bottom - r.top, BOOL(1));
    }
    let _ = ShowWindow(list, if count > 0 { SW_SHOWNA } else { SW_HIDE });
}

unsafe fn window_text(hwnd: HWND) -> String {
    let mut buf = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn move_selection(down: bool) {
    let Some((list, count)) = with(|p| (p.list, p.shown.len())) else { return };
    let current = usize::try_from(SendMessageW(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0).ok();
    if let Some(i) = moved(current, down, count) {
        SendMessageW(list, LB_SETCURSEL, WPARAM(i), LPARAM(0));
    }
}

/// Enter: activates the selected row; with no rows it only beeps.
unsafe fn activate_selected() {
    let Some(list) = with(|p| p.list) else { return };
    match usize::try_from(SendMessageW(list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0) {
        Ok(i) => activate(i),
        Err(_) => {
            let _ = MessageBeep(MB_ICONWARNING);
        }
    }
}

/// Activates row `i`. The palette must stay the foreground window until the
/// switch is done: hidden, it would hand the foreground to the previous
/// window, and Windows would follow that window back to its desktop. So it
/// turns invisible and click-through (also for the up to 30 s a restore
/// takes), focuses the window the row matched, else what the worker names,
/// and only then hides. A failure beeps.
unsafe fn activate(i: usize) {
    let Some((hwnd, row, dispatch)) = with(|p| {
        let row = p.shown.get(i).map(|e| (e.target.clone(), e.hit.as_ref().map(|h| h.hwnd)));
        (p.hwnd, row, p.dispatch.clone())
    }) else {
        return;
    };
    let (target, hit) = match row {
        Some((target, hit)) => (target, hit),
        None => return hide(),
    };
    see_through(hwnd, true);
    let resp = dispatch(Request::Activate(target));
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
