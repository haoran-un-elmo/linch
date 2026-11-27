//! Production `WinSys` over the `winvd` crate and Win32.

use std::ffi::OsStr;
use std::path::Path;

use anyhow::{anyhow, bail, Result};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};
use windows::core::{s, PCSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, COLORREF, ERROR_SUCCESS, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_CREATION_FLAGS,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowThreadProcessId, InternalGetWindowText, IsIconic, IsWindow, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER, SW_RESTORE,
    WM_CLOSE, WS_EX_TOOLWINDOW,
};
use winvd::Desktop;

use super::{refuse_first_desktop, DesktopInfo, WinSys, WindowInfo};
use crate::process;
use crate::state::Accent;
use crate::workspace::CHROME_CLASS;

const CHROME_APP_PATH: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe";
const CHROME_DEFAULT: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";

pub struct RealWinSys;

/// uxtheme's accent pair; colours are GDI `0x00BBGGRR`.
#[repr(C)]
struct Pref {
    start: COLORREF,
    accent: COLORREF,
}

type GetColorPref = unsafe extern "system" fn(*mut Pref, BOOL) -> windows::core::HRESULT;
type SetColorPref = unsafe extern "system" fn(*const Pref, BOOL) -> windows::core::HRESULT;

/// uxtheme's `GetUserColorPreference` (by name) and `SetUserColorPreference`.
/// The setter is undocumented and exported only by ordinal 122.
fn color_pref_fns() -> Result<(GetColorPref, SetColorPref)> {
    unsafe {
        let m = LoadLibraryW(&HSTRING::from("uxtheme.dll"))?;
        let get = GetProcAddress(m, s!("GetUserColorPreference"))
            .ok_or_else(|| anyhow!("uxtheme: GetUserColorPreference missing"))?;
        let set = GetProcAddress(m, PCSTR(122usize as *const u8))
            .ok_or_else(|| anyhow!("uxtheme: ordinal 122 (SetUserColorPreference) missing"))?;
        Ok((std::mem::transmute(get), std::mem::transmute(set)))
    }
}

/// `0xRRGGBB` to GDI `0x00BBGGRR`.
fn to_colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

/// GDI `0x00BBGGRR` back to `0xRRGGBB`.
fn from_colorref(c: COLORREF) -> u32 {
    ((c.0 & 0xFF) << 16) | (c.0 & 0xFF00) | ((c.0 >> 16) & 0xFF)
}

/// The window with keyboard focus, or 0 if none.
pub fn foreground_window() -> i64 {
    unsafe { GetForegroundWindow() }.0 as i64
}

fn hwnd(h: i64) -> HWND {
    HWND(h as isize as *mut _)
}

fn parse_guid(guid: &str) -> Result<GUID> {
    GUID::try_from(guid).map_err(|e| anyhow!("invalid desktop guid {guid:?}: {e}"))
}

fn desktop(guid: &str) -> Result<Desktop> {
    Ok(Desktop::from(parse_guid(guid)?))
}

fn guid_of(d: &Desktop) -> Result<String> {
    Ok(format!("{:?}", d.get_id().map_err(|e| anyhow!("{e:?}"))?))
}

/// Visible, unowned, non-tool windows with a title, of other processes: what
/// the user sees as app windows. Sends no window messages, which a hung app
/// would never answer, stalling the daemon's worker.
fn is_user_window(h: HWND) -> bool {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    foreign_and(pid, unsafe { GetCurrentProcessId() }, || unsafe {
        IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.0.is_null())
            && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
            && has_title(h)
    })
}

/// Whether `h` has a non-empty title. `InternalGetWindowText` reads it
/// without sending `WM_GETTEXT`, unlike `GetWindowText*`.
fn has_title(h: HWND) -> bool {
    let mut buf = [0u16; 2];
    unsafe { InternalGetWindowText(h, &mut buf) > 0 }
}

/// The full title of `h`, read without sending `WM_GETTEXT`.
fn title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { InternalGetWindowText(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// Full path of the executable of the process owning window `h`. Needs only
/// limited query rights, so it works for most other users' and elevated
/// processes too; `None` if even that is denied or the window is gone.
fn process_image(h: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let r = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    };
    let _ = unsafe { CloseHandle(process) };
    r.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Whether executable path `path` is named `chrome.exe` (any case).
fn is_chrome_image(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|n| n.eq_ignore_ascii_case("chrome.exe"))
}

/// `check()` for another process's window; false, without calling it, for
/// our own: the daemon's palette is never an app window.
fn foreign_and(window_pid: u32, own_pid: u32, check: impl FnOnce() -> bool) -> bool {
    window_pid != own_pid && check()
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    let v = &mut *(lp.0 as *mut Vec<HWND>);
    if is_user_window(h) {
        v.push(h);
    }
    BOOL(1)
}

/// Every `is_user_window`, in z-order (topmost first, as `EnumWindows` lists them).
fn user_windows() -> Result<Vec<HWND>> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize)) }
        .map_err(|e| anyhow!("EnumWindows: {e}"))?;
    Ok(all)
}

/// The default value of `root\subkey` as a string, without surrounding quotes.
fn registry_default(root: HKEY, subkey: &str) -> Option<String> {
    let subkey = HSTRING::from(subkey);
    let mut buf = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            &subkey,
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if r != ERROR_SUCCESS {
        return None;
    }
    let s = &buf[..bytes as usize / 2];
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    Some(String::from_utf16_lossy(&s[..end]).trim_matches('"').to_string())
}

impl WinSys for RealWinSys {
    fn is_window(&self, h: i64) -> bool {
        unsafe { IsWindow(hwnd(h)).as_bool() }
    }

    fn window_class(&self, h: i64) -> Option<String> {
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd(h), &mut buf) } as usize;
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
    }

    fn desktops(&self) -> Result<Vec<DesktopInfo>> {
        winvd::get_desktops()
            .map_err(|e| anyhow!("{e:?}"))?
            .iter()
            .map(|d| {
                Ok(DesktopInfo {
                    guid: guid_of(d)?,
                    name: d.get_name().unwrap_or_default(),
                })
            })
            .collect()
    }

    fn current_desktop(&self) -> Result<String> {
        guid_of(&winvd::get_current_desktop().map_err(|e| anyhow!("{e:?}"))?)
    }

    fn create_desktop(&self, name: &str) -> Result<String> {
        let d = winvd::create_desktop().map_err(|e| anyhow!("{e:?}"))?;
        let d = named_or_removed(
            d,
            |d| d.set_name(name).map_err(|e| anyhow!("{e:?}")),
            |d| {
                if let Ok(guid) = guid_of(d) {
                    let _ = self.remove_desktop(&guid);
                }
            },
        )?;
        guid_of(&d)
    }

    fn rename_desktop(&self, guid: &str, name: &str) -> Result<()> {
        let target = desktop(guid)?;
        refuse_first_desktop(target.get_index().map_err(|e| anyhow!("{e:?}"))? as usize)?;
        target.set_name(name).map_err(|e| anyhow!("{e:?}"))
    }

    fn move_window(&self, h: i64, guid: &str) -> Result<()> {
        winvd::move_window_to_desktop(desktop(guid)?, &hwnd(h)).map_err(|e| anyhow!("{e:?}"))
    }

    fn switch_to(&self, guid: &str) -> Result<()> {
        winvd::switch_desktop(desktop(guid)?).map_err(|e| anyhow!("{e:?}"))
    }

    /// Remaining windows go to the previous desktop. Fails for the first desktop.
    fn remove_desktop(&self, guid: &str) -> Result<()> {
        let target = desktop(guid)?;
        let index = target.get_index().map_err(|e| anyhow!("{e:?}"))?;
        refuse_first_desktop(index as usize)?;
        winvd::remove_desktop(target, Desktop::from(index - 1)).map_err(|e| anyhow!("{e:?}"))
    }

    fn windows_on_desktop(&self, guid: &str) -> Result<Vec<i64>> {
        let target = parse_guid(guid)?;
        keep_matches(user_windows()?.into_iter().map(|h| {
            let on_target = winvd::get_desktop_by_window(h)
                .and_then(|d| d.get_id())
                .map(|id| id == target);
            (h.0 as i64, on_target)
        }))
    }

    fn window_list(&self) -> Result<Vec<WindowInfo>> {
        let lookups = user_windows()?.into_iter().map(|h| {
            let guid = winvd::get_desktop_by_window(h)
                .and_then(|d| d.get_id())
                .map(|g| format!("{g:?}"));
            (h, guid)
        });
        Ok(keep_listed(lookups)?
            .into_iter()
            .map(|(h, guid)| {
                let app = process_image(h)
                    .and_then(|p| Path::new(&p).file_stem().and_then(OsStr::to_str).map(str::to_string))
                    .unwrap_or_default();
                WindowInfo { hwnd: h.0 as i64, desktop_guid: guid, title: title(h), app }
            })
            .collect())
    }

    fn is_minimized(&self, h: i64) -> bool {
        unsafe { IsIconic(hwnd(h)).as_bool() }
    }

    /// Windows may refuse `SetForegroundWindow` to a process that is not in
    /// the foreground; that is reported as an error. Restores asynchronously,
    /// so a hung window cannot block the caller.
    fn focus_window(&self, h: i64) -> Result<()> {
        let w = hwnd(h);
        unsafe {
            if IsIconic(w).as_bool() {
                let _ = ShowWindowAsync(w, SW_RESTORE);
            }
            if !SetForegroundWindow(w).as_bool() {
                bail!("Windows refused to focus window {h}");
            }
        }
        Ok(())
    }

    fn launch(&self, program: &str, args: &[String]) -> Result<()> {
        let line = process::command_line(program, args);
        process::spawn(OsStr::new(&line), PROCESS_CREATION_FLAGS(0))
            .map_err(|e| anyhow!("starting {line}: {e}"))
    }

    fn top_windows(&self, class: &str) -> Result<Vec<i64>> {
        Ok(user_windows()?
            .into_iter()
            .map(|h| h.0 as i64)
            .filter(|&h| self.window_class(h).as_deref() == Some(class))
            .collect())
    }

    fn is_chrome_window(&self, h: i64) -> bool {
        self.window_class(h).as_deref() == Some(CHROME_CLASS)
            && is_user_window(hwnd(h))
            && process_image(hwnd(h)).is_some_and(|p| is_chrome_image(&p))
    }

    fn close_window(&self, h: i64) -> Result<()> {
        unsafe { PostMessageW(hwnd(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .map_err(|e| anyhow!("closing window {h}: {e}"))
    }

    fn accent(&self) -> Result<Accent> {
        let (get, _) = color_pref_fns()?;
        let mut p = Pref { start: COLORREF(0), accent: COLORREF(0) };
        unsafe { get(&mut p, BOOL(0)) }.ok()?;
        Ok(Accent { start: from_colorref(p.start), accent: from_colorref(p.accent) })
    }

    fn set_accent(&self, a: Accent) -> Result<()> {
        let (_, set) = color_pref_fns()?;
        let p = Pref { start: to_colorref(a.start), accent: to_colorref(a.accent) };
        unsafe { set(&p, BOOL(1)) }.ok()?;
        Ok(())
    }

    fn light_mode(&self) -> bool {
        let mut v = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let err = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                &HSTRING::from("SystemUsesLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut v as *mut u32 as *mut _),
                Some(&mut size),
            )
        };
        err == ERROR_SUCCESS && v == 1
    }

    fn set_wallpaper(&self, guid: &str, path: &str) -> Result<()> {
        desktop(guid)?.set_wallpaper(path).map_err(|e| anyhow!("{e:?}"))
    }

    /// The App Paths registration (machine, then user), else the default
    /// install location; the first that names an existing file.
    fn chrome_path(&self) -> Result<String> {
        [
            registry_default(HKEY_LOCAL_MACHINE, CHROME_APP_PATH),
            registry_default(HKEY_CURRENT_USER, CHROME_APP_PATH),
            Some(CHROME_DEFAULT.to_string()),
        ]
        .into_iter()
        .flatten()
        .find(|p| Path::new(p).is_file())
        .ok_or_else(|| anyhow!("Chrome not found (no App Paths entry, no {CHROME_DEFAULT})"))
    }
}

/// Names a newly created desktop `d`, removing it (best effort) if naming
/// fails: an unnamed leftover would look like one of the user's own desktops.
fn named_or_removed<D>(
    d: D,
    set_name: impl FnOnce(&D) -> Result<()>,
    remove: impl FnOnce(&D),
) -> Result<D> {
    if let Err(e) = set_name(&d) {
        remove(&d);
        return Err(e);
    }
    Ok(d)
}

/// Windows whose lookup returned `Ok(true)`. `WindowNotFound` is skipped: some UWP system
/// windows (Settings, Input Experience) always report it. Any other lookup error, or every
/// lookup failing, is an error, so a broken winvd is not read as an empty desktop.
/// Residual risk: a real window reporting `WindowNotFound` counts as absent, and if its
/// desktop is removed Windows moves it to the neighbouring desktop.
fn keep_matches(
    items: impl IntoIterator<Item = (i64, winvd::Result<bool>)>,
) -> Result<Vec<i64>> {
    let mut matched = Vec::new();
    let mut succeeded = false;
    let mut not_found = 0;
    for (h, r) in items {
        match r {
            Ok(m) => {
                succeeded = true;
                if m {
                    matched.push(h);
                }
            }
            Err(winvd::Error::WindowNotFound) => not_found += 1,
            Err(e) => return Err(anyhow!("desktop lookup failed for window {h}: {e:?}")),
        }
    }
    if !succeeded && not_found > 0 {
        return Err(anyhow!("desktop lookup failed for all {not_found} window(s): WindowNotFound"));
    }
    Ok(matched)
}

/// The windows whose desktop lookup succeeded. Failed lookups (UWP core
/// windows fail with WindowNotFound on a working winvd) are skipped, but if
/// every lookup of a non-empty list failed, winvd is broken: an error.
fn keep_listed<K, T>(
    items: impl IntoIterator<Item = (K, winvd::Result<T>)>,
) -> Result<Vec<(K, T)>> {
    let mut kept = Vec::new();
    let mut failed = Vec::new();
    for (k, r) in items {
        match r {
            Ok(v) => kept.push((k, v)),
            Err(e) => failed.push(e),
        }
    }
    if kept.is_empty() && !failed.is_empty() {
        return Err(anyhow!("desktop lookup failed for all {} window(s): {:?}", failed.len(), failed[0]));
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    use winvd::Error::{ComError, WindowNotFound};

    #[test]
    fn colorref_round_trips() {
        assert_eq!(to_colorref(0x2D4F7C).0, 0x7C4F2D);
        assert_eq!(from_colorref(to_colorref(0x2D4F7C)), 0x2D4F7C);
    }

    // Writes the current accent back unchanged: no visible change.
    #[test]
    #[ignore = "writes the real accent colour"]
    fn real_accent_round_trips() {
        let before = RealWinSys.accent().unwrap();
        RealWinSys.set_accent(before).unwrap();
        let after = RealWinSys.accent().unwrap();
        println!("accent {before:?} -> {after:?}, light_mode {}", RealWinSys.light_mode());
        assert_eq!(before, after);
    }

    #[test]
    fn keep_listed_skips_failures_but_not_when_all_fail() {
        let kept = keep_listed([(1, Err(WindowNotFound)), (2, Ok("g"))]).unwrap();
        assert_eq!(kept, vec![(2, "g")]);
        assert!(keep_listed::<i64, &str>([]).unwrap().is_empty());
        let r = keep_listed::<i64, &str>([(1, Err(WindowNotFound)), (2, Err(WindowNotFound))]);
        assert!(r.unwrap_err().to_string().contains("all 2 window(s)"));
    }

    #[test]
    fn keep_matches_all_errors_is_err() {
        let r = keep_matches([(1, Err(WindowNotFound)), (2, Err(WindowNotFound))]);
        assert!(r.unwrap_err().to_string().contains("all 2 window(s)"));
    }

    // UWP core windows (Settings, Input Experience) fail lookup with WindowNotFound on a
    // working winvd; they must not hide that the target desktop is empty.
    #[test]
    fn keep_matches_window_not_found_beside_non_match_is_empty() {
        let r = keep_matches([(1, Err(WindowNotFound)), (2, Ok(false))]);
        assert_eq!(r.unwrap(), Vec::<i64>::new());
    }

    #[test]
    fn keep_matches_window_not_found_beside_match_keeps_match() {
        let r = keep_matches([(1, Err(WindowNotFound)), (2, Ok(true)), (3, Ok(false))]);
        assert_eq!(r.unwrap(), vec![2]);
    }

    #[test]
    fn keep_matches_other_error_is_err() {
        let other = || Err(ComError(windows::core::HRESULT(-1)));
        let r = keep_matches([(1, other()), (2, Ok(false))]);
        assert!(r.unwrap_err().to_string().contains("window 1"));
        assert!(keep_matches([(1, other()), (2, Ok(true))]).is_err());
    }

    #[test]
    fn keep_matches_no_errors_no_match_is_empty() {
        assert_eq!(keep_matches([(1, Ok(false))]).unwrap(), Vec::<i64>::new());
        assert_eq!(keep_matches([]).unwrap(), Vec::<i64>::new());
    }

    #[test]
    fn own_windows_are_skipped_without_checking() {
        let checked = std::cell::Cell::new(false);
        assert!(!foreign_and(7, 7, || {
            checked.set(true);
            true
        }));
        assert!(!checked.get());
        assert!(foreign_and(8, 7, || true));
        assert!(!foreign_and(8, 7, || false));
    }

    // A hidden window of this process; `has_title` reads it without messages.
    #[test]
    fn has_title_reads_window_text() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPED,
        };
        let make = |title| unsafe {
            let ex = WINDOW_EX_STYLE(0);
            let (x, y, cx, cy) = (0, 0, 10, 10);
            CreateWindowExW(ex, w!("STATIC"), title, WS_OVERLAPPED, x, y, cx, cy, None, None, None, None)
                .unwrap()
        };
        let (titled, untitled) = (make(w!("linch test")), make(w!("")));
        assert!(has_title(titled));
        assert!(!has_title(untitled));
        assert!(!has_title(HWND(std::ptr::null_mut())));
        unsafe {
            DestroyWindow(titled).unwrap();
            DestroyWindow(untitled).unwrap();
        }
    }

    #[test]
    fn chrome_image_is_matched_by_file_name() {
        for yes in [r"C:\Program Files\Google\Chrome\Application\chrome.exe", r"D:\x\CHROME.EXE"] {
            assert!(is_chrome_image(yes), "{yes}");
        }
        for no in [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Users\u\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            r"C:\x\chrome.exe.bak",
            r"C:\chrome.exe\Code.exe",
            "",
        ] {
            assert!(!is_chrome_image(no), "{no}");
        }
    }

    // A hidden window of this test process: its image is this test binary,
    // and it is not Chrome (wrong class, own process, hidden).
    #[test]
    fn process_image_names_the_owning_executable() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPED,
        };
        let h = unsafe {
            let ex = WINDOW_EX_STYLE(0);
            let (x, y, cx, cy) = (0, 0, 10, 10);
            CreateWindowExW(ex, w!("STATIC"), w!("linch test"), WS_OVERLAPPED, x, y, cx, cy, None, None, None, None)
                .unwrap()
        };
        let image = process_image(h).unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(Path::new(&image).file_name(), exe.file_name(), "{image}");
        assert!(!RealWinSys.is_chrome_window(h.0 as i64));
        unsafe { DestroyWindow(h).unwrap() };
        assert_eq!(process_image(h), None);
    }

    // Read-only: prints what palette search sees.
    #[test]
    #[ignore = "reads the machine's open windows"]
    fn real_window_list_prints() {
        let t = std::time::Instant::now();
        let list = RealWinSys.window_list().unwrap();
        println!("{} windows in {:?}", list.len(), t.elapsed());
        for w in list {
            println!("{}  {}  ·  {}", &w.desktop_guid[..9], w.title, w.app);
        }
    }

    // Read-only: lists the machine's Chrome-class windows and checks that
    // exactly those owned by chrome.exe count as Chrome.
    #[test]
    #[ignore = "reads the machine's open windows"]
    fn real_chrome_windows_are_chrome_exe() {
        let ws = RealWinSys;
        let mut chrome = 0;
        for h in ws.top_windows(CHROME_CLASS).unwrap() {
            let image = process_image(hwnd(h));
            let is_chrome = ws.is_chrome_window(h);
            println!("{h}: {image:?} chrome={is_chrome}");
            assert_eq!(is_chrome, image.as_deref().is_some_and(is_chrome_image));
            chrome += usize::from(is_chrome);
        }
        println!("{chrome} chrome.exe window(s)");
    }

    #[test]
    fn named_or_removed_removes_on_naming_failure() {
        let removed = std::cell::Cell::new(false);
        let r = named_or_removed(1, |_| Err(anyhow!("no name")), |_| removed.set(true));
        assert_eq!(r.unwrap_err().to_string(), "no name");
        assert!(removed.get());
    }

    #[test]
    fn named_or_removed_keeps_named_desktop() {
        let removed = std::cell::Cell::new(false);
        assert_eq!(named_or_removed(1, |_| Ok(()), |_| removed.set(true)).unwrap(), 1);
        assert!(!removed.get());
    }

    #[test]
    #[ignore = "reads the machine's Chrome install"]
    fn real_chrome_path_exists() {
        let p = RealWinSys.chrome_path().unwrap();
        println!("chrome: {p}");
        assert!(Path::new(&p).is_file());
    }

    // Exercises launch (wt.exe is an App Execution Alias), top_windows,
    // wait_for_new_window and close_window together.
    #[test]
    #[ignore = "opens and closes a Windows Terminal window"]
    fn real_launch_discover_close_terminal() {
        use crate::winsys::discover::wait_for_new_window;
        use std::time::{Duration, Instant};
        const TERM: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
        let ws = RealWinSys;
        let before = ws.top_windows(TERM).unwrap();
        let args = ["-w", "new", "cmd", "/k"].map(String::from);
        ws.launch("wt.exe", &args).unwrap();
        let h = wait_for_new_window(
            &ws,
            TERM,
            &before,
            Duration::from_secs(10),
            Duration::from_millis(100),
            &|_| true,
        )
        .unwrap();
        println!("new terminal window {h}");
        ws.close_window(h).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while ws.is_window(h) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!ws.is_window(h), "window {h} still open");
    }

    #[test]
    #[ignore = "touches the real virtual desktops"]
    fn real_create_rename_remove_round_trip() {
        let ws = RealWinSys;
        let start = ws.desktops().unwrap();
        println!("before: {:?}", start.iter().map(|d| &d.name).collect::<Vec<_>>());

        let guid = ws.create_desktop("linch-test").unwrap();
        let now = ws.desktops().unwrap();
        assert_eq!(now.len(), start.len() + 1);
        assert!(now.iter().any(|d| d.guid == guid && d.name == "linch-test"));

        ws.rename_desktop(&guid, "linch-test-2").unwrap();
        let now = ws.desktops().unwrap();
        assert!(now.iter().any(|d| d.guid == guid && d.name == "linch-test-2"));

        ws.remove_desktop(&guid).unwrap();
        let end = ws.desktops().unwrap();
        println!("after: {:?}", end.iter().map(|d| &d.name).collect::<Vec<_>>());
        assert!(!end.iter().any(|d| d.guid == guid));
        assert_eq!(end, start);
    }
}
