//! In-memory `WinSys` for tests. Desktop names may be empty, as on Windows.

use super::{DesktopInfo, WinSys};
use anyhow::{anyhow, Result};
use std::sync::Mutex;

struct Window {
    hwnd: i64,
    class: String,
    desktop: String,
}

#[derive(Default)]
struct Inner {
    desktops: Vec<DesktopInfo>,
    windows: Vec<Window>,
    current: Option<String>,
    next_guid: u64,
    fail_lookup: Option<String>,
    fail_desktops: bool,
    focused: Option<i64>,
}

pub struct FakeWinSys {
    inner: Mutex<Inner>,
}

impl Default for FakeWinSys {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeWinSys {
    pub fn new() -> Self {
        Self { inner: Mutex::new(Inner::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    /// Adds a desktop; the first one added becomes current.
    pub fn add_desktop(&self, name: &str) -> String {
        let mut s = self.lock();
        s.next_guid += 1;
        let guid = format!("fake-desktop-{}", s.next_guid);
        s.desktops.push(DesktopInfo { guid: guid.clone(), name: name.to_string() });
        if s.current.is_none() {
            s.current = Some(guid.clone());
        }
        guid
    }

    pub fn add_window(&self, hwnd: i64, class: &str, guid: &str) {
        let mut s = self.lock();
        s.windows.retain(|w| w.hwnd != hwnd);
        s.windows.push(Window { hwnd, class: class.to_string(), desktop: guid.to_string() });
    }

    pub fn close_window(&self, hwnd: i64) {
        self.lock().windows.retain(|w| w.hwnd != hwnd);
    }

    pub fn desktop_name_of(&self, guid: &str) -> Option<String> {
        let s = self.lock();
        s.desktops.iter().find(|d| d.guid == guid).map(|d| d.name.clone())
    }

    pub fn desktop_of_window(&self, hwnd: i64) -> Option<String> {
        let s = self.lock();
        s.windows.iter().find(|w| w.hwnd == hwnd).map(|w| w.desktop.clone())
    }

    pub fn current(&self) -> Option<String> {
        self.lock().current.clone()
    }

    /// The window last passed to `focus_window`.
    pub fn focused(&self) -> Option<i64> {
        self.lock().focused
    }

    /// While set, `windows_on_desktop` fails for this desktop.
    pub fn fail_lookup(&self, guid: Option<&str>) {
        self.lock().fail_lookup = guid.map(str::to_string);
    }

    /// While set, `desktops` fails, as when Explorer's virtual-desktop service is not up yet.
    pub fn fail_desktops(&self, fail: bool) {
        self.lock().fail_desktops = fail;
    }

    pub fn desktop_count(&self) -> usize {
        self.lock().desktops.len()
    }
}

impl Inner {
    fn index_of(&self, guid: &str) -> Result<usize> {
        self.desktops
            .iter()
            .position(|d| d.guid == guid)
            .ok_or_else(|| anyhow!("no such desktop: {guid}"))
    }
}

impl WinSys for FakeWinSys {
    fn is_window(&self, hwnd: i64) -> bool {
        self.lock().windows.iter().any(|w| w.hwnd == hwnd)
    }

    fn window_class(&self, hwnd: i64) -> Option<String> {
        self.lock().windows.iter().find(|w| w.hwnd == hwnd).map(|w| w.class.clone())
    }

    fn desktops(&self) -> Result<Vec<DesktopInfo>> {
        let s = self.lock();
        if s.fail_desktops {
            return Err(anyhow!("injected desktops failure"));
        }
        Ok(s.desktops.clone())
    }

    fn create_desktop(&self, name: &str) -> Result<String> {
        Ok(self.add_desktop(name))
    }

    fn rename_desktop(&self, guid: &str, name: &str) -> Result<()> {
        let mut s = self.lock();
        let i = s.index_of(guid)?;
        s.desktops[i].name = name.to_string();
        Ok(())
    }

    fn move_window(&self, hwnd: i64, guid: &str) -> Result<()> {
        let mut s = self.lock();
        s.index_of(guid)?;
        let w = s
            .windows
            .iter_mut()
            .find(|w| w.hwnd == hwnd)
            .ok_or_else(|| anyhow!("no such window: {hwnd}"))?;
        w.desktop = guid.to_string();
        Ok(())
    }

    fn switch_to(&self, guid: &str) -> Result<()> {
        let mut s = self.lock();
        s.index_of(guid)?;
        s.current = Some(guid.to_string());
        Ok(())
    }

    /// Windows and the current-desktop marker move to the previous desktop
    /// (the next one when removing the first).
    fn remove_desktop(&self, guid: &str) -> Result<()> {
        let mut s = self.lock();
        let i = s.index_of(guid)?;
        if s.desktops.len() == 1 {
            return Err(anyhow!("cannot remove the last desktop"));
        }
        let fallback = s.desktops[if i == 0 { 1 } else { i - 1 }].guid.clone();
        for w in s.windows.iter_mut().filter(|w| w.desktop == guid) {
            w.desktop = fallback.clone();
        }
        if s.current.as_deref() == Some(guid) {
            s.current = Some(fallback);
        }
        s.desktops.remove(i);
        Ok(())
    }

    fn windows_on_desktop(&self, guid: &str) -> Result<Vec<i64>> {
        let s = self.lock();
        s.index_of(guid)?;
        if s.fail_lookup.as_deref() == Some(guid) {
            return Err(anyhow!("injected lookup failure"));
        }
        Ok(s.windows.iter().filter(|w| w.desktop == guid).map(|w| w.hwnd).collect())
    }

    fn focus_window(&self, hwnd: i64) -> Result<()> {
        let mut s = self.lock();
        if !s.windows.iter().any(|w| w.hwnd == hwnd) {
            return Err(anyhow!("no such window: {hwnd}"));
        }
        s.focused = Some(hwnd);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_desktop_moves_windows_to_neighbour() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("a");
        let b = f.add_desktop("b");
        let c = f.add_desktop("c");
        f.add_window(1, "CASCADIA_HOSTING_WINDOW_CLASS", &b);
        f.switch_to(&b).unwrap();

        f.remove_desktop(&b).unwrap();
        assert_eq!(f.desktop_of_window(1), Some(a.clone()));
        assert_eq!(f.current(), Some(a.clone()));
        assert_eq!(f.desktop_count(), 2);

        // First desktop falls back to the next one.
        f.add_window(2, "X", &a);
        f.remove_desktop(&a).unwrap();
        assert_eq!(f.desktop_of_window(2), Some(c.clone()));
        assert_eq!(f.desktop_of_window(1), Some(c));
    }

    #[test]
    fn move_window_changes_desktop() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("a");
        let b = f.add_desktop("");
        f.add_window(7, "X", &a);
        f.move_window(7, &b).unwrap();
        assert_eq!(f.desktop_of_window(7), Some(b.clone()));
        assert_eq!(f.windows_on_desktop(&b).unwrap(), vec![7]);
        assert_eq!(f.desktop_name_of(&b), Some(String::new()));
        assert!(f.move_window(99, &a).is_err());
    }

    #[test]
    fn is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<FakeWinSys>();
    }
}
