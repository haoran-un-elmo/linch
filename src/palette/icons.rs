//! Window icons for the palette rows: looked up through the window, else its
//! window class, and cached per hwnd for one palette showing.
use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassLongPtrW, SendMessageTimeoutW, GCLP_HICON, GCLP_HICONSM, HICON, ICON_SMALL, ICON_SMALL2,
    SMTO_ABORTIFHUNG, WM_GETICON,
};

/// Longest wait for one window to answer `WM_GETICON`.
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
    /// The window's small icon: `WM_GETICON` (`ICON_SMALL2`, then `ICON_SMALL`;
    /// a hung window is skipped after 20 ms), else its class's.
    // The palette uses `prefetch`/`cached`, which query outside the cache's borrow.
    #[allow(dead_code)]
    pub fn get(&mut self, hwnd: i64) -> Option<HICON> {
        self.get_with_source(hwnd).map(|(icon, _)| icon)
    }

    #[cfg_attr(not(test), allow(dead_code))]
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

fn lookup(hwnd: HWND) -> Option<(HICON, Source)> {
    let ask = |kind: u32| {
        let mut out = 0usize;
        let sent = unsafe {
            SendMessageTimeoutW(hwnd, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, ICON_TIMEOUT_MS, Some(&mut out))
        };
        (sent.0 != 0 && out != 0).then(|| HICON(out as *mut _))
    };
    let class = |index| {
        let v = unsafe { GetClassLongPtrW(hwnd, index) };
        (v != 0).then(|| HICON(v as *mut _))
    };
    ask(ICON_SMALL2)
        .map(|i| (i, Source::Small2))
        .or_else(|| ask(ICON_SMALL).map(|i| (i, Source::Small)))
        .or_else(|| class(GCLP_HICONSM).map(|i| (i, Source::ClassSmall)))
        .or_else(|| class(GCLP_HICON).map(|i| (i, Source::Class)))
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
