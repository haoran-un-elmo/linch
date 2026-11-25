//! Workspace logic over `WinSys`: reconcile state with live windows and
//! desktops, attach a terminal window to a named desktop, and close
//! workspaces whose terminal has gone.
use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::naming::desktop_name;
use crate::state::{GitInfo, State, Status, Workspace};
use crate::winsys::{DesktopInfo, WinSys};

pub const TERMINAL_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AttachRequest {
    pub hwnd: i64,
    pub project: String,
    pub session_name: Option<String>,
    pub cwd: String,
    pub distro: String,
    pub git: Option<GitInfo>,
    pub claude_session_id: Option<String>,
    pub wt_session: Option<String>,
}

fn is_terminal(ws: &impl WinSys, hwnd: i64) -> bool {
    ws.is_window(hwnd) && ws.window_class(hwnd).as_deref() == Some(TERMINAL_CLASS)
}

fn terminal_gone(w: &Workspace, ws: &impl WinSys) -> bool {
    w.status == Status::Live && !w.terminal_hwnd.is_some_and(|h| is_terminal(ws, h))
}

fn mark_closed(w: &mut Workspace) {
    w.status = Status::Closed;
    w.terminal_hwnd = None;
}

/// Startup sync, without removing any desktop: dead terminals become
/// `Closed` (after a reboot every hwnd is dead, and the desktops are worth
/// keeping), vanished desktops and windows are forgotten.
pub fn reconcile(state: &mut State, ws: &impl WinSys) -> Result<()> {
    let desktops = ws.desktops()?;
    for w in &mut state.workspaces {
        if terminal_gone(w, ws) {
            mark_closed(w);
        }
    }
    forget_vanished(state, ws, &desktops);
    Ok(())
}

/// Forgets desktops not in `desktops` and Chrome windows that no longer exist.
fn forget_vanished(state: &mut State, ws: &impl WinSys, desktops: &[DesktopInfo]) {
    for w in &mut state.workspaces {
        if w.desktop_guid.as_ref().is_some_and(|g| !desktops.iter().any(|d| &d.guid == g)) {
            w.desktop_guid = None;
            // A still-open terminal stays recorded so a re-attach from it finds this record.
            w.status = Status::Closed;
        }
        if w.chrome_hwnd.is_some_and(|h| !ws.is_window(h)) {
            w.chrome_hwnd = None;
        }
    }
}

/// Index of the record `req` should update, if any: the record owning this
/// window, else a closed one for this Claude session, else the most recent
/// closed one for this cwd.
fn pick_record(state: &State, req: &AttachRequest) -> Option<usize> {
    let ws = &state.workspaces;
    ws.iter()
        .position(|w| w.terminal_hwnd == Some(req.hwnd))
        .or_else(|| {
            let id = req.claude_session_id.as_ref()?;
            ws.iter().position(|w| {
                w.status == Status::Closed && w.claude_session_id.as_ref() == Some(id)
            })
        })
        .or_else(|| {
            ws.iter()
                .enumerate()
                .filter(|(_, w)| w.status == Status::Closed && w.cwd == req.cwd)
                .max_by_key(|(_, w)| w.last_active)
                .map(|(i, _)| i)
        })
}

/// Renames the workspace's desktop if it still exists, else creates one.
fn ensure_desktop(w: &mut Workspace, ws: &impl WinSys) -> Result<String> {
    let desktops = ws.desktops()?;
    let existing = w.desktop_guid.as_ref().and_then(|g| desktops.iter().find(|d| &d.guid == g));
    match existing {
        Some(d) => {
            if d.name != w.name {
                ws.rename_desktop(&d.guid, &w.name)?;
            }
            Ok(d.guid.clone())
        }
        None => {
            let guid = ws.create_desktop(&w.name)?;
            w.desktop_guid = Some(guid.clone());
            Ok(guid)
        }
    }
}

/// Binds the terminal window `req.hwnd` to a workspace (reusing a matching
/// record when there is one), gives it a named desktop, moves the window
/// there and switches to it. Runs `close_dead_terminals` first and fails if
/// it does. Fails, changing nothing, if the window is not a terminal or the
/// project is blank.
pub fn attach(
    state: &mut State,
    ws: &impl WinSys,
    req: AttachRequest,
    now: DateTime<Utc>,
) -> Result<Workspace> {
    let class = ws.window_class(req.hwnd);
    if class.as_deref() != Some(TERMINAL_CLASS) {
        bail!(
            "window {} is not a Windows Terminal window (class: {})",
            req.hwnd,
            class.as_deref().unwrap_or("none")
        );
    }
    if req.project.trim().is_empty() {
        bail!("project must not be blank");
    }
    close_dead_terminals(state, ws)?;

    let idx = pick_record(state, &req);
    let mut w = match idx {
        Some(i) => state.workspaces[i].clone(),
        None => Workspace {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            project: String::new(),
            session_name: None,
            status: Status::Live,
            desktop_guid: None,
            distro: String::new(),
            cwd: String::new(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: now,
        },
    };

    w.name = desktop_name(&req.project, req.session_name.as_deref());
    w.project = req.project;
    w.session_name = req.session_name;
    w.cwd = req.cwd;
    w.distro = req.distro;
    w.claude_session_id = req.claude_session_id;
    w.wt_session = req.wt_session;
    w.terminal_hwnd = Some(req.hwnd);
    w.status = Status::Live;
    w.last_active = now;
    if let Some(url) = req.git.as_ref().and_then(|g| g.pr_url.clone()) {
        if !w.urls.contains(&url) {
            w.urls.push(url);
        }
    }
    w.git = req.git;

    let guid = ensure_desktop(&mut w, ws)?;
    // Stored before moving so a failed move/switch cannot orphan a new desktop.
    match idx {
        Some(i) => state.workspaces[i] = w.clone(),
        None => state.workspaces.push(w.clone()),
    }
    ws.move_window(req.hwnd, &guid)?;
    ws.switch_to(&guid)?;
    Ok(w)
}

/// Closes workspaces whose terminal is gone, removing their desktops when no
/// windows remain on them, then forgets vanished desktops and windows.
/// Returns the ids closed. A workspace whose desktop check or removal fails
/// stays `Live` so a later call retries it; the first such error is returned
/// after the rest have been processed.
pub fn close_dead_terminals(state: &mut State, ws: &impl WinSys) -> Result<Vec<String>> {
    let desktops = ws.desktops()?;
    let mut closed = Vec::new();
    let mut first_err = None;
    for w in &mut state.workspaces {
        if !terminal_gone(w, ws) {
            continue;
        }
        match remove_if_empty(w, ws, &desktops) {
            Ok(()) => {
                mark_closed(w);
                closed.push(w.id.clone());
            }
            Err(e) => {
                first_err.get_or_insert(e.context(format!("closing workspace {:?}", w.name)));
            }
        }
    }
    forget_vanished(state, ws, &desktops);
    match first_err {
        Some(e) => Err(e),
        None => Ok(closed),
    }
}

/// Removes `w`'s desktop if it still exists and holds no windows.
fn remove_if_empty(w: &mut Workspace, ws: &impl WinSys, desktops: &[DesktopInfo]) -> Result<()> {
    let Some(guid) = w.desktop_guid.clone() else { return Ok(()) };
    if desktops.iter().any(|d| d.guid == guid) && ws.windows_on_desktop(&guid)?.is_empty() {
        ws.remove_desktop(&guid)?;
        w.desktop_guid = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winsys::FakeWinSys;

    fn req(hwnd: i64, project: &str, session: &str) -> AttachRequest {
        AttachRequest {
            hwnd,
            project: project.into(),
            session_name: Some(session.into()),
            cwd: "/c/xyz".into(),
            distro: "Debian".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
        }
    }

    /// Delegates to a fake, failing `move_window` while `fail_move` is set and
    /// `windows_on_desktop` for the guid in `fail_lookup`.
    struct Flaky {
        inner: FakeWinSys,
        fail_move: std::cell::Cell<bool>,
        fail_lookup: std::cell::RefCell<Option<String>>,
    }

    impl Flaky {
        fn new(inner: FakeWinSys) -> Self {
            Flaky { inner, fail_move: Default::default(), fail_lookup: Default::default() }
        }
    }

    impl WinSys for Flaky {
        fn is_window(&self, h: i64) -> bool {
            self.inner.is_window(h)
        }
        fn window_class(&self, h: i64) -> Option<String> {
            self.inner.window_class(h)
        }
        fn desktops(&self) -> Result<Vec<crate::winsys::DesktopInfo>> {
            self.inner.desktops()
        }
        fn create_desktop(&self, n: &str) -> Result<String> {
            self.inner.create_desktop(n)
        }
        fn rename_desktop(&self, g: &str, n: &str) -> Result<()> {
            self.inner.rename_desktop(g, n)
        }
        fn move_window(&self, h: i64, g: &str) -> Result<()> {
            if self.fail_move.get() {
                bail!("injected move failure");
            }
            self.inner.move_window(h, g)
        }
        fn switch_to(&self, g: &str) -> Result<()> {
            self.inner.switch_to(g)
        }
        fn remove_desktop(&self, g: &str) -> Result<()> {
            self.inner.remove_desktop(g)
        }
        fn windows_on_desktop(&self, g: &str) -> Result<Vec<i64>> {
            if self.fail_lookup.borrow().as_deref() == Some(g) {
                bail!("injected lookup failure");
            }
            self.inner.windows_on_desktop(g)
        }
    }

    #[test]
    fn attach_records_new_desktop_when_move_fails() {
        let (inner, _) = setup();
        let f = Flaky::new(inner);
        f.fail_move.set(true);
        let mut s = State::default();
        assert!(attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).is_err());
        assert_eq!(f.inner.desktop_count(), 2);
        let guid = s.workspaces[0].desktop_guid.clone().unwrap();
        f.fail_move.set(false);
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        assert_eq!(f.inner.desktop_count(), 2);
        assert_eq!(w.desktop_guid, Some(guid));
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn attach_after_desktop_deleted_keeps_record_despite_new_cwd() {
        let (f, _) = setup();
        let mut s = State::default();
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let old = first.desktop_guid.clone().unwrap();
        f.remove_desktop(&old).unwrap();
        let mut r = req(100, "xyz", "a");
        r.cwd = "/c/other".into();
        let w = attach(&mut s, &f, r, Utc::now()).unwrap();
        assert_eq!(w.id, first.id);
        assert_eq!(w.status, Status::Live);
        assert_ne!(w.desktop_guid, Some(old));
        assert_eq!(s.workspaces.len(), 1);
    }

    fn setup() -> (FakeWinSys, String) {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        (f, main)
    }

    #[test]
    fn attach_creates_named_desktop_moves_and_switches() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "project-9x"), Utc::now()).unwrap();
        assert_eq!(f.desktop_count(), 2);
        let guid = w.desktop_guid.clone().unwrap();
        assert_eq!(f.desktop_name_of(&guid).as_deref(), Some("xyz: project-9x"));
        assert_eq!(f.desktop_of_window(100), Some(guid.clone()));
        assert_eq!(f.current(), Some(guid));
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.workspaces[0].status, Status::Live);
    }

    #[test]
    fn attach_twice_from_same_window_renames_not_duplicates() {
        let (f, _) = setup();
        let mut s = State::default();
        attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let count = f.desktop_count();
        let w = attach(&mut s, &f, req(100, "xyz", "b"), Utc::now()).unwrap();
        assert_eq!(f.desktop_count(), count);
        assert_eq!(f.desktop_name_of(&w.desktop_guid.unwrap()).as_deref(), Some("xyz: b"));
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn attach_rejects_non_terminal_window() {
        let (f, main) = setup();
        f.add_window(200, "Chrome_WidgetWin_1", &main);
        let mut s = State::default();
        let err = attach(&mut s, &f, req(200, "xyz", "a"), Utc::now()).unwrap_err();
        assert!(err.to_string().contains("Chrome_WidgetWin_1"));
        assert_eq!(f.desktop_count(), 1);
        assert_eq!(s, State::default());
    }

    #[test]
    fn attach_rejects_blank_project() {
        let (f, _) = setup();
        let mut s = State::default();
        assert!(attach(&mut s, &f, req(100, "  ", "a"), Utc::now()).is_err());
        assert_eq!(f.desktop_count(), 1);
        assert_eq!(s, State::default());
    }

    #[test]
    fn attach_never_renames_unmanaged_desktop() {
        let f = FakeWinSys::new();
        f.add_desktop("Main");
        let docs = f.add_desktop("Documents");
        f.add_window(100, TERMINAL_CLASS, &docs);
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        assert_eq!(f.desktop_count(), 3);
        assert_eq!(f.desktop_name_of(&docs).as_deref(), Some("Documents"));
        assert_ne!(w.desktop_guid, Some(docs));
    }

    #[test]
    fn attach_recreates_desktop_deleted_by_hand() {
        let (f, _) = setup();
        let mut s = State::default();
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let old = first.desktop_guid.unwrap();
        f.remove_desktop(&old).unwrap();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let new = w.desktop_guid.unwrap();
        assert_ne!(new, old);
        assert_eq!(f.desktop_of_window(100), Some(new));
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.workspaces[0].status, Status::Live);
    }

    #[test]
    fn attach_reuses_closed_record_with_same_cwd() {
        let (f, main) = setup();
        let mut s = State::default();
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        f.close_window(100);
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        f.add_window(101, TERMINAL_CLASS, &main);
        let w = attach(&mut s, &f, req(101, "xyz", "a"), Utc::now()).unwrap();
        assert_eq!(w.id, first.id);
        assert_eq!(w.status, Status::Live);
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn attach_adds_pr_url_once() {
        let (f, _) = setup();
        let mut s = State::default();
        let mut r = req(100, "xyz", "a");
        r.git = Some(GitInfo { pr_url: Some("http://pr/1".into()), ..Default::default() });
        attach(&mut s, &f, r.clone(), Utc::now()).unwrap();
        let w = attach(&mut s, &f, r, Utc::now()).unwrap();
        assert_eq!(w.urls, vec!["http://pr/1".to_string()]);
    }

    #[test]
    fn reconcile_closes_dead_terminal_but_keeps_desktop() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        f.close_window(100);
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].terminal_hwnd, None);
        assert_eq!(s.workspaces[0].desktop_guid, w.desktop_guid);
        assert!(f.desktop_name_of(&w.desktop_guid.unwrap()).is_some());
    }

    #[test]
    fn close_dead_terminals_removes_empty_desktop() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        f.close_window(100);
        let closed = close_dead_terminals(&mut s, &f).unwrap();
        assert_eq!(closed, vec![w.id]);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(f.desktop_name_of(&w.desktop_guid.unwrap()), None);
        assert_eq!(s.workspaces[0].desktop_guid, None);
    }

    #[test]
    fn close_dead_terminals_keeps_desktop_with_other_windows() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let guid = w.desktop_guid.unwrap();
        f.add_window(300, "Notepad", &guid);
        f.close_window(100);
        close_dead_terminals(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert!(f.desktop_name_of(&guid).is_some());
        assert_eq!(s.workspaces[0].desktop_guid, Some(guid));
    }

    #[test]
    fn close_dead_terminals_lookup_error_keeps_record_live_and_retries() {
        let (inner, main) = setup();
        inner.add_window(101, TERMINAL_CLASS, &main);
        let f = Flaky::new(inner);
        let mut s = State::default();
        let a = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let b = attach(&mut s, &f, req(101, "xyz", "b"), Utc::now()).unwrap();
        let (ga, gb) = (a.desktop_guid.unwrap(), b.desktop_guid.unwrap());
        f.inner.close_window(100);
        f.inner.close_window(101);
        *f.fail_lookup.borrow_mut() = Some(ga.clone());

        assert!(close_dead_terminals(&mut s, &f).is_err());
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert_eq!(s.workspaces[0].desktop_guid, Some(ga.clone()));
        assert!(f.inner.desktop_name_of(&ga).is_some());
        // The loop carries on past the failing workspace.
        assert_eq!(s.workspaces[1].status, Status::Closed);
        assert_eq!(f.inner.desktop_name_of(&gb), None);

        *f.fail_lookup.borrow_mut() = None;
        assert_eq!(close_dead_terminals(&mut s, &f).unwrap(), vec![a.id]);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(f.inner.desktop_name_of(&ga), None);
    }

    #[test]
    fn attach_removes_empty_desktop_of_dead_terminal() {
        let (f, main) = setup();
        let mut s = State::default();
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now()).unwrap();
        let old = first.desktop_guid.unwrap();
        f.close_window(100);
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut r = req(101, "other", "b");
        r.cwd = "/c/other".into();
        attach(&mut s, &f, r, Utc::now()).unwrap();
        assert_eq!(f.desktop_name_of(&old), None);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].desktop_guid, None);
    }
}
