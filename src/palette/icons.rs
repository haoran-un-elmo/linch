//! Window icons for the palette rows: looked up through the window, else its
//! window class, and cached per hwnd for one palette showing.
use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassLongPtrW, SendMessageTimeoutW, GCLP_HICON, GCLP_HICONSM, HICON, ICON_SMALL, ICON_SMALL2,
    SMTO_ABORTIFHUNG, WM_GETICON,
};

/// Longest wait for a window to answer `WM_GETICON`; a timeout skips the
/// window's second query, so one window costs at most this once.
const ICON_TIMEOUT_MS: u32 = 20;

/// Which lookup produced an icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Small2,
    Small,
    ClassSmall,
    Class,
}

/// Icons by hwnd, `None` for a window that has none. The icons belong to
/// their windows or classes, so they are never destroyed here.
#[derive(Default)]
pub struct IconCache {
    found: HashMap<i64, Option<(HICON, Source)>>,
}

impl IconCache {
    /// The window's small icon and where it came from: `WM_GETICON`
    /// (`ICON_SMALL2`, then `ICON_SMALL`), else its class's. A window that
    /// times out is not asked again.
    #[cfg(test)]
    pub fn get_with_source(&mut self, hwnd: i64) -> Option<(HICON, Source)> {
        *self.found.entry(hwnd).or_insert_with(|| lookup(HWND(hwnd as *mut _)))
    }

    /// The cached answer only; never queries the window.
    pub fn peek(&self, hwnd: i64) -> Option<HICON> {
        self.found.get(&hwnd).copied().flatten().map(|(icon, _)| icon)
    }

    pub fn clear(&mut self) {
        self.found.clear();
    }
}

/// The answer of one `WM_GETICON` query.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reply {
    Icon(HICON),
    /// The window answered without an icon.
    None,
    /// The window did not answer in time (or is hung).
    TimedOut,
}

fn lookup(hwnd: HWND) -> Option<(HICON, Source)> {
    let ask = |kind: u32| {
        let mut out = 0usize;
        let sent = unsafe {
            SendMessageTimeoutW(hwnd, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, ICON_TIMEOUT_MS, Some(&mut out))
        };
        match (sent.0 != 0, out) {
            (false, _) => Reply::TimedOut,
            (true, 0) => Reply::None,
            (true, v) => Reply::Icon(HICON(v as *mut _)),
        }
    };
    let class = |index| {
        let v = unsafe { GetClassLongPtrW(hwnd, index) };
        (v != 0).then(|| HICON(v as *mut _))
    };
    find_icon(ask, class(GCLP_HICONSM), || class(GCLP_HICON))
}

/// Picks the first icon of: `ask(ICON_SMALL2)`, `ask(ICON_SMALL)` (skipped
/// after a timeout), then the class icons.
fn find_icon(
    mut ask: impl FnMut(u32) -> Reply,
    class_small: Option<HICON>,
    class: impl FnOnce() -> Option<HICON>,
) -> Option<(HICON, Source)> {
    match ask(ICON_SMALL2) {
        Reply::Icon(i) => return Some((i, Source::Small2)),
        Reply::TimedOut => {}
        Reply::None => {
            if let Reply::Icon(i) = ask(ICON_SMALL) {
                return Some((i, Source::Small));
            }
        }
    }
    class_small.map(|i| (i, Source::ClassSmall)).or_else(|| class().map(|i| (i, Source::Class)))
}

thread_local! {
    /// The palette thread's cache. Separate from the palette state so icons
    /// are fetched (they send messages) outside its borrow.
    static CACHE: RefCell<IconCache> = RefCell::new(IconCache::default());
}

/// Looks up and caches the icons of `hwnds`.
pub fn prefetch(hwnds: impl IntoIterator<Item = i64>) {
    for h in hwnds {
        let known = CACHE.with(|c| c.borrow().found.contains_key(&h));
        if !known {
            // Queried outside the borrow: the lookup sends messages.
            let found = lookup(HWND(h as *mut _));
            CACHE.with(|c| c.borrow_mut().found.insert(h, found));
        }
    }
}

/// The icon `prefetch` found for `hwnd`.
pub fn cached(hwnd: i64) -> Option<HICON> {
    CACHE.with(|c| c.borrow().peek(hwnd))
}

pub fn clear() {
    CACHE.with(|c| c.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_skips_the_second_query() {
        let mut asked = vec![];
        let got = find_icon(
            |k| {
                asked.push(k);
                Reply::TimedOut
            },
            None,
            || Some(HICON(7 as *mut _)),
        );
        assert_eq!(asked, [ICON_SMALL2]);
        assert_eq!(got.map(|(_, s)| s), Some(Source::Class));
    }

    #[test]
    fn no_icon_reply_tries_small_then_class() {
        let mut asked = vec![];
        let got = find_icon(
            |k| {
                asked.push(k);
                if k == ICON_SMALL { Reply::Icon(HICON(3 as *mut _)) } else { Reply::None }
            },
            None,
            || None,
        );
        assert_eq!(asked, [ICON_SMALL2, ICON_SMALL]);
        assert_eq!(got.map(|(_, s)| s), Some(Source::Small));
    }
    use crate::winsys::{real::RealWinSys, WinSys};

    // Read-only: queries each window for its icon.
    #[test]
    #[ignore = "queries real windows"]
    fn real_window_icons() {
        let mut cache = IconCache::default();
        let mut found = 0;
        for w in RealWinSys.window_list().unwrap() {
            let hit = cache.get_with_source(w.hwnd);
            println!("{:>10} {:<14} {:<10} {:?}", w.hwnd, w.app, hit.map_or("-".into(), |(_, s)| format!("{s:?}")), w.title.chars().take(40).collect::<String>());
            found += usize::from(hit.is_some());
        }
        println!("icons found: {found}");
        assert!(found > 0);
    }
}
