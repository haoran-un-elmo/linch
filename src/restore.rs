//! Restore: brings a closed workspace back on its desktop (reused if it still
//! exists, else recreated) with a new Windows Terminal window in its cwd and,
//! when it has URLs, a new Chrome window on them.
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};

use crate::state::{Shell, State, Status, Workspace};
use crate::winsys::discover::wait_for_new_window;
use crate::winsys::WinSys;
use crate::workspace::{ensure_desktop, live_chrome, CHROME_CLASS, TERMINAL_CLASS};

/// How long to wait for a launched program's window, and how often to look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestoreTimeouts {
    pub terminal: Duration,
    pub chrome: Duration,
    pub poll: Duration,
}

impl Default for RestoreTimeouts {
    fn default() -> Self {
        RestoreTimeouts {
            terminal: Duration::from_secs(10),
            // Chrome can be slow to show a window, e.g. on its first start after logon.
            chrome: Duration::from_secs(20),
            poll: Duration::from_millis(100),
        }
    }
}

/// `restore_with` and the default timeouts.
pub fn restore(
    state: &mut State,
    ws: &impl WinSys,
    id: &str,
    now: DateTime<Utc>,
    warn: &mut dyn FnMut(String),
) -> Result<Workspace> {
    restore_with(state, ws, id, now, RestoreTimeouts::default(), warn)
}

/// Restores closed workspace `id`: ensures its desktop (renamed to the
/// workspace name; created if gone), switches to it, opens a terminal there
/// and, if it has URLs and no live Chrome window, a Chrome window. If the
/// terminal fails the record stays closed and a desktop created here is
/// removed again when empty. If only Chrome fails the workspace is restored
/// (live, with its terminal focused) and the Chrome error is returned. Stored
/// URLs failing `is_safe_url` are skipped, with a `warn`.
pub fn restore_with(
    state: &mut State,
    ws: &impl WinSys,
    id: &str,
    now: DateTime<Utc>,
    t: RestoreTimeouts,
    warn: &mut dyn FnMut(String),
) -> Result<Workspace> {
    let i = state
        .workspaces
        .iter()
        .position(|w| w.id == id)
        .ok_or_else(|| anyhow!("no such workspace"))?;
    let mut w = state.workspaces[i].clone();
    if w.status != Status::Closed {
        bail!("workspace {:?} is not closed", w.name);
    }
    let old_guid = w.desktop_guid.clone();
    let guid = ensure_desktop(&mut w, ws)?;
    // Stored at once so a failure below cannot orphan a new desktop.
    state.workspaces[i].desktop_guid = Some(guid.clone());

    let terminal = ws.switch_to(&guid).and_then(|()| {
        let t = (t.terminal, t.poll);
        open_window(ws, "wt.exe", &wt_args(&w), TERMINAL_CLASS, &|_| true, &guid, t)
    });
    let terminal = match terminal {
        Ok(h) => h,
        Err(e) => {
            if old_guid.as_deref() == Some(guid.as_str()) {
                return Err(e);
            }
            return Err(match remove_if_empty(ws, &guid) {
                Ok(true) => {
                    state.workspaces[i].desktop_guid = old_guid;
                    e
                }
                Ok(false) => e,
                Err(ce) => e.context(format!("also failed to remove its new desktop: {ce:#}")),
            });
        }
    };

    w.status = Status::Live;
    w.closed_at = None;
    w.terminal_hwnd = Some(terminal);
    // The old Windows Terminal session is gone; the new one's id is unknown.
    w.wt_session = None;
    // It runs a shell, not Claude; a hook from a terminal left behind by
    // `linch close` must not rename this workspace.
    w.claude_session_id = None;
    w.last_active = now;
    let chrome = live_chrome(&mut w, ws);
    state.workspaces[i] = w.clone();

    let (urls, unsafe_urls): (Vec<String>, Vec<String>) =
        w.urls.iter().cloned().partition(|u| is_safe_url(u));
    for u in unsafe_urls {
        let name = &w.name;
        warn(format!("skipping URL of {name:?} that does not start with a letter or digit: {u}"));
    }
    if !urls.is_empty() && chrome.is_none() {
        let h = match open_chrome(ws, &urls, &guid, t) {
            Ok(h) => h,
            Err(e) => {
                if let Err(fe) = ws.focus_window(terminal) {
                    warn(format!("focusing terminal of {:?}: {fe:#}", w.name));
                }
                return Err(e.context(format!("restored {:?}, but Chrome did not open", w.name)));
            }
        };
        w.chrome_hwnd = Some(h);
        state.workspaces[i].chrome_hwnd = Some(h);
    }
    Ok(w)
}

/// Whether `url` may go on Chrome's command line: it starts with an ASCII
/// letter or digit. Chrome reads `-...` as a switch (`--gpu-launcher=` runs a
/// program; a `--` before the URLs does not stop it), and `/`, `\`, quotes or
/// a leading space would name a local file or be trimmed into a switch.
pub(crate) fn is_safe_url(url: &str) -> bool {
    url.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Opens a new Chrome window on `urls` and returns it, moved to desktop `guid`.
pub(crate) fn open_chrome(
    ws: &impl WinSys,
    urls: &[String],
    guid: &str,
    t: RestoreTimeouts,
) -> Result<i64> {
    let mut args = vec!["--new-window".to_string()];
    args.extend(urls.iter().cloned());
    let chrome = |h| ws.is_chrome_window(h);
    open_window(ws, &ws.chrome_path()?, &args, CHROME_CLASS, &chrome, guid, (t.chrome, t.poll))
}

/// A failure after the program was started (its window was not found or not
/// moved): it may still show up, so starting it again could duplicate it.
#[derive(Debug)]
pub struct Launched(pub String);

impl std::fmt::Display for Launched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Launched {}

/// Launches `program` and returns the new `class` window it opens that
/// `accept`s (waiting per `(timeout, poll)`), moved to desktop `guid` in case
/// Windows put it elsewhere. Errors after the launch are `Launched`.
pub(crate) fn open_window(
    ws: &impl WinSys,
    program: &str,
    args: &[String],
    class: &str,
    accept: &dyn Fn(i64) -> bool,
    guid: &str,
    (timeout, poll): (Duration, Duration),
) -> Result<i64> {
    let before = ws.top_windows(class)?;
    ws.launch(program, args)?;
    let launched = |e: anyhow::Error| anyhow::Error::new(Launched(format!("{e:#}")));
    let h = wait_for_new_window(ws, class, &before, timeout, poll, accept)
        .with_context(|| format!("launched {program} {}", args.join(" ")))
        .map_err(launched)?;
    ws.move_window(h, guid).map_err(launched)?;
    Ok(h)
}

/// Removes desktop `guid` if it holds no windows; returns whether it did.
fn remove_if_empty(ws: &impl WinSys, guid: &str) -> Result<bool> {
    if !ws.windows_on_desktop(guid)?.is_empty() {
        return Ok(false);
    }
    ws.remove_desktop(guid)?;
    Ok(true)
}

/// `wt.exe` arguments opening a new window in `w.cwd`: `wsl.exe` (in
/// `w.distro`, unless empty) for a WSL workspace, else the workspace's Windows
/// Terminal profile. wt.exe splits its command line at `;`, so a `;` in the
/// cwd is escaped as `\;`.
pub fn wt_args(w: &Workspace) -> Vec<String> {
    let cwd = w.cwd.replace(';', r"\;");
    match &w.shell {
        Shell::Wsl => {
            let mut args = vec!["-w".to_string(), "new".into(), "wsl.exe".into()];
            if !w.distro.is_empty() {
                args.extend(["-d".to_string(), w.distro.clone()]);
            }
            args.extend(["--cd".to_string(), cwd]);
            args
        }
        Shell::Profile { guid } => {
            let mut args = vec!["-w".to_string(), "new".into(), "-p".into(), guid.clone()];
            if !w.cwd.is_empty() {
                args.extend(["-d".to_string(), cwd]);
            }
            args
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winsys::FakeWinSys;

    const FAST: RestoreTimeouts = RestoreTimeouts {
        terminal: Duration::from_millis(20),
        chrome: Duration::from_millis(20),
        poll: Duration::from_millis(1),
    };
    const CHROME: &str = r"C:\fake\chrome.exe";

    fn closed(desktop_guid: Option<String>, urls: &[&str]) -> Workspace {
        Workspace {
            id: "w1".into(),
            name: "xyz: a".into(),
            name_source: Default::default(),
            project: "xyz".into(),
            session_name: Some("a".into()),
            status: Status::Closed,
            desktop_guid,
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: "/c/xyz".into(),
            git: None,
            claude_session_id: Some("sid".into()),
            wt_session: Some("old-wt".into()),
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: urls.iter().map(|u| u.to_string()).collect(),
            tags: Vec::new(),
            last_active: Utc::now() - chrono::Duration::hours(1),
            closed_at: None,
            color: None,
        }
    }

    fn state(w: Workspace) -> State {
        State {
            workspaces: vec![w],
            ..State::default()
        }
    }

    /// Desktops Main (current) and CF; wt.exe opens terminal 500, Chrome opens window 600.
    fn setup() -> (FakeWinSys, String) {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_desktop("CF");
        f.on_launch(|program, _| match program {
            "wt.exe" => Some((500, TERMINAL_CLASS)),
            CHROME => Some((600, CHROME_CLASS)),
            _ => None,
        });
        (f, main)
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn wt_launch(distro: &[&str]) -> (String, Vec<String>) {
        let mut args = strings(&["-w", "new", "wsl.exe"]);
        args.extend(strings(distro));
        args.extend(strings(&["--cd", "/c/xyz"]));
        ("wt.exe".into(), args)
    }

    #[test]
    fn restore_creates_desktop_launches_terminal_and_records() {
        let (f, main) = setup();
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = state(closed(None, &[]));
        let now = Utc::now();

        let w = restore_with(&mut s, &f, "w1", now, FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        assert_eq!(f.desktop_count(), 3);
        let guid = w.desktop_guid.clone().unwrap();
        assert_eq!(f.desktop_name_of(&guid).as_deref(), Some("xyz: a"));
        assert_eq!(f.launches(), vec![wt_launch(&["-d", "Debian"])]);
        assert_eq!(f.desktop_of_window(500), Some(guid.clone()));
        assert_eq!(f.desktop_of_window(100), Some(main));
        assert_eq!(f.current(), Some(guid));
        assert_eq!(w.status, Status::Live);
        assert_eq!(w.terminal_hwnd, Some(500));
        assert_eq!(w.wt_session, None);
        // The new terminal runs a shell; a hook from the old session must not rename it.
        assert_eq!(w.claude_session_id, None);
        assert_eq!(w.last_active, now);
        assert_eq!(s.workspaces, vec![w]);
    }

    #[test]
    fn restore_reuses_existing_desktop() {
        let (f, _) = setup();
        let desk = f.add_desktop("old name");
        let mut s = state(closed(Some(desk.clone()), &[]));

        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        assert_eq!(f.desktop_count(), 3);
        assert_eq!(w.desktop_guid, Some(desk.clone()));
        assert_eq!(f.desktop_name_of(&desk).as_deref(), Some("xyz: a"));
        assert_eq!(f.desktop_of_window(500), Some(desk.clone()));
        assert_eq!(f.current(), Some(desk));
        assert_eq!(s.workspaces[0].status, Status::Live);
    }

    #[test]
    fn restore_opens_chrome_when_urls() {
        let (f, main) = setup();
        // The user's own Chrome window is never adopted.
        f.add_window(700, CHROME_CLASS, &main);
        let mut s = state(closed(None, &["http://a", "http://b"]));

        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        let guid = w.desktop_guid.clone().unwrap();
        assert_eq!(
            f.launches(),
            vec![
                wt_launch(&["-d", "Debian"]),
                (
                    CHROME.into(),
                    strings(&["--new-window", "http://a", "http://b"])
                ),
            ]
        );
        assert_eq!(w.chrome_hwnd, Some(600));
        assert_eq!(w.terminal_hwnd, Some(500));
        assert_eq!(f.desktop_of_window(600), Some(guid));
        assert_eq!(f.desktop_of_window(700), Some(main));
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(600));
    }

    #[test]
    fn restore_without_urls_skips_chrome() {
        let (f, _) = setup();
        let mut s = state(closed(None, &[]));
        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        assert_eq!(f.launches().len(), 1);
        assert_eq!(w.chrome_hwnd, None);
    }

    #[test]
    fn restore_keeps_live_chrome_window() {
        let (f, _) = setup();
        let desk = f.add_desktop("xyz: a");
        f.add_window(650, CHROME_CLASS, &desk);
        let mut ws = closed(Some(desk), &["http://a"]);
        ws.chrome_hwnd = Some(650);
        let mut s = state(ws);
        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        assert_eq!(f.launches(), vec![wt_launch(&["-d", "Debian"])]);
        assert_eq!(w.chrome_hwnd, Some(650));
    }

    #[test]
    fn restore_replaces_stale_chrome_handle() {
        let (f, main) = setup();
        // A reused handle: now some other app's window.
        f.add_window(650, "Notepad", &main);
        let mut ws = closed(None, &["http://a"]);
        ws.chrome_hwnd = Some(650);
        let mut s = state(ws);
        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        assert_eq!(f.launches().len(), 2);
        assert_eq!(w.chrome_hwnd, Some(600));
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(600));
        assert_eq!(f.desktop_of_window(650), Some(main));
    }

    // An old record may hold one; Chrome would read it as a switch or a path.
    #[test]
    fn restore_skips_stored_urls_not_starting_with_letter_or_digit() {
        let (f, _) = setup();
        let stored = ["http://a", " --gpu-launcher=calc.exe", "-b", "/foo", "example.com"];
        let mut s = state(closed(None, &stored));
        let mut warnings = Vec::new();
        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |m| warnings.push(m)).unwrap();
        assert_eq!(
            f.launches()[1],
            (CHROME.into(), strings(&["--new-window", "http://a", "example.com"]))
        );
        assert_eq!(w.chrome_hwnd, Some(600));
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("--gpu-launcher=calc.exe"), "{warnings:?}");
        assert!(warnings[2].contains("/foo"), "{warnings:?}");
    }

    #[test]
    fn safe_url_starts_with_letter_or_digit() {
        for ok in ["https://x", "example.com", "localhost:3000", "127.0.0.1:8080", "Http://X"] {
            assert!(is_safe_url(ok), "{ok}");
        }
        for bad in ["", "-b", "--x", "/foo", "\\x", " https://x", "\"http://a\"", "'a'", "\thttp://a", "é.com"] {
            assert!(!is_safe_url(bad), "{bad}");
        }
    }

    #[test]
    fn restore_with_only_dash_urls_skips_chrome() {
        let (f, _) = setup();
        let mut s = state(closed(None, &["-b"]));
        let mut warnings = Vec::new();
        let w = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |m| warnings.push(m)).unwrap();
        assert_eq!(f.launches(), vec![wt_launch(&["-d", "Debian"])]);
        assert_eq!(w.chrome_hwnd, None);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn restore_timeout_removes_created_desktop() {
        let f = FakeWinSys::new();
        f.add_desktop("Main");
        let mut s = state(closed(None, &["http://a"]));
        let before = s.clone();

        let e = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("wt.exe -w new wsl.exe"), "{msg}");
        assert!(msg.contains(TERMINAL_CLASS), "{msg}");
        assert_eq!(f.desktop_count(), 1);
        assert_eq!(s, before);
        assert_eq!(f.launches().len(), 1);
    }

    #[test]
    fn restore_timeout_keeps_reused_desktop() {
        let f = FakeWinSys::new();
        f.add_desktop("Main");
        let desk = f.add_desktop("xyz: a");
        let mut s = state(closed(Some(desk.clone()), &[]));
        assert!(restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).is_err());
        assert!(f.desktop_name_of(&desk).is_some());
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].claude_session_id.as_deref(), Some("sid"));
        assert_eq!(s.workspaces[0].desktop_guid, Some(desk));
    }

    #[test]
    fn restore_chrome_timeout_keeps_terminal_live() {
        let f = FakeWinSys::new();
        f.add_desktop("Main");
        f.on_launch(|program, _| (program == "wt.exe").then_some((500, TERMINAL_CLASS)));
        let mut s = state(closed(None, &["http://a"]));
        let e = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap_err();
        assert!(format!("{e:#}").contains("--new-window http://a"), "{e:#}");
        let w = &s.workspaces[0];
        assert_eq!(w.status, Status::Live);
        assert_eq!(w.terminal_hwnd, Some(500));
        assert_eq!(w.chrome_hwnd, None);
        assert_eq!(f.desktop_of_window(500), w.desktop_guid);
        assert_eq!(f.focused(), Some(500));
    }

    #[test]
    fn chrome_waits_longer_than_terminal() {
        let t = RestoreTimeouts::default();
        assert_eq!(t.terminal, Duration::from_secs(10));
        assert_eq!(t.chrome, Duration::from_secs(20));
    }

    // Edge and Electron apps (VS Code, Slack, Teams) share Chrome's class.
    #[test]
    fn restore_never_adopts_same_class_non_chrome_window() {
        let (f, _) = setup();
        f.set_process(600, "Code.exe");
        let mut s = state(closed(None, &["http://a"]));
        let e = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |_| {}).unwrap_err();
        assert!(format!("{e:#}").contains("--new-window http://a"), "{e:#}");
        assert_eq!(s.workspaces[0].chrome_hwnd, None);
        assert_eq!(s.workspaces[0].status, Status::Live);
    }

    #[test]
    fn wt_args_for_a_profile() {
        let mut w = closed(None, &[]);
        w.shell = Shell::Profile { guid: "{61c5}".into() };
        w.cwd = r"C:\src\a;b c".into();
        assert_eq!(wt_args(&w), ["-w", "new", "-p", "{61c5}", "-d", r"C:\src\a\;b c"]);
        w.cwd = String::new();
        assert_eq!(wt_args(&w), ["-w", "new", "-p", "{61c5}"]);
    }

    #[test]
    fn restore_omits_distro_flag_when_empty() {
        let (f, _) = setup();
        let mut ws = closed(None, &[]);
        ws.distro = String::new();
        let mut s = state(ws);
        restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap();
        assert_eq!(f.launches(), vec![wt_launch(&[])]);
    }

    #[test]
    fn wt_args_escape_semicolons() {
        let mut w = closed(None, &[]);
        w.cwd = "/c/a;b".into();
        assert_eq!(
            wt_args(&w),
            strings(&["-w", "new", "wsl.exe", "-d", "Debian", "--cd", r"/c/a\;b"])
        );
    }

    #[test]
    fn restore_rejects_live_and_unknown() {
        let (f, _) = setup();
        let mut ws = closed(None, &[]);
        ws.status = Status::Live;
        let mut s = state(ws);
        let e = restore_with(&mut s, &f, "w1", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap_err();
        assert_eq!(e.to_string(), r#"workspace "xyz: a" is not closed"#);
        let e = restore_with(&mut s, &f, "nope", Utc::now(), FAST, &mut |w| panic!("unexpected warning: {w}")).unwrap_err();
        assert_eq!(e.to_string(), "no such workspace");
        assert!(f.launches().is_empty());
        assert_eq!(f.desktop_count(), 2);
    }
}
