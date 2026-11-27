//! The "switched to" toast: a small click-through window on the palette's UI
//! thread showing a desktop name, opaque for `HOLD`, then fading out over
//! `FADE`. Any thread may `notify`; the name reaches the UI thread through a
//! posted message, never a sent one (see `daemon::Dispatch`).
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, Error, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, GetDC, GetTextExtentPoint32W,
    InvalidateRect, ReleaseDC, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_END_ELLIPSIS,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, KillTimer, PostMessageW,
    RegisterClassExW, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow, HWND_TOPMOST,
    LWA_ALPHA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_APP, WM_PAINT,
    WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use super::draw::{font, place, rgb, toast_size, TOAST_FONT};
use super::theme::{BACKGROUND, TEXT};
use super::win32::monitor_under_cursor;

const HOLD: Duration = Duration::from_millis(2500);
const FADE: Duration = Duration::from_millis(500);
/// Timer period while fading.
const FRAME: Duration = Duration::from_millis(30);

const CLASS: PCWSTR = w!("linch-toast");
/// Tool windows show on every virtual desktop; the rest keep it from taking
/// focus or clicks.
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_TOOLWINDOW.0
        | WS_EX_TOPMOST.0
        | WS_EX_NOACTIVATE.0
        | WS_EX_LAYERED.0
        | WS_EX_TRANSPARENT.0,
);
/// Posted to the toast window: show the `PENDING` name.
const WM_SHOW_PENDING: u32 = WM_APP + 1;
const TIMER: usize = 1;

/// The toast window (0: none), for `notify` on any thread.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// The latest name to show; `notify`s in quick succession keep only the last.
static PENDING: Mutex<Option<String>> = Mutex::new(None);

struct Toast {
    hwnd: HWND,
    /// DPI `font` was made for; 0 before the first show.
    dpi: u32,
    font: HFONT,
    text: Vec<u16>,
    shown: Instant,
}

impl Drop for Toast {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.font) };
    }
}

thread_local! {
    static TOAST: RefCell<Option<Toast>> = const { RefCell::new(None) };
}

/// Runs `f` on the toast state, as `win32::with` does for the palette.
fn with<R>(f: impl FnOnce(&mut Toast) -> R) -> Option<R> {
    TOAST.with(|t| t.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Shows `name` in the toast, replacing one on screen. A no-op without a
/// toast window (no UI thread, as in tests).
pub fn notify(name: &str) {
    let h = WINDOW.load(Ordering::SeqCst);
    if h == 0 {
        return;
    }
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.to_string());
    let _ = unsafe { PostMessageW(HWND(h as *mut _), WM_SHOW_PENDING, WPARAM(0), LPARAM(0)) };
}

/// Creates the hidden toast window on the calling thread, which must pump
/// messages until `destroy`.
pub(super) unsafe fn create(instance: HINSTANCE) -> windows::core::Result<()> {
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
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
    let hwnd = CreateWindowExW(
        EX_STYLE,
        CLASS,
        w!("linch"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        instance,
        None,
    )?;
    let font = HFONT::default();
    TOAST.set(Some(Toast {
        hwnd,
        dpi: 0,
        font,
        text: Vec::new(),
        shown: Instant::now(),
    }));
    WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
    Ok(())
}

/// Destroys the toast window made by `create` on this thread.
pub(super) unsafe fn destroy() {
    WINDOW.store(0, Ordering::SeqCst);
    if let Some(t) = TOAST.take() {
        let _ = DestroyWindow(t.hwnd);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SHOW_PENDING => {
            let name = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(name) = name {
                show(&name);
            }
        }
        WM_TIMER if wp.0 == TIMER => tick(),
        WM_PAINT => paint(hwnd),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// Shows `name` opaque, centred in the upper part of the monitor under the
/// cursor, and (re)starts the fade timer.
unsafe fn show(name: &str) {
    let Some(hwnd) = with(|t| t.hwnd) else { return };
    let (work, dpi) = monitor_under_cursor();
    if with(|t| t.dpi) != Some(dpi) {
        let new = font(TOAST_FONT, dpi);
        if let Some(old) = with(|t| {
            t.dpi = dpi;
            std::mem::replace(&mut t.font, new)
        }) {
            let _ = DeleteObject(old);
        }
    }
    let text: Vec<u16> = name.encode_utf16().collect();
    let Some(f) = with(|t| t.font) else { return };
    let (w, h) = toast_size(measure(f, &text), dpi, work.right - work.left);
    let (x, y) = place(work, w, h);
    with(|t| {
        t.text = text;
        t.shown = Instant::now();
    });
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
    let _ = InvalidateRect(hwnd, None, BOOL(1));
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    SetTimer(hwnd, TIMER, millis(next_tick(Duration::ZERO)), None);
}

/// Width and height of `text` in `font`, in px.
unsafe fn measure(font: HFONT, text: &[u16]) -> (i32, i32) {
    let dc = GetDC(None);
    let old = SelectObject(dc, font);
    let mut size = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, text, &mut size);
    SelectObject(dc, old);
    ReleaseDC(None, dc);
    (size.cx, size.cy)
}

/// `WM_TIMER`: fades a step, or hides once faded out.
unsafe fn tick() {
    let Some((hwnd, shown)) = with(|t| (t.hwnd, t.shown)) else {
        return;
    };
    let elapsed = shown.elapsed();
    match alpha_at(elapsed) {
        Some(alpha) => {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            SetTimer(hwnd, TIMER, millis(next_tick(elapsed)), None);
        }
        None => {
            let _ = KillTimer(hwnd, TIMER);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    if let Some((f, mut text)) = with(|t| (t.font, t.text.clone())) {
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(TEXT));
        let old = SelectObject(dc, f);
        let format = DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        DrawTextW(dc, &mut text, &mut r, format);
        SelectObject(dc, old);
    }
    let _ = EndPaint(hwnd, &ps);
}

fn millis(d: Duration) -> u32 {
    d.as_millis().try_into().unwrap_or(u32::MAX)
}

/// Opacity `elapsed` after the toast was shown: opaque for `HOLD`, then
/// linear down over `FADE`; `None` once faded out.
fn alpha_at(elapsed: Duration) -> Option<u8> {
    let Some(into) = elapsed.checked_sub(HOLD) else {
        return Some(255);
    };
    let left = FADE.checked_sub(into).filter(|d| !d.is_zero())?;
    Some((255 * left.as_millis() / FADE.as_millis()) as u8)
}

/// Delay until the next timer tick: the rest of the hold, then one frame.
fn next_tick(elapsed: Duration) -> Duration {
    HOLD.checked_sub(elapsed)
        .filter(|d| !d.is_zero())
        .unwrap_or(FRAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn opaque_during_hold() {
        assert_eq!(alpha_at(ms(0)), Some(255));
        assert_eq!(alpha_at(ms(2499)), Some(255));
    }

    #[test]
    fn fades_linearly_then_ends() {
        assert_eq!(alpha_at(ms(2500)), Some(255));
        assert_eq!(alpha_at(ms(2750)), Some(127));
        assert_eq!(alpha_at(ms(2999)), Some(0));
        assert_eq!(alpha_at(ms(3000)), None);
        assert_eq!(alpha_at(ms(60_000)), None);
    }

    #[test]
    fn ticks_once_after_hold_then_every_frame() {
        assert_eq!(next_tick(ms(0)), HOLD);
        assert_eq!(next_tick(ms(2400)), ms(100));
        assert_eq!(next_tick(ms(2500)), ms(30));
        assert_eq!(next_tick(ms(2800)), ms(30));
    }

    #[test]
    #[ignore = "shows a real toast window on screen"]
    fn toast_window_creates_shows_and_destroys() {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, IsWindowVisible, PeekMessageW, MSG, PM_REMOVE,
        };
        std::thread::spawn(|| unsafe {
            create(GetModuleHandleW(None).unwrap().into()).unwrap();
            let hwnd = with(|t| t.hwnd).unwrap();
            notify("linch toast test");
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            assert!(IsWindowVisible(hwnd).as_bool());
            assert_eq!(
                with(|t| String::from_utf16_lossy(&t.text)).unwrap(),
                "linch toast test"
            );
            destroy();
            assert_eq!(WINDOW.load(Ordering::SeqCst), 0);
            notify("ignored");
        })
        .join()
        .unwrap();
    }
}
