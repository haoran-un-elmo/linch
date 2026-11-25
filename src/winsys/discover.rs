//! Finds the top-level window a just-launched program creates, by diffing
//! the windows of a class against a snapshot taken before the launch.

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use super::WinSys;

/// Polls `top_windows(class)` every `poll` until a window not in `before`
/// appears, and returns it; errors after `timeout`. `before` is the snapshot
/// taken before launching, so a window that already existed is never adopted.
pub fn wait_for_new_window(
    ws: &impl WinSys,
    class: &str,
    before: &[i64],
    timeout: Duration,
    poll: Duration,
) -> Result<i64> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(h) = ws.top_windows(class)?.into_iter().find(|h| !before.contains(h)) {
            return Ok(h);
        }
        if Instant::now() >= deadline {
            bail!("no new {class} window appeared within {timeout:?}");
        }
        sleep(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winsys::FakeWinSys;
    use std::sync::Arc;

    const TERM: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn new_window_diff_ignores_existing() {
        let f = FakeWinSys::new();
        let d = f.add_desktop("a");
        f.add_window(1, TERM, &d);
        f.add_window(2, "Chrome_WidgetWin_1", &d);
        let before = f.top_windows(TERM).unwrap();
        f.add_window(3, "Chrome_WidgetWin_1", &d);
        f.add_window(4, TERM, &d);
        assert_eq!(wait_for_new_window(&f, TERM, &before, 50 * MS, MS).unwrap(), 4);
    }

    #[test]
    fn wait_times_out_with_error() {
        let f = FakeWinSys::new();
        let d = f.add_desktop("a");
        f.add_window(1, TERM, &d);
        let start = Instant::now();
        let e = wait_for_new_window(&f, TERM, &[1], 30 * MS, 5 * MS).unwrap_err();
        assert!(start.elapsed() >= 30 * MS);
        assert!(e.to_string().contains(TERM), "{e}");
    }

    #[test]
    fn wait_finds_window_that_appears_later() {
        let f = Arc::new(FakeWinSys::new());
        let d = f.add_desktop("a");
        let (f2, d2) = (f.clone(), d.clone());
        let t = std::thread::spawn(move || {
            sleep(20 * MS);
            f2.add_window(9, TERM, &d2);
        });
        assert_eq!(wait_for_new_window(&*f, TERM, &[], 2000 * MS, 5 * MS).unwrap(), 9);
        t.join().unwrap();
    }
}
