//! In-memory `WinSys` for tests. Desktop names may be empty, as on Windows.

use super::{refuse_first_desktop, DesktopInfo, WinSys, WindowInfo};
use crate::state::Accent;
use crate::workspace::CHROME_CLASS;
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::sync::Mutex;

struct Window {
    hwnd: i64,
    class: String,
    desktop: String,
    minimized: bool,
}

/// Decides which window, if any, a launch creates: `(hwnd, class)`.
type LaunchHook = Box<dyn Fn(&str, &[String]) -> Option<(i64, &'static str)> + Send>;
type AccentHook = std::sync::Arc<dyn Fn(Accent) + Send + Sync>;

#[derive(Default)]
struct Inner {
    desktops: Vec<DesktopInfo>,
    windows: Vec<Window>,
    current: Option<String>,
    next_guid: u64,
    fail_lookup: Option<String>,
    fail_desktops: bool,
    fail_window_list: bool,
    focused: Option<i64>,
    refuse_focus: bool,
    on_launch: Option<LaunchHook>,
    launches: Vec<(String, Vec<String>)>,
    closed: Vec<i64>,
    processes: HashMap<i64, String>,
    titles: HashMap<i64, String>,
    user_accent: Option<Accent>,
    accent_sets: Vec<Accent>,
    fail_accent: bool,
    /// Armed by `fail_next_read_back`; `Some(true)` once a set has happened.
    fail_read_back: Option<bool>,
    /// Set by `fail_next_set`: whether the failing set still applies.
    fail_next_set: Option<bool>,
    on_set_accent: Option<AccentHook>,
    light: bool,
    wallpapers: Vec<(String, String)>,
}

const DEFAULT_ACCENT: Accent = Accent { start: 0x74633B, accent: 0x847545 };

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
        self.lock().put_window(hwnd, class, guid);
    }

    /// Sets the title `window_list` reports for window `hwnd`.
    pub fn set_title(&self, hwnd: i64, title: &str) {
        self.lock().titles.insert(hwnd, title.to_string());
    }

    pub fn minimize(&self, hwnd: i64) {
        if let Some(w) = self.lock().windows.iter_mut().find(|w| w.hwnd == hwnd) {
            w.minimized = true;
        }
    }

    /// The window disappears, as when the user closes it.
    pub fn remove_window(&self, hwnd: i64) {
        self.lock().windows.retain(|w| w.hwnd != hwnd);
    }

    /// Marks window `hwnd`, now or once it appears, as owned by process image
    /// `exe`. Unmarked windows of `CHROME_CLASS` are `chrome.exe`'s.
    pub fn set_process(&self, hwnd: i64, exe: &str) {
        self.lock().processes.insert(hwnd, exe.to_string());
    }

    /// Scripts `launch`: a returned `(hwnd, class)` window appears at once on
    /// the current desktop. `f` runs under the fake's lock, so it must not call
    /// back into the fake.
    pub fn on_launch(
        &self,
        f: impl Fn(&str, &[String]) -> Option<(i64, &'static str)> + Send + 'static,
    ) {
        self.lock().on_launch = Some(Box::new(f));
    }

    /// Every `launch` call, in order.
    pub fn launches(&self) -> Vec<(String, Vec<String>)> {
        self.lock().launches.clone()
    }

    /// Windows closed through `WinSys::close_window`, in order.
    pub fn closed_windows(&self) -> Vec<i64> {
        self.lock().closed.clone()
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

    /// While set, `focus_window` fails, as when Windows refuses a background process.
    pub fn refuse_focus(&self, refuse: bool) {
        self.lock().refuse_focus = refuse;
    }

    /// While set, `windows_on_desktop` fails for this desktop.
    pub fn fail_lookup(&self, guid: Option<&str>) {
        self.lock().fail_lookup = guid.map(str::to_string);
    }

    /// Changes the on-screen accent as the user would, without recording a set.
    pub fn set_user_accent(&self, a: Accent) {
        self.lock().user_accent = Some(a);
    }

    /// Accents passed to `set_accent`, in order.
    pub fn accent_sets(&self) -> Vec<Accent> {
        self.lock().accent_sets.clone()
    }

    /// Runs `hook` at the start of every `set_accent`, outside the fake's lock.
    pub fn on_set_accent(&self, hook: impl Fn(Accent) + Send + Sync + 'static) {
        self.lock().on_set_accent = Some(std::sync::Arc::new(hook));
    }

    pub fn set_light_mode(&self, light: bool) {
        self.lock().light = light;
    }

    /// While set, `accent` and `set_accent` fail.
    pub fn fail_accent(&self, fail: bool) {
        self.lock().fail_accent = fail;
    }

    /// The next `set_accent` succeeds, but the `accent` read after it fails once.
    pub fn fail_next_read_back(&self) {
        self.lock().fail_read_back = Some(false);
    }

    /// The next `set_accent` fails; with `applies`, the colour reaches the
    /// screen anyway (as a failing HRESULT after the change would).
    pub fn fail_next_set(&self, applies: bool) {
        self.lock().fail_next_set = Some(applies);
    }

    /// `(guid, path)` of each `set_wallpaper` call, in order.
    pub fn wallpapers(&self) -> Vec<(String, String)> {
        self.lock().wallpapers.clone()
    }

    /// While set, `window_list` fails.
    pub fn fail_window_list(&self, fail: bool) {
        self.lock().fail_window_list = fail;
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
    fn put_window(&mut self, hwnd: i64, class: &str, desktop: &str) {
        self.windows.retain(|w| w.hwnd != hwnd);
        let (class, desktop) = (class.to_string(), desktop.to_string());
        self.windows.push(Window { hwnd, class, desktop, minimized: false });
    }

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

    fn current_desktop(&self) -> Result<String> {
        self.lock().current.clone().ok_or_else(|| anyhow!("no current desktop"))
    }

    fn create_desktop(&self, name: &str) -> Result<String> {
        Ok(self.add_desktop(name))
    }

    fn rename_desktop(&self, guid: &str, name: &str) -> Result<()> {
        let mut s = self.lock();
        let i = s.index_of(guid)?;
        refuse_first_desktop(i)?;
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

    /// Windows and the current-desktop marker move to the previous desktop.
    /// Fails for the first desktop.
    fn remove_desktop(&self, guid: &str) -> Result<()> {
        let mut s = self.lock();
        let i = s.index_of(guid)?;
        refuse_first_desktop(i)?;
        let fallback = s.desktops[i - 1].guid.clone();
        for w in s.windows.iter_mut().filter(|w| w.desktop == guid) {
            w.desktop = fallback.clone();
        }
        if s.current.as_deref() == Some(guid) {
            s.current = Some(fallback);
        }
        s.desktops.remove(i);
        Ok(())
    }

    /// In the order added, standing in for z-order (topmost first).
    fn windows_on_desktop(&self, guid: &str) -> Result<Vec<i64>> {
        let s = self.lock();
        s.index_of(guid)?;
        if s.fail_lookup.as_deref() == Some(guid) {
            return Err(anyhow!("injected lookup failure"));
        }
        Ok(s.windows.iter().filter(|w| w.desktop == guid).map(|w| w.hwnd).collect())
    }

    /// Titles from `set_title`, apps from `set_process` (without `.exe`).
    fn window_list(&self) -> Result<Vec<WindowInfo>> {
        let s = self.lock();
        if s.fail_window_list {
            return Err(anyhow!("injected window list failure"));
        }
        Ok(s.windows
            .iter()
            .map(|w| WindowInfo {
                hwnd: w.hwnd,
                desktop_guid: w.desktop.clone(),
                title: s.titles.get(&w.hwnd).cloned().unwrap_or_default(),
                app: s
                    .processes
                    .get(&w.hwnd)
                    .map(|p| p.trim_end_matches(".exe").to_string())
                    .unwrap_or_default(),
            })
            .collect())
    }

    fn is_minimized(&self, hwnd: i64) -> bool {
        self.lock().windows.iter().any(|w| w.hwnd == hwnd && w.minimized)
    }

    fn focus_window(&self, hwnd: i64) -> Result<()> {
        let mut s = self.lock();
        if !s.windows.iter().any(|w| w.hwnd == hwnd) {
            return Err(anyhow!("no such window: {hwnd}"));
        }
        if s.refuse_focus {
            return Err(anyhow!("Windows refused to focus window {hwnd}"));
        }
        s.focused = Some(hwnd);
        Ok(())
    }

    fn launch(&self, program: &str, args: &[String]) -> Result<()> {
        let mut s = self.lock();
        s.launches.push((program.to_string(), args.to_vec()));
        let created = s.on_launch.as_ref().and_then(|f| f(program, args));
        if let Some((hwnd, class)) = created {
            let desktop = s.current.clone().unwrap_or_default();
            s.put_window(hwnd, class, &desktop);
        }
        Ok(())
    }

    fn top_windows(&self, class: &str) -> Result<Vec<i64>> {
        Ok(self.lock().windows.iter().filter(|w| w.class == class).map(|w| w.hwnd).collect())
    }

    fn is_chrome_window(&self, hwnd: i64) -> bool {
        let s = self.lock();
        let exe = s.processes.get(&hwnd).map_or("chrome.exe", String::as_str);
        s.windows.iter().any(|w| w.hwnd == hwnd && w.class == CHROME_CLASS)
            && exe.eq_ignore_ascii_case("chrome.exe")
    }

    /// The window obeys at once.
    fn close_window(&self, hwnd: i64) -> Result<()> {
        let mut s = self.lock();
        if !s.windows.iter().any(|w| w.hwnd == hwnd) {
            return Err(anyhow!("no such window: {hwnd}"));
        }
        s.windows.retain(|w| w.hwnd != hwnd);
        s.closed.push(hwnd);
        Ok(())
    }

    fn chrome_path(&self) -> Result<String> {
        Ok(r"C:\fake\chrome.exe".to_string())
    }

    fn accent(&self) -> Result<Accent> {
        let mut s = self.lock();
        if s.fail_accent {
            return Err(anyhow!("injected accent failure"));
        }
        if s.fail_read_back == Some(true) {
            s.fail_read_back = None;
            return Err(anyhow!("injected accent read-back failure"));
        }
        Ok(s.user_accent.unwrap_or(DEFAULT_ACCENT))
    }

    fn set_accent(&self, a: Accent) -> Result<()> {
        let hook = self.lock().on_set_accent.clone();
        if let Some(h) = hook {
            h(a);
        }
        let mut s = self.lock();
        if s.fail_accent {
            return Err(anyhow!("injected accent failure"));
        }
        if let Some(applies) = s.fail_next_set.take() {
            if applies {
                s.user_accent = Some(a);
            }
            return Err(anyhow!("injected accent set failure"));
        }
        s.user_accent = Some(a);
        s.accent_sets.push(a);
        if s.fail_read_back == Some(false) {
            s.fail_read_back = Some(true);
        }
        Ok(())
    }

    fn light_mode(&self) -> bool {
        self.lock().light
    }

    fn set_wallpaper(&self, guid: &str, path: &str) -> Result<()> {
        self.lock().wallpapers.push((guid.to_string(), path.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_set_accent_is_recorded_and_read_back() {
        let f = FakeWinSys::new();
        assert_eq!(f.accent().unwrap(), Accent { start: 0x74633B, accent: 0x847545 });
        let a = Accent { start: 0x111111, accent: 0x222222 };
        f.set_accent(a).unwrap();
        assert_eq!(f.accent().unwrap(), a);
        assert_eq!(f.accent_sets(), vec![a]);
    }

    #[test]
    fn fake_user_accent_change_is_not_a_set() {
        let f = FakeWinSys::new();
        let a = Accent { start: 1, accent: 2 };
        f.set_user_accent(a);
        assert_eq!(f.accent().unwrap(), a);
        assert!(f.accent_sets().is_empty());
    }

    #[test]
    fn fake_fail_accent_fails_both_calls() {
        let f = FakeWinSys::new();
        f.fail_accent(true);
        assert!(f.accent().is_err());
        assert!(f.set_accent(Accent { start: 1, accent: 2 }).is_err());
        assert!(f.accent_sets().is_empty());
    }

    #[test]
    fn fake_light_mode_and_wallpapers() {
        let f = FakeWinSys::new();
        assert!(!f.light_mode());
        f.set_light_mode(true);
        assert!(f.light_mode());
        f.set_wallpaper("g", r"C:\w.png").unwrap();
        assert_eq!(f.wallpapers(), vec![("g".to_string(), r"C:\w.png".to_string())]);
    }

    #[test]
    fn remove_desktop_moves_windows_to_neighbour() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("a");
        let b = f.add_desktop("b");
        f.add_desktop("c");
        f.add_window(1, "CASCADIA_HOSTING_WINDOW_CLASS", &b);
        f.switch_to(&b).unwrap();

        f.remove_desktop(&b).unwrap();
        assert_eq!(f.desktop_of_window(1), Some(a.clone()));
        assert_eq!(f.current(), Some(a.clone()));
        assert_eq!(f.desktop_count(), 2);
    }

    #[test]
    fn first_desktop_cannot_be_removed_or_renamed() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("Desktop 1");
        f.add_desktop("b");
        f.add_window(1, "X", &a);
        let e = f.remove_desktop(&a).unwrap_err();
        assert!(format!("{e:#}").contains("first desktop"), "{e:#}");
        assert!(f.rename_desktop(&a, "x").is_err());
        assert_eq!(f.desktop_count(), 2);
        assert_eq!(f.desktop_name_of(&a).as_deref(), Some("Desktop 1"));
        assert_eq!(f.desktop_of_window(1), Some(a));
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
    fn launch_creates_scripted_window_on_current_desktop() {
        let f = FakeWinSys::new();
        f.add_desktop("a");
        let b = f.add_desktop("b");
        f.switch_to(&b).unwrap();
        f.on_launch(|program, args| {
            (program == "wt.exe" && args.len() == 1).then_some((5, "CASCADIA_HOSTING_WINDOW_CLASS"))
        });
        f.launch("wt.exe", &["x".to_string()]).unwrap();
        f.launch("other.exe", &[]).unwrap();
        assert_eq!(f.top_windows("CASCADIA_HOSTING_WINDOW_CLASS").unwrap(), vec![5]);
        assert_eq!(f.desktop_of_window(5), Some(b));
        assert_eq!(
            f.launches(),
            vec![("wt.exe".to_string(), vec!["x".to_string()]), ("other.exe".to_string(), vec![])]
        );
    }

    #[test]
    fn launch_without_script_creates_no_window() {
        let f = FakeWinSys::new();
        f.add_desktop("a");
        f.launch("chrome.exe", &[]).unwrap();
        assert!(f.top_windows("Chrome_WidgetWin_1").unwrap().is_empty());
        assert_eq!(f.launches().len(), 1);
    }

    #[test]
    fn top_windows_filters_by_class() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("a");
        let b = f.add_desktop("b");
        f.add_window(1, "A", &a);
        f.add_window(2, "B", &a);
        f.add_window(3, "A", &b);
        assert_eq!(f.top_windows("A").unwrap(), vec![1, 3]);
    }

    #[test]
    fn chrome_window_needs_chrome_class_and_process() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("a");
        f.add_window(1, "Chrome_WidgetWin_1", &a);
        f.add_window(2, "Chrome_WidgetWin_1", &a);
        f.add_window(3, "Notepad", &a);
        f.set_process(2, "Code.exe");
        // Marked before it exists, as for a window a launch will create.
        f.set_process(4, "msedge.exe");
        f.add_window(4, "Chrome_WidgetWin_1", &a);
        f.set_process(5, "CHROME.EXE");
        f.add_window(5, "Chrome_WidgetWin_1", &a);
        let chrome: Vec<i64> = (1..=6).filter(|&h| f.is_chrome_window(h)).collect();
        assert_eq!(chrome, vec![1, 5]);
    }

    #[test]
    fn close_window_records_and_removes() {
        let f = FakeWinSys::new();
        let a = f.add_desktop("a");
        f.add_window(1, "A", &a);
        f.close_window(1).unwrap();
        assert!(!f.is_window(1));
        assert_eq!(f.closed_windows(), vec![1]);
        assert!(f.close_window(1).is_err());
        assert_eq!(f.closed_windows(), vec![1]);
    }

    #[test]
    fn current_desktop_and_minimized_windows() {
        let f = FakeWinSys::new();
        assert!(f.current_desktop().is_err());
        let a = f.add_desktop("a");
        let b = f.add_desktop("b");
        assert_eq!(f.current_desktop().unwrap(), a);
        f.switch_to(&b).unwrap();
        assert_eq!(f.current_desktop().unwrap(), b);

        f.add_window(1, "A", &a);
        assert!(!f.is_minimized(1));
        f.minimize(1);
        assert!(f.is_minimized(1));
        assert!(!f.is_minimized(2));
    }

    #[test]
    fn is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<FakeWinSys>();
    }
}
