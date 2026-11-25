//! Workspace logic over `WinSys`: reconcile state with live windows and
//! desktops, attach a terminal window to a named desktop, and close
//! workspaces whose terminal has gone.
use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::naming::desktop_name;
use crate::state::{GitInfo, State, Status, Workspace};
use crate::winsys::WinSys;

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

/// Syncs state with reality without removing any desktop: dead terminals
/// become `Closed`, vanished desktops and windows are forgotten.
pub fn reconcile(state: &mut State, ws: &impl WinSys) -> Result<()> {
    let desktops = ws.desktops()?;
    for w in &mut state.workspaces {
        if terminal_gone(w, ws) {
            mark_closed(w);
        }
        if w.desktop_guid.as_ref().is_some_and(|g| !desktops.iter().any(|d| &d.guid == g)) {
            w.desktop_guid = None;
            // A still-open terminal stays recorded so a re-attach from it finds this record.
            w.status = Status::Closed;
        }
        if w.chrome_hwnd.is_some_and(|h| !ws.is_window(h)) {
            w.chrome_hwnd = None;
        }
    }
    Ok(())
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
/// there and switches to it. Fails, changing nothing, if the window is not a
/// terminal or the project is blank.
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
    reconcile(state, ws)?;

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

/// Closes workspaces whose terminal is gone and removes their desktops when
/// no windows remain on them. Returns the ids closed.
pub fn close_dead_terminals(state: &mut State, ws: &impl WinSys) -> Result<Vec<String>> {
    let mut closed = Vec::new();
    for w in &mut state.workspaces {
        if !terminal_gone(w, ws) {
            continue;
        }
        mark_closed(w);
        closed.push(w.id.clone());
        let Some(guid) = w.desktop_guid.clone() else { continue };
        let exists = ws.desktops()?.iter().any(|d| d.guid == guid);
        if exists && ws.windows_on_desktop(&guid)?.is_empty() {
            ws.remove_desktop(&guid)?;
            w.desktop_guid = None;
        }
    }
    reconcile(state, ws)?;
    Ok(closed)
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

    /// Delegates to a fake, failing `move_window` while `fail_move` is set.
    struct FlakyMove {
        inner: FakeWinSys,
        fail_move: std::cell::Cell<bool>,
    }

    impl WinSys for FlakyMove {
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
            self.inner.windows_on_desktop(g)
        }
    }

    #[test]
    fn attach_records_new_desktop_when_move_fails() {
        let (inner, _) = setup();
        let f = FlakyMove { inner, fail_move: std::cell::Cell::new(true) };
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
}
