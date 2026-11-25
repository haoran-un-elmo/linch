//! Production `WinSys` over the `winvd` crate and Win32.

use anyhow::{anyhow, Result};
use windows::core::GUID;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowTextLengthW, IsWindow, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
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

/// Visible, unowned, non-tool windows with a title: what the user sees as app windows.
fn is_user_window(h: HWND) -> bool {
    unsafe {
        IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.0.is_null())
            && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
            && GetWindowTextLengthW(h) > 0
    }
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
        d.set_name(name).map_err(|e| anyhow!("{e:?}"))?;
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
                .map(|id| id == target)
                .map_err(|e| anyhow!("{e:?}"));
            (h.0 as i64, on_target)
        }))
    }
}

/// Windows whose lookup returned `Ok(true)`. Lookup errors are skipped while any lookup
/// succeeds (some UWP windows always fail with `WindowNotFound`); if every lookup failed
/// it is an error, so a broken winvd is not read as an empty desktop.
fn keep_matches(items: impl IntoIterator<Item = (i64, Result<bool>)>) -> Result<Vec<i64>> {
    let mut matched = Vec::new();
    let mut succeeded = false;
    let mut errors = 0;
    let mut last_error = None;
    for (h, r) in items {
        match r {
            Ok(m) => {
                succeeded = true;
                if m {
                    matched.push(h);
                }
            }
            Err(e) => {
                errors += 1;
                last_error = Some(e);
            }
        }
    }
    match last_error {
        Some(e) if !succeeded => {
            Err(e.context(format!("desktop lookup failed for all {errors} window(s)")))
        }
        _ => Ok(matched),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_matches_all_errors_is_err() {
        let r = keep_matches([(1, Err(anyhow!("a"))), (2, Err(anyhow!("b")))]);
        assert!(r.unwrap_err().to_string().contains("all 2 window(s)"));
    }

    #[test]
    fn keep_matches_skips_errors_when_one_matched() {
        let r = keep_matches([(1, Err(anyhow!("a"))), (2, Ok(true)), (3, Ok(false))]);
        assert_eq!(r.unwrap(), vec![2]);
    }

    // UWP core windows (Settings, Input Experience) fail lookup with WindowNotFound on a
    // working winvd; they must not hide that the target desktop is empty.
    #[test]
    fn keep_matches_errors_beside_working_lookups_is_empty() {
        let r = keep_matches([(1, Err(anyhow!("a"))), (2, Ok(false))]);
        assert_eq!(r.unwrap(), Vec::<i64>::new());
    }

    #[test]
    fn keep_matches_no_errors_no_match_is_empty() {
        assert_eq!(keep_matches([(1, Ok(false))]).unwrap(), Vec::<i64>::new());
        assert_eq!(keep_matches([]).unwrap(), Vec::<i64>::new());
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
