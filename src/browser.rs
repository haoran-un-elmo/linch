//! `linch browser`: opens URLs in the Chrome window of the workspace whose
//! terminal asked, opening one on the workspace's desktop if it has none,
//! and records the URLs so a restore reopens them.
use anyhow::{bail, Result};

use crate::restore::{is_safe_url, open_chrome, RestoreTimeouts};
use crate::state::{State, Status, Workspace};
use crate::winsys::WinSys;
use crate::workspace::live_chrome;

/// Opens `urls` for the live workspace whose terminal is `hwnd`; refuses,
/// changing nothing, a URL failing `is_safe_url`. If its Chrome window is
/// open and takes focus, launches Chrome on the URLs, which open as tabs in
/// the last-focused Chrome window. Otherwise (focus refused: a `warn`) opens
/// a new Chrome window (waiting per `t`), moves it to the workspace's desktop
/// and records it. Adds the URLs to the workspace's `urls` once Chrome started.
pub fn browser(
    state: &mut State,
    ws: &impl WinSys,
    hwnd: i64,
    urls: &[String],
    t: RestoreTimeouts,
    warn: &mut dyn FnMut(String),
) -> Result<Workspace> {
    if urls.is_empty() {
        bail!("no URLs given");
    }
    if let Some(u) = urls.iter().find(|u| !is_safe_url(u)) {
        bail!("refusing URL \"{u}\": must start with a letter or digit");
    }
    let Some(w) = state
        .workspaces
        .iter_mut()
        .find(|w| w.status == Status::Live && w.terminal_hwnd == Some(hwnd))
    else {
        bail!("this terminal is not a linch workspace (run linch first)");
    };
    // Unfocused, the tabs would land in Chrome's last-active window, which
    // may be the user's own on another desktop.
    let focused = live_chrome(w, ws).filter(|&h| match ws.focus_window(h) {
        Ok(()) => true,
        Err(e) => {
            warn(format!("focusing Chrome window of {:?}: {e:#}; opening a new one", w.name));
            false
        }
    });
    match focused {
        Some(_) => ws.launch(&ws.chrome_path()?, urls)?,
        None => {
            let Some(guid) = w.desktop_guid.clone() else {
                bail!("workspace {:?} has no desktop", w.name);
            };
            w.chrome_hwnd = Some(open_chrome(ws, urls, &guid, t)?);
        }
    }
    for u in urls {
        if !w.urls.contains(u) {
            w.urls.push(u.clone());
        }
    }
    Ok(w.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winsys::FakeWinSys;
    use crate::workspace::{CHROME_CLASS, TERMINAL_CLASS};
    use chrono::Utc;
    use std::time::Duration;

    const FAST: RestoreTimeouts = RestoreTimeouts {
        terminal: Duration::from_millis(20),
        chrome: Duration::from_millis(20),
        poll: Duration::from_millis(1),
    };
    const CHROME: &str = r"C:\fake\chrome.exe";

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Desktops Main (current) and the workspace's "xyz: a" with terminal 100;
    /// Chrome opens window 600. Returns (fake, state, main, workspace desktop).
    fn setup() -> (FakeWinSys, State, String, String) {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        let desk = f.add_desktop("xyz: a");
        f.add_window(100, TERMINAL_CLASS, &desk);
        f.on_launch(|program, _| (program == CHROME).then_some((600, CHROME_CLASS)));
        let w = Workspace {
            id: "w1".into(),
            name: "xyz: a".into(),
            project: "xyz".into(),
            session_name: Some("a".into()),
            status: Status::Live,
            desktop_guid: Some(desk.clone()),
            distro: "Debian".into(),
            cwd: "/c/xyz".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: Some(100),
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: Utc::now(),
        };
        (f, State { workspaces: vec![w], ..State::default() }, main, desk)
    }

    fn run(f: &FakeWinSys, s: &mut State, hwnd: i64, urls: &[&str]) -> Result<Workspace> {
        browser(s, f, hwnd, &strings(urls), FAST, &mut |w| panic!("unexpected warning: {w}"))
    }

    #[test]
    fn browser_launches_new_window_and_records() {
        let (f, mut s, main, desk) = setup();
        // The user's own Chrome window is never adopted.
        f.add_window(700, CHROME_CLASS, &main);

        let w = run(&f, &mut s, 100, &["http://a", "http://b"]).unwrap();
        assert_eq!(
            f.launches(),
            vec![(CHROME.into(), strings(&["--new-window", "http://a", "http://b"]))]
        );
        assert_eq!(w.chrome_hwnd, Some(600));
        assert_eq!(w.urls, strings(&["http://a", "http://b"]));
        assert_eq!(f.desktop_of_window(600), Some(desk));
        assert_eq!(f.desktop_of_window(700), Some(main));
        assert_eq!(s.workspaces, vec![w]);
    }

    #[test]
    fn browser_reuses_live_chrome_window() {
        let (f, mut s, _, desk) = setup();
        f.add_window(650, CHROME_CLASS, &desk);
        s.workspaces[0].chrome_hwnd = Some(650);
        s.workspaces[0].urls = strings(&["http://a"]);

        let w = run(&f, &mut s, 100, &["http://b"]).unwrap();
        assert_eq!(f.focused(), Some(650));
        assert_eq!(f.launches(), vec![(CHROME.into(), strings(&["http://b"]))]);
        assert_eq!(w.chrome_hwnd, Some(650));
        assert_eq!(w.urls, strings(&["http://a", "http://b"]));
        assert_eq!(s.workspaces, vec![w]);
    }

    // Launching Chrome without a focused window opens the tabs in its
    // last-active window, possibly the user's own on another desktop.
    #[test]
    fn browser_opens_new_window_when_focus_is_refused() {
        let (f, mut s, _, desk) = setup();
        f.add_window(650, CHROME_CLASS, &desk);
        f.refuse_focus(true);
        s.workspaces[0].chrome_hwnd = Some(650);
        let mut warnings = Vec::new();

        let w = browser(&mut s, &f, 100, &strings(&["http://b"]), FAST, &mut |m| warnings.push(m))
            .unwrap();
        assert_eq!(f.launches(), vec![(CHROME.into(), strings(&["--new-window", "http://b"]))]);
        assert_eq!(w.chrome_hwnd, Some(600));
        assert_eq!(f.desktop_of_window(600), Some(desk));
        assert!(f.is_window(650));
        assert_eq!(w.urls, strings(&["http://b"]));
        assert_eq!(s.workspaces, vec![w]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("650"), "{warnings:?}");
    }

    // Window handles are reused, e.g. after a reboot: a recorded handle that
    // is now some other window is not the workspace's Chrome.
    #[test]
    fn browser_replaces_stale_chrome_handle() {
        let (f, mut s, main, desk) = setup();
        f.add_window(650, "Notepad", &main);
        s.workspaces[0].chrome_hwnd = Some(650);

        let w = run(&f, &mut s, 100, &["http://b"]).unwrap();
        assert_eq!(f.focused(), None);
        assert_eq!(f.launches(), vec![(CHROME.into(), strings(&["--new-window", "http://b"]))]);
        assert_eq!(w.chrome_hwnd, Some(600));
        assert_eq!(f.desktop_of_window(600), Some(desk));
        assert_eq!(f.desktop_of_window(650), Some(main));
    }

    // VS Code reusing the recorded handle shares Chrome's class but is not Chrome.
    #[test]
    fn browser_ignores_same_class_non_chrome_window() {
        let (f, mut s, _, desk) = setup();
        f.add_window(650, CHROME_CLASS, &desk);
        f.set_process(650, "Code.exe");
        s.workspaces[0].chrome_hwnd = Some(650);
        let w = run(&f, &mut s, 100, &["http://b"]).unwrap();
        assert_eq!(f.focused(), None);
        assert_eq!(f.launches(), vec![(CHROME.into(), strings(&["--new-window", "http://b"]))]);
        assert_eq!(w.chrome_hwnd, Some(600));
    }

    #[test]
    fn browser_dedupes_urls() {
        let (f, mut s, _, _) = setup();
        s.workspaces[0].urls = strings(&["http://a"]);
        let w = run(&f, &mut s, 100, &["http://b", "http://a", "http://b", "http://c"]).unwrap();
        assert_eq!(w.urls, strings(&["http://a", "http://b", "http://c"]));
        assert_eq!(s.workspaces[0].urls, w.urls);
    }

    #[test]
    fn browser_from_non_workspace_errors() {
        let (f, mut s, main, _) = setup();
        f.add_window(101, TERMINAL_CLASS, &main);
        let before = s.clone();
        for hwnd in [101, 999] {
            let e = run(&f, &mut s, hwnd, &["http://a"]).unwrap_err();
            assert_eq!(e.to_string(), "this terminal is not a linch workspace (run linch first)");
        }
        // A closed workspace's old terminal handle does not count either.
        s.workspaces[0].status = Status::Closed;
        let closed = s.clone();
        assert!(run(&f, &mut s, 100, &["http://a"]).is_err());
        assert_eq!(s, closed);
        s.workspaces[0].status = Status::Live;
        assert_eq!(s, before);
        assert!(f.launches().is_empty());
    }

    // Chrome reads any `-` argument as a switch (`--gpu-launcher=` runs a
    // program), and a path or quoted argument is not a web URL.
    #[test]
    fn browser_rejects_urls_not_starting_with_letter_or_digit() {
        let (f, mut s, _, desk) = setup();
        f.add_window(650, CHROME_CLASS, &desk);
        s.workspaces[0].chrome_hwnd = Some(650);
        let before = s.clone();
        for bad in ["-b", "  --gpu-launcher=calc.exe", "/foo", "\\x", " https://x", "\"http://a\""] {
            let e = run(&f, &mut s, 100, &["http://a", bad]).unwrap_err();
            assert_eq!(e.to_string(), format!(r#"refusing URL "{bad}": must start with a letter or digit"#));
        }
        s.workspaces[0].chrome_hwnd = None;
        let e = run(&f, &mut s, 100, &["-x"]).unwrap_err();
        assert!(e.to_string().starts_with("refusing URL"), "{e}");
        s.workspaces[0].chrome_hwnd = Some(650);
        assert_eq!(s, before);
        assert!(f.launches().is_empty());
        assert_eq!(f.focused(), None);
    }

    #[test]
    fn browser_accepts_bare_hosts() {
        let (f, mut s, _, _) = setup();
        let w = run(&f, &mut s, 100, &["example.com", "localhost:3000"]).unwrap();
        assert_eq!(
            f.launches(),
            vec![(CHROME.into(), strings(&["--new-window", "example.com", "localhost:3000"]))]
        );
        assert_eq!(w.urls, strings(&["example.com", "localhost:3000"]));
    }

    #[test]
    fn browser_without_urls_errors() {
        let (f, mut s, _, _) = setup();
        let e = run(&f, &mut s, 100, &[]).unwrap_err();
        assert_eq!(e.to_string(), "no URLs given");
        assert!(f.launches().is_empty());
    }

    #[test]
    fn browser_chrome_timeout_records_nothing() {
        let (f, mut s, _, _) = setup();
        f.on_launch(|_, _| None);
        let e = run(&f, &mut s, 100, &["http://a"]).unwrap_err();
        assert!(format!("{e:#}").contains("--new-window http://a"), "{e:#}");
        assert_eq!(s.workspaces[0].chrome_hwnd, None);
        assert!(s.workspaces[0].urls.is_empty());
    }
}
