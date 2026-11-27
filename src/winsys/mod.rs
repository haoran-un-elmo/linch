//! Abstraction over Windows window and virtual desktop operations, so
//! workspace logic can run against an in-memory fake.

use crate::state::Accent;

pub mod discover;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;

#[cfg(any(test, feature = "test-support"))]
pub use fake::FakeWinSys;

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopInfo {
    pub guid: String,
    pub name: String,
}

/// A user-visible top-level window, as the palette searches it.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub hwnd: i64,
    pub desktop_guid: String,
    pub title: String,
    /// Executable file name without `.exe`, e.g. `chrome`; empty if unknown.
    pub app: String,
}

pub trait WinSys {
    fn is_window(&self, hwnd: i64) -> bool;
    fn window_class(&self, hwnd: i64) -> Option<String>;
    /// Desktops in Windows order.
    fn desktops(&self) -> anyhow::Result<Vec<DesktopInfo>>;
    /// The guid of the desktop on screen.
    fn current_desktop(&self) -> anyhow::Result<String>;
    /// Returns the new desktop's guid.
    fn create_desktop(&self, name: &str) -> anyhow::Result<String>;
    /// Fails for the first desktop.
    fn rename_desktop(&self, guid: &str, name: &str) -> anyhow::Result<()>;
    fn move_window(&self, hwnd: i64, guid: &str) -> anyhow::Result<()>;
    fn switch_to(&self, guid: &str) -> anyhow::Result<()>;
    /// Remaining windows move to the previous desktop. Fails for the first desktop.
    fn remove_desktop(&self, guid: &str) -> anyhow::Result<()>;
    /// User-visible top-level windows only, topmost first.
    fn windows_on_desktop(&self, guid: &str) -> anyhow::Result<Vec<i64>>;
    fn is_minimized(&self, hwnd: i64) -> bool;
    /// Restores the window if minimised and brings it to the foreground.
    fn focus_window(&self, hwnd: i64) -> anyhow::Result<()>;
    /// Starts `program` without waiting for it; it inherits no handles.
    fn launch(&self, program: &str, args: &[String]) -> anyhow::Result<()>;
    /// Visible, unowned, titled top-level windows of `class`, not of this process.
    fn top_windows(&self, class: &str) -> anyhow::Result<Vec<i64>>;
    /// Whether `hwnd` is one of `top_windows(CHROME_CLASS)` and its process
    /// image is `chrome.exe`: Edge and Electron apps (VS Code, Slack, Teams)
    /// share the class.
    fn is_chrome_window(&self, hwnd: i64) -> bool;
    /// Asks the window to close (`WM_CLOSE`) without waiting for it.
    fn close_window(&self, hwnd: i64) -> anyhow::Result<()>;
    fn chrome_path(&self) -> anyhow::Result<String>;
    /// Every user-visible window with its desktop, in one pass. Windows
    /// whose desktop lookup fails are skipped.
    fn window_list(&self) -> anyhow::Result<Vec<WindowInfo>>;
    /// The user's accent colour pair now on screen.
    fn accent(&self) -> anyhow::Result<Accent>;
    fn set_accent(&self, a: Accent) -> anyhow::Result<()>;
    /// Whether apps use the light theme; false if unreadable.
    fn light_mode(&self) -> bool;
    /// Sets the wallpaper of desktop `guid` to the image at `path`.
    fn set_wallpaper(&self, guid: &str, path: &str) -> anyhow::Result<()>;
}

#[cfg(windows)]
pub mod real;

#[cfg(windows)]
pub use real::RealWinSys;

/// The first desktop is never removed or renamed by linch.
pub(crate) fn refuse_first_desktop(index: usize) -> anyhow::Result<()> {
    if index == 0 {
        anyhow::bail!("refusing to change the first desktop");
    }
    Ok(())
}
