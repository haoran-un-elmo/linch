//! "New workspace from window": turns an arbitrary window (picked in the
//! palette) into a live workspace with its own desktop, named from the window
//! title. A window that is not a terminal also gets a terminal opened beside it.
use anyhow::{bail, Result};
use chrono::{DateTime, Utc};

use crate::colour;
use crate::detect::{detect, pick_cwd};
use crate::restore::{open_window, wt_args, RestoreTimeouts};
use crate::state::{NameSource, Shell, State, Status, Workspace};
use crate::winsys::WinSys;
use crate::workspace::{ensure_desktop, TERMINAL_CLASS};

/// Home directory in `wsl.exe --cd`.
const HOME_CWD: &str = "~";

/// Creates a workspace around window `hwnd`, moves the window to its new
/// desktop and switches there. Fails, creating nothing, if the window is gone
/// or is the terminal of a live workspace. If a terminal cannot be opened the
/// record stays (the daemon's tick closes it) and the error is returned.
pub fn new_workspace(
    state: &mut State,
    ws: &impl WinSys,
    hwnd: i64,
    now: DateTime<Utc>,
    t: RestoreTimeouts,
) -> Result<Workspace> {
    let Some(info) = ws.window_list()?.into_iter().find(|w| w.hwnd == hwnd) else {
        bail!("window {hwnd} is gone");
    };
    if let Some(w) = state
        .workspaces
        .iter()
        .find(|w| w.status == Status::Live && w.terminal_hwnd == Some(hwnd))
    {
        bail!("window {hwnd} is the terminal of workspace {}", w.id);
    }

    let is_chrome = ws.is_chrome_window(hwnd);
    let is_terminal = ws.window_class(hwnd).as_deref() == Some(TERMINAL_CLASS);
    let d = detect(&info.title, &info.app, is_chrome);
    let cwd = d
        .repo
        .as_deref()
        .zip(d.url.as_deref())
        .and_then(|(repo, url)| pick_cwd(state, repo, url))
        .unwrap_or_else(|| HOME_CWD.to_string());
    let distro = state
        .workspaces
        .iter()
        .filter(|w| w.shell == Shell::Wsl)
        .max_by_key(|w| w.last_active)
        .map(|w| w.distro.clone())
        .unwrap_or_default();

    let mut w = Workspace {
        id: uuid::Uuid::new_v4().to_string(),
        name: d.name,
        name_source: NameSource::Detected,
        project: d.project,
        session_name: None,
        status: Status::Live,
        desktop_guid: None,
        distro,
        shell: Shell::Wsl,
        cwd,
        git: None,
        claude_session_id: None,
        wt_session: None,
        terminal_hwnd: is_terminal.then_some(hwnd),
        chrome_hwnd: is_chrome.then_some(hwnd),
        urls: d.url.into_iter().collect(),
        tags: Vec::new(),
        last_active: now,
        closed_at: None,
        color: None,
    };
    w.color = Some(colour::choose(state, &w.id).name.into());
    let guid = ensure_desktop(&mut w, ws)?;
    // A window belongs to one workspace. Other records can only hold it while
    // closed; if they kept it, a later attach from it would pick the old one.
    for other in &mut state.workspaces {
        if other.chrome_hwnd == Some(hwnd) {
            other.chrome_hwnd = None;
        }
        if other.terminal_hwnd == Some(hwnd) {
            other.terminal_hwnd = None;
        }
    }
    state.detached_hwnds.retain(|&h| h != hwnd);
    // Stored before moving so a failure below cannot orphan the new desktop.
    state.workspaces.push(w.clone());
    let i = state.workspaces.len() - 1;
    ws.move_window(hwnd, &guid)?;
    ws.switch_to(&guid)?;

    if !is_terminal {
        let terminal = open_window(
            ws,
            "wt.exe",
            &wt_args(&w),
            TERMINAL_CLASS,
            &|_| true,
            &guid,
            (t.terminal, t.poll),
        )?;
        state.workspaces[i].terminal_hwnd = Some(terminal);
    }
    Ok(state.workspaces[i].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::GitInfo;
    use crate::winsys::FakeWinSys;
    use crate::config::NamingMode;
    use crate::workspace::{attach, AttachRequest, CHROME_CLASS};
    use std::time::Duration;

    const FAST: RestoreTimeouts = RestoreTimeouts {
        terminal: Duration::from_millis(20),
        chrome: Duration::from_millis(20),
        poll: Duration::from_millis(1),
    };
    const PR_TITLE: &str = "feat(api): say on GET /internal-salaries when ELMO Payroll sent no pay rates (LAB-1082) by andreipanaligan-elmo · Pull Request #242 · elmo-software/salary - Google Chrome";
    const PR_URL: &str = "https://github.com/elmo-software/salary/pull/242";

    /// Desktops Main (current) and CF; wt.exe opens terminal 500.
    fn setup() -> (FakeWinSys, String) {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_desktop("CF");
        f.on_launch(|program, _| (program == "wt.exe").then_some((500, TERMINAL_CLASS)));
        (f, main)
    }

    fn record(id: &str, status: Status) -> Workspace {
        Workspace {
            id: id.into(),
            name: "old".into(),
            name_source: NameSource::Hook,
            project: "old".into(),
            session_name: None,
            status,
            desktop_guid: None,
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: "/home/u/salary".into(),
            git: Some(GitInfo {
                remote: Some("git@github.com:elmo-software/salary.git".into()),
                ..GitInfo::default()
            }),
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: Utc::now() - chrono::Duration::hours(1),
            closed_at: None,
            color: None,
        }
    }

    fn state(ws: Vec<Workspace>) -> State {
        State { workspaces: ws, ..State::default() }
    }

    fn wt_cd(f: &FakeWinSys) -> Option<String> {
        let (_, args) = f.launches().into_iter().find(|(p, _)| p == "wt.exe")?;
        let i = args.iter().position(|a| a == "--cd")?;
        args.get(i + 1).cloned()
    }

    #[test]
    fn chrome_pr_window_gets_desktop_terminal_and_url() {
        let (f, main) = setup();
        f.add_window(100, CHROME_CLASS, &main);
        f.set_title(100, PR_TITLE);
        let mut s = state(vec![record("old", Status::Closed)]);

        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        let guid = w.desktop_guid.clone().unwrap();
        assert_eq!(f.desktop_name_of(&guid).as_deref(), Some("salary #242"));
        assert_eq!(f.desktop_of_window(100), Some(guid.clone()));
        assert_eq!(f.desktop_of_window(500), Some(guid.clone()));
        assert_eq!(f.current(), Some(guid));
        assert_eq!(wt_cd(&f).as_deref(), Some("/home/u/salary"));
        assert_eq!(
            (w.chrome_hwnd, w.terminal_hwnd, w.urls.clone()),
            (Some(100), Some(500), vec![PR_URL.to_string()])
        );
        assert_eq!((w.name_source, w.status), (NameSource::Detected, Status::Live));
        assert_eq!(w.distro, "Debian");
        assert_eq!(s.workspaces.len(), 2);
        assert_eq!(s.workspaces[1], w);
    }

    #[test]
    fn terminal_distro_comes_from_the_latest_wsl_workspace() {
        let (f, main) = setup();
        f.add_window(100, CHROME_CLASS, &main);
        f.set_title(100, PR_TITLE);
        let mut wsl = record("wsl", Status::Closed);
        wsl.last_active = Utc::now() - chrono::Duration::hours(2);
        let mut win = record("win", Status::Closed);
        win.shell = Shell::Profile { guid: "{p}".into() };
        win.distro = String::new();
        let mut s = state(vec![wsl, win]);

        new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        let (_, args) = f.launches().into_iter().find(|(p, _)| p == "wt.exe").unwrap();
        let i = args.iter().position(|a| a == "-d").unwrap();
        assert_eq!(args.get(i + 1).map(String::as_str), Some("Debian"));
    }

    #[test]
    fn new_workspace_assigns_a_colour() {
        let (f, main) = setup();
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        assert!(colour::of(&w).is_some());
        assert_eq!(s.workspaces[0].color, w.color);
    }

    #[test]
    fn terminal_window_becomes_the_terminal() {
        let (f, main) = setup();
        f.add_window(100, TERMINAL_CLASS, &main);
        f.set_title(100, "build logs - Windows Terminal");
        let mut s = State::default();
        s.detached_hwnds.push(100);

        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        assert!(f.launches().is_empty());
        assert_eq!((w.terminal_hwnd, w.chrome_hwnd), (Some(100), None));
        assert_eq!(f.desktop_of_window(100), w.desktop_guid);
        assert!(s.detached_hwnds.is_empty());
    }

    #[test]
    fn other_window_opens_terminal_in_home() {
        let (f, main) = setup();
        f.add_window(100, "Notepad", &main);
        f.set_title(100, "notes.txt - Notepad");
        let mut s = State::default();

        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        assert_eq!(w.name, "notes.txt");
        assert_eq!(wt_cd(&f).as_deref(), Some("~"));
        assert_eq!(w.terminal_hwnd, Some(500));
        assert_eq!(f.desktop_of_window(500), w.desktop_guid);
    }

    #[test]
    fn gone_window_creates_nothing() {
        let (f, _) = setup();
        let mut s = state(vec![record("old", Status::Closed)]);
        let before = s.clone();

        let e = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap_err();
        assert!(format!("{e:#}").contains("window 100 is gone"));
        assert_eq!(f.desktop_count(), 2);
        assert_eq!(s, before);
    }

    #[test]
    fn refuses_a_workspace_terminal() {
        let (f, main) = setup();
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut live = record("old", Status::Live);
        live.terminal_hwnd = Some(100);
        let mut s = state(vec![live]);
        let before = s.clone();

        assert!(new_workspace(&mut s, &f, 100, Utc::now(), FAST).is_err());
        assert_eq!(f.desktop_count(), 2);
        assert_eq!(s, before);
    }

    #[test]
    fn takes_chrome_from_its_workspace() {
        let (f, main) = setup();
        f.add_window(100, CHROME_CLASS, &main);
        f.set_title(100, "Docs - Google Chrome");
        let mut live = record("old", Status::Live);
        live.chrome_hwnd = Some(100);
        let mut s = state(vec![live]);

        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        assert_eq!(s.workspaces[0].chrome_hwnd, None);
        assert_eq!(s.workspaces[1].chrome_hwnd, Some(100));
        assert_eq!(s.workspaces[1].id, w.id);
    }

    #[test]
    fn takes_terminal_from_a_closed_record() {
        let (f, main) = setup();
        f.add_window(100, TERMINAL_CLASS, &main);
        f.set_title(100, "build logs - Windows Terminal");
        let mut closed = record("old", Status::Closed);
        closed.terminal_hwnd = Some(100);
        let mut s = state(vec![closed]);
        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        let desktops = f.desktop_count();

        let req = AttachRequest {
            hwnd: 100,
            project: "salary".into(),
            session_name: None,
            cwd: "/home/u/salary".into(),
            distro: "Debian".into(),
            shell: Default::default(),
            claude_session_id: Some("sid".into()),
            wt_session: None,
            git: None,
            from_hook: true,
            named: false,
        };
        let a = attach(&mut s, &f, req, Utc::now(), NamingMode::default()).unwrap();
        assert_eq!(a.id, w.id);
        assert_eq!(s.workspaces.iter().filter(|w| w.terminal_hwnd == Some(100)).count(), 1);
        assert_eq!(s.workspaces[0].terminal_hwnd, None);
        assert_eq!(f.desktop_count(), desktops);
    }

    #[test]
    fn terminal_that_never_opens_keeps_record_and_errors() {
        let (f, main) = setup();
        f.on_launch(|_, _| None);
        f.add_window(100, "Notepad", &main);
        f.set_title(100, "notes.txt - Notepad");
        let mut s = State::default();

        assert!(new_workspace(&mut s, &f, 100, Utc::now(), FAST).is_err());
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.workspaces[0].terminal_hwnd, None);
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert_eq!(f.desktop_of_window(100), s.workspaces[0].desktop_guid);
    }

    #[test]
    fn hook_attach_joins_new_workspace() {
        let (f, main) = setup();
        f.add_window(100, CHROME_CLASS, &main);
        f.set_title(100, PR_TITLE);
        let mut s = state(vec![record("old", Status::Closed)]);
        let w = new_workspace(&mut s, &f, 100, Utc::now(), FAST).unwrap();
        let desktops = f.desktop_count();

        let req = AttachRequest {
            hwnd: 500,
            project: "salary".into(),
            session_name: None,
            cwd: "/home/u/salary".into(),
            distro: "Debian".into(),
            shell: Default::default(),
            claude_session_id: Some("sid".into()),
            wt_session: None,
            git: None,
            from_hook: true,
            named: false,
        };
        let a = attach(&mut s, &f, req, Utc::now(), NamingMode::default()).unwrap();
        assert_eq!(a.id, w.id);
        assert_eq!(s.workspaces.len(), 2);
        assert_eq!(f.desktop_count(), desktops);
    }
}
