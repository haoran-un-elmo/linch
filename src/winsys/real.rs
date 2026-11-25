//! Production `WinSys` over the `winvd` crate and Win32.

use anyhow::{anyhow, bail, Result};
use windows::core::GUID;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    SetForegroundWindow, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER, SW_RESTORE, WS_EX_TOOLWINDOW,
};
use winvd::Desktop;

use super::{DesktopInfo, WinSys};

pub struct RealWinSys;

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
/// the user sees as app windows.
fn is_user_window(h: HWND) -> bool {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    foreign_and(pid, unsafe { GetCurrentProcessId() }, || unsafe {
        IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.0.is_null())
            && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
            && GetWindowTextLengthW(h) > 0
    })
}

/// `check()` for another process's window; false, without calling it, for our own.
/// `GetWindowTextLengthW` on our own window sends it a message, and the
/// daemon's UI thread may be blocked waiting on the worker: deadlock.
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
        desktop(guid)?.set_name(name).map_err(|e| anyhow!("{e:?}"))
    }

    fn move_window(&self, h: i64, guid: &str) -> Result<()> {
        winvd::move_window_to_desktop(desktop(guid)?, &hwnd(h)).map_err(|e| anyhow!("{e:?}"))
    }

    fn switch_to(&self, guid: &str) -> Result<()> {
        winvd::switch_desktop(desktop(guid)?).map_err(|e| anyhow!("{e:?}"))
    }

    /// Remaining windows go to the previous desktop, or the next when removing the first.
    fn remove_desktop(&self, guid: &str) -> Result<()> {
        let target = desktop(guid)?;
        let index = target.get_index().map_err(|e| anyhow!("{e:?}"))?;
        let fallback = if index == 0 { 1 } else { index - 1 };
        winvd::remove_desktop(target, Desktop::from(fallback)).map_err(|e| anyhow!("{e:?}"))
    }

    fn windows_on_desktop(&self, guid: &str) -> Result<Vec<i64>> {
        let target = parse_guid(guid)?;
        let mut all: Vec<HWND> = Vec::new();
        unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize)) }
            .map_err(|e| anyhow!("EnumWindows: {e}"))?;
        keep_matches(all.into_iter().map(|h| {
            let on_target = winvd::get_desktop_by_window(h)
                .and_then(|d| d.get_id())
                .map(|id| id == target);
            (h.0 as i64, on_target)
        }))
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

#[cfg(test)]
mod tests {
    use super::*;

    use winvd::Error::{ComError, WindowNotFound};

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
