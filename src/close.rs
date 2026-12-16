//! `linch close`: closes a live workspace's Chrome window and desktop and
//! marks it closed, leaving its terminal running (detached) unless asked to
//! close that too.
use anyhow::{Context, Result};

use crate::palette::{self, EntryKind, Target};
use crate::state::{State, Status, Workspace};
use crate::winsys::WinSys;
use crate::workspace::{is_first_desktop, live_chrome};

/// Closes live workspace `id`, else the one best matching `query` (palette
/// order), else the one whose terminal is `hwnd`. Posts `WM_CLOSE` to its Chrome
/// window, then removes its desktop (never the first); Windows moves what is left there (the
/// terminal, a Chrome window still closing) to a neighbour. With `all` the
/// terminal is sent `WM_CLOSE` too. Either way it is added to
/// `detached_hwnds`, which the tick prunes once the window is gone.
pub fn close(
    state: &mut State,
    ws: &impl WinSys,
    hwnd: Option<i64>,
    query: Option<&str>,
    id: Option<&str>,
    all: bool,
) -> Result<Workspace> {
    let i = pick(state, hwnd, query, id)?;
    let w = &mut state.workspaces[i];
    if let Some(h) = live_chrome(w, ws) {
        ws.close_window(h).with_context(|| format!("closing Chrome window of {:?}", w.name))?;
        w.chrome_hwnd = None;
    }
    let terminal = w.terminal_hwnd;
    if let (true, Some(h)) = (all, terminal) {
        ws.close_window(h).with_context(|| format!("closing terminal of {:?}", w.name))?;
    }
    if let Some(guid) = w.desktop_guid.clone() {
        let desktops = ws.desktops()?;
        if !is_first_desktop(&desktops, &guid) && desktops.iter().any(|d| d.guid == guid) {
            ws.remove_desktop(&guid)
                .with_context(|| format!("removing desktop of {:?}", w.name))?;
        }
        w.desktop_guid = None;
    }
    w.set_closed();
    w.terminal_hwnd = None;
    let closed = w.clone();
    // Also with `all`: the user may cancel Windows Terminal's close prompt.
    if let Some(h) = terminal {
        if !state.detached_hwnds.contains(&h) {
            state.detached_hwnds.push(h);
        }
    }
    Ok(closed)
}

/// Index of the workspace to close; see `close`.
fn pick(state: &State, hwnd: Option<i64>, query: Option<&str>, id: Option<&str>) -> Result<usize> {
    let ws = &state.workspaces;
    if let Some(id) = id {
        return ws
            .iter()
            .position(|w| w.status == Status::Live && w.id == id)
            .with_context(|| format!("no live workspace {id}"));
    }
    match query.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) => {
            let live: Vec<_> = palette::entries(state, &[])
                .into_iter()
                .filter(|e| e.kind == EntryKind::Live)
                .collect();
            let found = match palette::filter(&live, q).into_iter().next().map(|e| e.target) {
                Some(Target::Workspace { id }) => ws.iter().position(|w| w.id == id),
                _ => None,
            };
            found.with_context(|| format!("no live workspace matches \"{q}\""))
        }
        None => ws
            .iter()
            .position(|w| w.status == Status::Live && hwnd.is_some() && w.terminal_hwnd == hwnd)
            .context("this terminal is not a linch workspace (run linch attach first)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winsys::FakeWinSys;
    use crate::workspace::{CHROME_CLASS, TERMINAL_CLASS};
    use chrono::{Duration, Utc};

    fn workspace(id: &str, project: &str, desk: &str, terminal: i64, age_mins: i64) -> Workspace {
        Workspace {
            id: id.into(),
            name: format!("{project}: a"),
            name_source: Default::default(),
            project: project.into(),
            session_name: Some("a".into()),
            status: Status::Live,
            desktop_guid: Some(desk.into()),
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: format!("/c/{project}"),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: Some(terminal),
            chrome_hwnd: None,
            urls: vec!["http://a".into()],
            tags: Vec::new(),
            last_active: Utc::now() - Duration::minutes(age_mins),
            closed_at: None,
            color: None,
        }
    }

    /// Desktops Main (current), CF (unmanaged), "xyz: a" (terminal 100,
    /// Chrome 600) and "other: a" (terminal 101, no Chrome).
    /// Returns (fake, state, main, xyz desktop, other desktop).
    fn setup() -> (FakeWinSys, State, String, String, String) {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_desktop("CF");
        let xyz = f.add_desktop("xyz: a");
        let other = f.add_desktop("other: a");
        f.add_window(100, TERMINAL_CLASS, &xyz);
        f.add_window(600, CHROME_CLASS, &xyz);
        f.add_window(101, TERMINAL_CLASS, &other);
        let mut a = workspace("w1", "xyz", &xyz, 100, 1);
        a.chrome_hwnd = Some(600);
        let b = workspace("w2", "other", &other, 101, 2);
        (f, State { workspaces: vec![a, b], ..State::default() }, main, xyz, other)
    }

    #[test]
    fn close_releases_first_desktop_without_removing_it() {
        let (f, mut s, main, _, _) = setup();
        s.workspaces[0].desktop_guid = Some(main.clone());
        let w = close(&mut s, &f, Some(100), None, None, false).unwrap();
        assert_eq!(w.status, Status::Closed);
        assert_eq!(w.desktop_guid, None);
        assert_eq!(f.desktop_name_of(&main).as_deref(), Some("Main"));
    }

    #[test]
    fn close_removes_desktop_closes_chrome_marks_closed_and_detaches() {
        let (f, mut s, _, xyz, _) = setup();
        let count = f.desktop_count();

        let w = close(&mut s, &f, Some(100), None, None, false).unwrap();
        assert_eq!(f.closed_windows(), vec![600]);
        assert_eq!(f.desktop_name_of(&xyz), None);
        assert_eq!(f.desktop_count(), count - 1);
        // Windows moved the terminal to the neighbouring desktop (CF here).
        assert!(f.is_window(100));
        assert_ne!(f.desktop_of_window(100), Some(xyz));
        assert_eq!(w.status, Status::Closed);
        assert_eq!((w.terminal_hwnd, w.chrome_hwnd, w.desktop_guid.clone()), (None, None, None));
        // Kept for a restore.
        assert_eq!((w.cwd.as_str(), w.urls.clone()), ("/c/xyz", vec!["http://a".to_string()]));
        assert_eq!(s.workspaces[0], w);
        assert_eq!(s.workspaces[1].status, Status::Live);
        assert_eq!(s.detached_hwnds, vec![100]);
    }

    // The terminal may survive WM_CLOSE (the user cancels Windows Terminal's
    // close prompt), so it is detached too; the tick drops it once it is gone.
    #[test]
    fn close_all_also_closes_terminal_and_detaches_it() {
        let (f, mut s, _, xyz, _) = setup();
        let w = close(&mut s, &f, Some(100), None, None, true).unwrap();
        assert_eq!(f.closed_windows(), vec![600, 100]);
        assert_eq!(f.desktop_name_of(&xyz), None);
        assert_eq!(w.status, Status::Closed);
        assert_eq!(w.terminal_hwnd, None);
        assert_eq!(s.detached_hwnds, vec![100]);
    }

    #[test]
    fn close_by_query() {
        let (f, mut s, _, xyz, other) = setup();
        // Called from xyz's terminal, but the query names the other workspace.
        let w = close(&mut s, &f, Some(100), Some(" OTHER "), None, false).unwrap();
        assert_eq!(w.id, "w2");
        assert!(f.closed_windows().is_empty());
        assert_eq!(f.desktop_name_of(&other), None);
        assert!(f.desktop_name_of(&xyz).is_some());
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert_eq!(s.detached_hwnds, vec![101]);

        // A blank query falls back to the calling terminal.
        let w = close(&mut s, &f, Some(100), Some("  "), None, false).unwrap();
        assert_eq!(w.id, "w1");
        assert_eq!(s.detached_hwnds, vec![101, 100]);
    }

    #[test]
    fn close_by_id_picks_that_workspace() {
        let (f, mut s, _, xyz, other) = setup();
        // The id beats both the query and the calling terminal.
        let w = close(&mut s, &f, Some(100), Some("xyz"), Some("w2"), false).unwrap();
        assert_eq!(w.id, "w2");
        assert_eq!(f.desktop_name_of(&other), None);
        assert!(f.desktop_name_of(&xyz).is_some());
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert!(close(&mut s, &f, None, None, Some("nope"), false).is_err());
        // A closed workspace is not matched.
        assert!(close(&mut s, &f, None, None, Some("w2"), false).is_err());
    }

    #[test]
    fn close_unknown_errors() {
        let (f, mut s, _, _, _) = setup();
        s.workspaces[1].status = Status::Closed;
        let before = s.clone();
        let count = f.desktop_count();
        let cases: [(Option<i64>, Option<&str>, &str); 5] = [
            (Some(999), None, "this terminal is not a linch workspace (run linch attach first)"),
            (None, None, "this terminal is not a linch workspace (run linch attach first)"),
            // A closed workspace's old terminal does not count.
            (Some(101), None, "this terminal is not a linch workspace (run linch attach first)"),
            (Some(100), Some("nomatch"), r#"no live workspace matches "nomatch""#),
            // Closed workspaces and unmanaged desktops are never matched.
            (Some(100), Some("other"), r#"no live workspace matches "other""#),
        ];
        for (hwnd, query, msg) in cases {
            let e = close(&mut s, &f, hwnd, query, None, true).unwrap_err();
            assert_eq!(e.to_string(), msg, "{hwnd:?} {query:?}");
        }
        let e = close(&mut s, &f, Some(100), Some("cf"), None, false).unwrap_err();
        assert_eq!(e.to_string(), r#"no live workspace matches "cf""#);
        assert_eq!(s, before);
        assert_eq!(f.desktop_count(), count);
        assert!(f.closed_windows().is_empty());
    }

    // Handles are reused: a recorded Chrome handle that is now another window is left alone.
    #[test]
    fn close_skips_stale_chrome_handle() {
        let (f, mut s, main, _, _) = setup();
        f.add_window(650, "Notepad", &main);
        s.workspaces[0].chrome_hwnd = Some(650);
        close(&mut s, &f, Some(100), None, None, false).unwrap();
        assert!(f.closed_windows().is_empty());
        assert!(f.is_window(650));
    }

    // A recorded handle now owned by VS Code (same class as Chrome) is never closed.
    #[test]
    fn close_skips_same_class_non_chrome_window() {
        let (f, mut s, _, _, _) = setup();
        f.set_process(600, "Code.exe");
        close(&mut s, &f, Some(100), None, None, false).unwrap();
        assert!(f.closed_windows().is_empty());
        assert!(f.is_window(600));
    }
}
