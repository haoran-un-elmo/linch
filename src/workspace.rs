//! Workspace logic over `WinSys`: reconcile state with live windows and
//! desktops, attach a terminal window to a named desktop, close
//! workspaces whose terminal has gone, and forget closed detached terminals.
use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::colour;
use crate::config::{hook_may_rename, NamingMode};
use crate::naming::desktop_name;
use crate::state::{GitInfo, NameSource, Shell, State, Status, Workspace};
use crate::winsys::{DesktopInfo, WinSys};

pub const TERMINAL_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
pub const CHROME_CLASS: &str = "Chrome_WidgetWin_1";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AttachRequest {
    pub hwnd: i64,
    pub project: String,
    pub session_name: Option<String>,
    pub cwd: String,
    pub distro: String,
    #[serde(default)]
    pub shell: Shell,
    pub git: Option<GitInfo>,
    pub claude_session_id: Option<String>,
    pub wt_session: Option<String>,
    /// Sent by the Claude hook, which must not re-adopt a detached terminal.
    #[serde(default)]
    pub from_hook: bool,
    /// A project or session was typed (`linch attach <project>`): marks the name `manual`.
    /// Ignored when `from_hook` is set.
    #[serde(default)]
    pub named: bool,
}

fn is_terminal(ws: &impl WinSys, hwnd: i64) -> bool {
    ws.is_window(hwnd) && ws.window_class(hwnd).as_deref() == Some(TERMINAL_CLASS)
}

/// `w`'s Chrome window if it is still open. Clears a handle that is dead or
/// now belongs to another window (handles are reused, e.g. after a reboot).
pub(crate) fn live_chrome(w: &mut Workspace, ws: &impl WinSys) -> Option<i64> {
    let live = w.chrome_hwnd.filter(|&h| ws.is_chrome_window(h));
    w.chrome_hwnd = live;
    live
}

fn terminal_gone(w: &Workspace, ws: &impl WinSys) -> bool {
    w.status == Status::Live && !w.terminal_hwnd.is_some_and(|h| is_terminal(ws, h))
}

fn mark_closed(w: &mut Workspace) {
    w.set_closed();
    w.terminal_hwnd = None;
}

/// Startup sync: dead terminals become `Closed` (after a reboot every hwnd
/// is dead), vanished desktops and windows are forgotten, and closed
/// workspaces' empty desktops are removed. Returns a log line per desktop
/// removed or kept after a failure; only listing desktops fails the call.
pub fn reconcile(state: &mut State, ws: &impl WinSys) -> Result<Vec<String>> {
    let desktops = ws.desktops()?;
    for w in &mut state.workspaces {
        if terminal_gone(w, ws) {
            mark_closed(w);
        }
    }
    forget_vanished(state, ws, &desktops);
    let mut lines = Vec::new();
    for w in state.workspaces.iter_mut().filter(|w| w.status == Status::Closed) {
        match remove_if_empty(w, ws, &desktops) {
            Ok(true) => lines.push(format!("removed desktop of closed workspace {:?}", w.name)),
            Ok(false) => {}
            Err(e) => lines.push(format!("kept desktop of closed workspace {:?}: {e:#}", w.name)),
        }
    }
    Ok(lines)
}

/// Forgets desktops not in `desktops`, and Chrome windows and detached
/// terminals that no longer exist.
fn forget_vanished(state: &mut State, ws: &impl WinSys, desktops: &[DesktopInfo]) {
    // A reused handle (another window's) must not stay detached.
    state.detached_hwnds.retain(|&h| is_terminal(ws, h));
    for w in &mut state.workspaces {
        if w.desktop_guid.as_ref().is_some_and(|g| !desktops.iter().any(|d| &d.guid == g)) {
            w.desktop_guid = None;
            // A still-open terminal stays recorded so a re-attach from it finds this record.
            // An already-closed record keeps its `closed_at`.
            if w.status == Status::Live {
                w.set_closed();
            }
        }
        live_chrome(w, ws);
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

/// Renames the workspace's desktop if it still exists, else creates one
/// and records it in `w`. The first desktop counts as missing.
pub(crate) fn ensure_desktop(w: &mut Workspace, ws: &impl WinSys) -> Result<String> {
    let desktops = ws.desktops()?;
    let existing = w
        .desktop_guid
        .as_ref()
        .filter(|g| !is_first_desktop(&desktops, g))
        .and_then(|g| desktops.iter().find(|d| &d.guid == g));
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
/// there and switches to it; the window is no longer detached. Fails,
/// changing nothing, if the window is not a terminal or the project is
/// blank. A hook attach renames only as `naming` allows; a manual one always
/// does. Run `close_dead_terminals` first so dead records can be reused.
pub fn attach(
    state: &mut State,
    ws: &impl WinSys,
    req: AttachRequest,
    now: DateTime<Utc>,
    naming: NamingMode,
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
    let was_detached = state.detached_hwnds.contains(&req.hwnd);
    state.detached_hwnds.retain(|&h| h != req.hwnd);
    let idx = pick_record(state, &req);
    let mut w = match idx {
        Some(i) => state.workspaces[i].clone(),
        None => Workspace {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            name_source: NameSource::Hook,
            project: String::new(),
            session_name: None,
            status: Status::Live,
            desktop_guid: None,
            distro: String::new(),
            shell: Default::default(),
            cwd: String::new(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: now,
            closed_at: None,
            color: None,
        },
    };

    if !req.from_hook || hook_may_rename(naming, w.name_source) {
        w.name = desktop_name(&req.project, req.session_name.as_deref());
        w.name_source = if !req.from_hook && req.named { NameSource::Manual } else { NameSource::Hook };
    }
    w.project = req.project;
    w.session_name = req.session_name;
    w.cwd = req.cwd;
    w.distro = req.distro;
    w.shell = req.shell;
    // A manual run has no session id. Keep the recorded one only when this is the
    // record's own terminal (or it was detached from it): Claude there still uses
    // that id, whereas another terminal's hook must not rename this workspace.
    let same_terminal = w.terminal_hwnd == Some(req.hwnd) || was_detached;
    w.claude_session_id =
        req.claude_session_id.or(if same_terminal { w.claude_session_id.take() } else { None });
    w.wt_session = req.wt_session;
    w.terminal_hwnd = Some(req.hwnd);
    w.status = Status::Live;
    w.closed_at = None;
    w.last_active = now;
    if let Some(url) = req.git.as_ref().and_then(|g| g.pr_url.clone()) {
        if !w.urls.contains(&url) {
            w.urls.push(url);
        }
    }
    w.git = req.git;

    if colour::of(&w).is_none() {
        w.color = Some(colour::choose(state, &w.id).name.into());
    }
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

/// Renames the live workspace running Claude session `claude_session_id` to
/// `desktop_name(project, session_name)`, renaming its desktop if it still
/// exists and is not the first desktop (never creating one), as `naming`
/// allows a hook rename. Returns `None` when no live workspace matches or
/// `session_name` is blank; a workspace whose name is kept is still returned,
/// with its `session_name` updated.
pub fn rename_session(
    state: &mut State,
    ws: &impl WinSys,
    claude_session_id: &str,
    session_name: &str,
    naming: NamingMode,
) -> Result<Option<Workspace>> {
    let session_name = session_name.trim();
    if session_name.is_empty() {
        return Ok(None);
    }
    let Some(w) = state.workspaces.iter_mut().find(|w| {
        w.status == Status::Live && w.claude_session_id.as_deref() == Some(claude_session_id)
    }) else {
        return Ok(None);
    };
    if !hook_may_rename(naming, w.name_source) {
        w.session_name = Some(session_name.to_string());
        return Ok(Some(w.clone()));
    }
    let name = desktop_name(&w.project, Some(session_name));
    rename_existing_desktop(w, ws, &name)?;
    w.session_name = Some(session_name.to_string());
    w.name = name;
    w.name_source = NameSource::Hook;
    Ok(Some(w.clone()))
}

/// Renames `w`'s desktop to `name` if it still exists and is not the first
/// desktop (never renamed); never creates one.
fn rename_existing_desktop(w: &Workspace, ws: &impl WinSys, name: &str) -> Result<()> {
    let desktops = ws.desktops()?;
    let desktop = w
        .desktop_guid
        .as_ref()
        .filter(|g| !is_first_desktop(&desktops, g))
        .and_then(|g| desktops.iter().find(|d| &d.guid == g));
    if let Some(d) = desktop {
        if d.name != name {
            ws.rename_desktop(&d.guid, name)?;
        }
    }
    Ok(())
}

/// Manually renames workspace `id` (live or closed) to the trimmed `name`,
/// which replaces the whole name, and marks it `NameSource::Manual`. Renames
/// its desktop if one survives; never creates one. Fails on a blank name or
/// unknown id, changing nothing.
pub fn rename_workspace(
    state: &mut State,
    ws: &impl WinSys,
    id: &str,
    name: &str,
) -> Result<Workspace> {
    let name = name.trim();
    if name.is_empty() {
        bail!("workspace name is blank");
    }
    let Some(w) = state.workspaces.iter_mut().find(|w| w.id == id) else {
        bail!("no such workspace");
    };
    rename_existing_desktop(w, ws, name)?;
    w.name = name.to_string();
    w.name_source = NameSource::Manual;
    Ok(w.clone())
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
            Ok(_) => {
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

/// True when `guid` is the first desktop, which linch never removes or renames.
pub(crate) fn is_first_desktop(desktops: &[DesktopInfo], guid: &str) -> bool {
    desktops.first().is_some_and(|d| d.guid == guid)
}

/// Removes `w`'s desktop if it still exists and holds no windows; returns
/// whether it did. The first desktop is kept, and `w` releases its claim on it.
fn remove_if_empty(w: &mut Workspace, ws: &impl WinSys, desktops: &[DesktopInfo]) -> Result<bool> {
    let Some(guid) = w.desktop_guid.clone() else { return Ok(false) };
    if is_first_desktop(desktops, &guid) {
        w.desktop_guid = None;
    } else if desktops.iter().any(|d| d.guid == guid) && ws.windows_on_desktop(&guid)?.is_empty() {
        ws.remove_desktop(&guid)?;
        w.desktop_guid = None;
        return Ok(true);
    }
    Ok(false)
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
            shell: Default::default(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            from_hook: false,
            named: false,
        }
    }

    /// Delegates to a fake, failing `move_window` while `fail_move` is set.
    struct Flaky {
        inner: FakeWinSys,
        fail_move: std::cell::Cell<bool>,
    }

    impl Flaky {
        fn new(inner: FakeWinSys) -> Self {
            Flaky { inner, fail_move: Default::default() }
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
        fn current_desktop(&self) -> Result<String> {
            self.inner.current_desktop()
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
        fn is_minimized(&self, h: i64) -> bool {
            self.inner.is_minimized(h)
        }
        fn focus_window(&self, h: i64) -> Result<()> {
            self.inner.focus_window(h)
        }
        fn launch(&self, p: &str, a: &[String]) -> Result<()> {
            self.inner.launch(p, a)
        }
        fn top_windows(&self, c: &str) -> Result<Vec<i64>> {
            self.inner.top_windows(c)
        }
        fn is_chrome_window(&self, h: i64) -> bool {
            self.inner.is_chrome_window(h)
        }
        fn close_window(&self, h: i64) -> Result<()> {
            self.inner.close_window(h)
        }
        fn chrome_path(&self) -> Result<String> {
            self.inner.chrome_path()
        }
        fn window_list(&self) -> Result<Vec<crate::winsys::WindowInfo>> {
            self.inner.window_list()
        }
        fn accent(&self) -> Result<crate::state::Accent> {
            self.inner.accent()
        }
        fn set_accent(&self, a: crate::state::Accent) -> Result<()> {
            self.inner.set_accent(a)
        }
        fn light_mode(&self) -> bool {
            self.inner.light_mode()
        }
        fn set_wallpaper(&self, g: &str, p: &str) -> Result<()> {
            self.inner.set_wallpaper(g, p)
        }
    }

    #[test]
    fn attach_records_new_desktop_when_move_fails() {
        let (inner, _) = setup();
        let f = Flaky::new(inner);
        f.fail_move.set(true);
        let mut s = State::default();
        assert!(attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).is_err());
        assert_eq!(f.inner.desktop_count(), 2);
        let guid = s.workspaces[0].desktop_guid.clone().unwrap();
        f.fail_move.set(false);
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(f.inner.desktop_count(), 2);
        assert_eq!(w.desktop_guid, Some(guid));
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn attach_after_desktop_deleted_keeps_record_despite_new_cwd() {
        let (f, _) = setup();
        let mut s = State::default();
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        let old = first.desktop_guid.clone().unwrap();
        f.remove_desktop(&old).unwrap();
        let mut r = req(100, "xyz", "a");
        r.cwd = "/c/other".into();
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.id, first.id);
        assert_eq!(w.status, Status::Live);
        assert_ne!(w.desktop_guid, Some(old));
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn attach_assigns_a_colour() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert!(colour::of(&w).is_some());
        assert_eq!(s.workspaces[0].color, w.color);
    }

    #[test]
    fn attach_keeps_existing_colour() {
        let (f, _) = setup();
        let mut s = State::default();
        attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        s.workspaces[0].color = Some("navy".into());
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.color.as_deref(), Some("navy"));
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
        let w = attach(&mut s, &f, req(100, "xyz", "project-9x"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(f.desktop_count(), 2);
        let guid = w.desktop_guid.clone().unwrap();
        assert_eq!(f.desktop_name_of(&guid).as_deref(), Some("xyz: project-9x"));
        assert_eq!(f.desktop_of_window(100), Some(guid.clone()));
        assert_eq!(f.current(), Some(guid));
        assert_eq!(s.workspaces.len(), 1);
        assert_eq!(s.workspaces[0].status, Status::Live);
    }

    #[test]
    fn attach_records_the_shell() {
        let (f, _) = setup();
        let mut s = State::default();
        let mut r = req(100, "xyz", "a");
        r.shell = Shell::Profile { guid: "{g}".into() };
        r.distro = String::new();
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.shell, Shell::Profile { guid: "{g}".into() });
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.shell, Shell::Wsl);
    }

    fn attach_with_id(f: &FakeWinSys, s: &mut State, hwnd: i64, id: &str) -> Workspace {
        let mut r = req(hwnd, "xyz", "a");
        r.claude_session_id = Some(id.into());
        r.from_hook = true;
        attach(s, f, r, Utc::now(), NamingMode::Manual).unwrap()
    }

    fn hook_attach_req(hwnd: i64, id: &str) -> AttachRequest {
        let mut r = req(hwnd, "xyz", "a");
        r.claude_session_id = Some(id.into());
        r.from_hook = true;
        r
    }

    #[test]
    fn manual_attach_keeps_claude_session_id() {
        let (f, _) = setup();
        let mut s = State::default();
        attach(&mut s, &f, hook_attach_req(100, "s1"), Utc::now(), NamingMode::Manual).unwrap();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.claude_session_id.as_deref(), Some("s1"));
        assert_eq!(s.workspaces[0].claude_session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn manual_attach_from_other_terminal_does_not_inherit_closed_session_id() {
        let (f, main) = setup();
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut s = State::default();
        attach(&mut s, &f, hook_attach_req(100, "s1"), Utc::now(), NamingMode::Manual).unwrap();
        crate::close::close(&mut s, &f, Some(100), None, None, false).unwrap();
        let w = attach(&mut s, &f, req(101, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.claude_session_id, None);
        assert!(rename_session(&mut s, &f, "s1", "x", NamingMode::Latest).unwrap().is_none());
        assert_eq!(s.workspaces[0].name, "xyz: a");
    }

    #[test]
    fn manual_attach_from_detached_terminal_keeps_session_id() {
        let (f, _) = setup();
        let mut s = State::default();
        attach(&mut s, &f, hook_attach_req(100, "s1"), Utc::now(), NamingMode::Manual).unwrap();
        crate::close::close(&mut s, &f, Some(100), None, None, false).unwrap();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.claude_session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn reconcile_keeps_closed_at_of_already_closed_record() {
        let (f, _) = setup();
        let mut s = State::default();
        attach_with_id(&f, &mut s, 100, "sid-1");
        s.workspaces[0].set_closed();
        let stamp = Utc::now() - chrono::Duration::days(3);
        s.workspaces[0].closed_at = Some(stamp);
        s.workspaces[0].desktop_guid = Some("gone".into());
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].desktop_guid, None);
        assert_eq!(s.workspaces[0].closed_at, Some(stamp));
    }

    #[test]
    fn hook_attach_replaces_claude_session_id() {
        let (f, _) = setup();
        let mut s = State::default();
        attach(&mut s, &f, hook_attach_req(100, "s1"), Utc::now(), NamingMode::Manual).unwrap();
        let w = attach(&mut s, &f, hook_attach_req(100, "s2"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.claude_session_id.as_deref(), Some("s2"));
    }

    #[test]
    fn manual_attach_sets_manual_name_source() {
        let (f, _) = setup();
        let mut s = State::default();
        let mut r = req(100, "xyz", "a");
        r.claude_session_id = Some("s1".into());
        r.named = true;
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name_source, NameSource::Manual);
        let r = rename_session(&mut s, &f, "s1", "other", NamingMode::Manual).unwrap().unwrap();
        assert_eq!(r.name, "xyz: a");
        assert_eq!(r.session_name.as_deref(), Some("other"));
    }

    #[test]
    fn hook_attach_sets_hook_name_source() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, hook_attach_req(100, "s1"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name_source, NameSource::Hook);
    }

    #[test]
    fn rename_session_updates_name_and_desktop() {
        let (f, main) = setup();
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut s = State::default();
        let w = attach_with_id(&f, &mut s, 100, "sid-1");
        let other = attach_with_id(&f, &mut s, 101, "sid-2");
        let count = f.desktop_count();
        let r = rename_session(&mut s, &f, "sid-1", " renamed ", NamingMode::Manual).unwrap().unwrap();
        assert_eq!(r.name, "xyz: renamed");
        assert_eq!(r.session_name.as_deref(), Some("renamed"));
        assert_eq!(f.desktop_name_of(&w.desktop_guid.clone().unwrap()).as_deref(), Some("xyz: renamed"));
        assert_eq!(s.workspaces[0].name, "xyz: renamed");
        assert_eq!(f.desktop_count(), count);
        // A duplicate name on another workspace keeps both desktops distinct.
        rename_session(&mut s, &f, "sid-2", "renamed", NamingMode::Manual).unwrap();
        assert_ne!(w.desktop_guid, other.desktop_guid);
        assert_eq!(f.desktop_name_of(&other.desktop_guid.unwrap()).as_deref(), Some("xyz: renamed"));
    }

    fn named(f: &FakeWinSys, s: &mut State, source: NameSource) {
        attach(s, f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        s.workspaces[0].name = "mine".into();
        s.workspaces[0].name_source = source;
        s.workspaces[0].claude_session_id = Some("sid-1".into());
        let g = s.workspaces[0].desktop_guid.clone().unwrap();
        f.rename_desktop(&g, "mine").unwrap();
    }

    fn hook_req() -> AttachRequest {
        AttachRequest { from_hook: true, cwd: "/c/new".into(), ..req(100, "xyz", "s") }
    }

    #[test]
    fn hook_attach_keeps_manual_name_in_manual_mode() {
        let (f, _) = setup();
        let mut s = State::default();
        named(&f, &mut s, NameSource::Manual);
        let w = attach(&mut s, &f, hook_req(), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name, "mine");
        assert_eq!(f.desktop_name_of(&w.desktop_guid.clone().unwrap()).as_deref(), Some("mine"));
        assert_eq!(w.cwd, "/c/new");
        assert_eq!(w.session_name.as_deref(), Some("s"));
        assert_eq!(w.name_source, NameSource::Manual);
    }

    #[test]
    fn hook_attach_renames_detected_name_in_manual_mode() {
        let (f, _) = setup();
        let mut s = State::default();
        named(&f, &mut s, NameSource::Detected);
        let w = attach(&mut s, &f, hook_req(), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name, "xyz: s");
        assert_eq!(w.name_source, NameSource::Hook);
    }

    #[test]
    fn manual_attach_always_renames() {
        let (f, _) = setup();
        let mut s = State::default();
        named(&f, &mut s, NameSource::Manual);
        let r = AttachRequest { from_hook: false, named: true, ..hook_req() };
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name, "xyz: s");
        assert_eq!(w.name_source, NameSource::Manual);
    }

    #[test]
    fn unnamed_manual_attach_leaves_name_open() {
        let (f, _) = setup();
        let mut s = State::default();
        let r = AttachRequest {
            from_hook: false,
            named: false,
            claude_session_id: Some("sid-1".into()),
            ..hook_req()
        };
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name_source, NameSource::Hook);
        let w = rename_session(&mut s, &f, "sid-1", "later", NamingMode::Manual).unwrap().unwrap();
        assert_eq!(w.name, "xyz: later");
    }

    #[test]
    fn named_manual_attach_is_manual() {
        let (f, _) = setup();
        let mut s = State::default();
        let r = AttachRequest { from_hook: false, named: true, ..hook_req() };
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.name_source, NameSource::Manual);
    }

    #[test]
    fn rename_session_respects_mode() {
        let (f, _) = setup();
        let mut s = State::default();
        named(&f, &mut s, NameSource::Manual);
        let w = rename_session(&mut s, &f, "sid-1", "new", NamingMode::Manual).unwrap().unwrap();
        assert_eq!(w.name, "mine");
        assert_eq!(w.session_name.as_deref(), Some("new"));
        let w = rename_session(&mut s, &f, "sid-1", "new", NamingMode::Latest).unwrap().unwrap();
        assert_eq!(w.name, "xyz: new");
        assert_eq!(w.name_source, NameSource::Hook);
    }

    #[test]
    fn rename_session_without_match_is_none() {
        let (f, _) = setup();
        let mut s = State::default();
        attach_with_id(&f, &mut s, 100, "sid-1");
        assert!(rename_session(&mut s, &f, "nope", "x", NamingMode::Manual).unwrap().is_none());
        assert_eq!(s.workspaces[0].name, "xyz: a");
    }

    #[test]
    fn rename_session_ignores_closed() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach_with_id(&f, &mut s, 100, "sid-1");
        f.remove_window(100);
        close_dead_terminals(&mut s, &f).unwrap();
        assert!(rename_session(&mut s, &f, "sid-1", "x", NamingMode::Manual).unwrap().is_none());
        assert_eq!(s.workspaces[0].name, "xyz: a");
        assert_eq!(f.desktop_name_of(&w.desktop_guid.unwrap()), None);
    }

    #[test]
    fn rename_session_blank_name_is_noop() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach_with_id(&f, &mut s, 100, "sid-1");
        assert!(rename_session(&mut s, &f, "sid-1", "  ", NamingMode::Manual).unwrap().is_none());
        assert_eq!(s.workspaces[0].name, "xyz: a");
        assert_eq!(f.desktop_name_of(&w.desktop_guid.unwrap()).as_deref(), Some("xyz: a"));
    }

    #[test]
    fn rename_session_never_creates_a_desktop() {
        let (f, _) = setup();
        let mut s = State::default();
        attach_with_id(&f, &mut s, 100, "sid-1");
        s.workspaces[0].desktop_guid = Some("gone".into());
        let count = f.desktop_count();
        let r = rename_session(&mut s, &f, "sid-1", "b", NamingMode::Manual).unwrap().unwrap();
        assert_eq!(r.name, "xyz: b");
        assert_eq!(f.desktop_count(), count);
    }

    #[test]
    fn attach_twice_from_same_window_renames_not_duplicates() {
        let (f, _) = setup();
        let mut s = State::default();
        attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        let count = f.desktop_count();
        let w = attach(&mut s, &f, req(100, "xyz", "b"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(f.desktop_count(), count);
        assert_eq!(f.desktop_name_of(&w.desktop_guid.unwrap()).as_deref(), Some("xyz: b"));
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn attach_rejects_non_terminal_window() {
        let (f, main) = setup();
        f.add_window(200, "Chrome_WidgetWin_1", &main);
        let mut s = State::default();
        let err = attach(&mut s, &f, req(200, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap_err();
        assert!(err.to_string().contains("Chrome_WidgetWin_1"));
        assert_eq!(f.desktop_count(), 1);
        assert_eq!(s, State::default());
    }

    #[test]
    fn attach_rejects_blank_project() {
        let (f, _) = setup();
        let mut s = State::default();
        assert!(attach(&mut s, &f, req(100, "  ", "a"), Utc::now(), NamingMode::Manual).is_err());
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
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(f.desktop_count(), 3);
        assert_eq!(f.desktop_name_of(&docs).as_deref(), Some("Documents"));
        assert_ne!(w.desktop_guid, Some(docs));
    }

    #[test]
    fn attach_recreates_desktop_deleted_by_hand() {
        let (f, _) = setup();
        let mut s = State::default();
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        let old = first.desktop_guid.unwrap();
        f.remove_desktop(&old).unwrap();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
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
        let first = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        f.remove_window(100);
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        f.add_window(101, TERMINAL_CLASS, &main);
        let w = attach(&mut s, &f, req(101, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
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
        attach(&mut s, &f, r.clone(), Utc::now(), NamingMode::Manual).unwrap();
        let w = attach(&mut s, &f, r, Utc::now(), NamingMode::Manual).unwrap();
        assert_eq!(w.urls, vec!["http://pr/1".to_string()]);
    }

    #[test]
    fn reconcile_closes_dead_terminal_and_removes_its_empty_desktop() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        let old_guid = w.desktop_guid.unwrap();
        f.remove_window(100);
        let lines = reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].terminal_hwnd, None);
        assert_eq!(s.workspaces[0].desktop_guid, None);
        assert_eq!(f.desktop_name_of(&old_guid), None);
        assert_eq!(lines, vec![r#"removed desktop of closed workspace "xyz: a""#.to_string()]);
    }

    #[test]
    fn reconcile_keeps_closed_desktop_with_a_window() {
        let (f, _) = setup();
        let mut s = State::default();
        let desk = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap().desktop_guid.unwrap();
        f.remove_window(100);
        f.add_window(200, "Notepad", &desk);
        let lines = reconcile(&mut s, &f).unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].desktop_guid, Some(desk.clone()));
        assert!(f.desktop_name_of(&desk).is_some());
    }

    #[test]
    fn reconcile_removes_empty_desktop_of_already_closed_workspace() {
        let (f, _) = setup();
        let mut s = State::default();
        let desk = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap().desktop_guid.unwrap();
        f.remove_window(100);
        s.workspaces[0].status = Status::Closed;
        s.workspaces[0].terminal_hwnd = None;
        reconcile(&mut s, &f).unwrap();
        assert_eq!(f.desktop_name_of(&desk), None);
        assert_eq!(s.workspaces[0].desktop_guid, None);
    }

    #[test]
    fn reconcile_leaves_live_workspace_desktop() {
        let (f, _) = setup();
        let mut s = State::default();
        let desk = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap().desktop_guid.unwrap();
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert!(f.desktop_name_of(&desk).is_some());
        assert_eq!(s.workspaces[0].desktop_guid, Some(desk));
    }

    #[test]
    fn reconcile_removal_failure_warns_and_continues() {
        let (f, main) = setup();
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut s = State::default();
        let desk_a = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap().desktop_guid.unwrap();
        let desk_b = attach(&mut s, &f, req(101, "abc", "b"), Utc::now(), NamingMode::Manual).unwrap().desktop_guid.unwrap();
        f.remove_window(100);
        f.remove_window(101);
        f.fail_lookup(Some(&desk_a));
        let lines = reconcile(&mut s, &f).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with(r#"kept desktop of closed workspace "xyz: a""#), "{lines:?}");
        assert_eq!(lines[1], r#"removed desktop of closed workspace "abc: b""#);
        assert!(f.desktop_name_of(&desk_a).is_some());
        assert_eq!(s.workspaces[0].desktop_guid, Some(desk_a));
        assert_eq!(f.desktop_name_of(&desk_b), None);
        assert_eq!(s.workspaces[1].desktop_guid, None);
        assert!(s.workspaces.iter().all(|w| w.status == Status::Closed));
    }

    #[test]
    fn reconcile_never_removes_first_desktop() {
        let (f, main) = setup();
        let mut s = State::default();
        attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        f.remove_window(100);
        s.workspaces[0].status = Status::Closed;
        s.workspaces[0].terminal_hwnd = None;
        s.workspaces[0].desktop_guid = Some(main.clone());
        let lines = reconcile(&mut s, &f).unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        assert!(f.desktop_name_of(&main).is_some());
        assert_eq!(s.workspaces[0].desktop_guid, None);
    }

    #[test]
    fn close_dead_terminals_releases_first_desktop() {
        let (f, main) = setup();
        let mut s = State::default();
        attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        f.remove_window(100);
        s.workspaces[0].desktop_guid = Some(main.clone());
        let closed = close_dead_terminals(&mut s, &f).unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].desktop_guid, None);
        assert!(f.desktop_name_of(&main).is_some());
    }

    #[test]
    fn ensure_desktop_creates_new_desktop_instead_of_first() {
        let (f, main) = setup();
        let mut s = State::default();
        let mut w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        w.desktop_guid = Some(main.clone());
        let guid = ensure_desktop(&mut w, &f).unwrap();
        assert_ne!(guid, main);
        assert_eq!(w.desktop_guid, Some(guid.clone()));
        assert_eq!(f.desktop_name_of(&guid).as_deref(), Some("xyz: a"));
        assert_eq!(f.desktop_name_of(&main).as_deref(), Some("Main"));
    }

    fn rename_ws_setup() -> (FakeWinSys, State, Workspace) {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, hook_attach_req(100, "sid"), Utc::now(), NamingMode::Manual).unwrap();
        (f, s, w)
    }

    #[test]
    fn rename_workspace_sets_name_desktop_and_source() {
        let (f, mut s, w) = rename_ws_setup();
        let count = f.desktop_count();
        let r = rename_workspace(&mut s, &f, &w.id, "foo").unwrap();
        assert_eq!(r.name, "foo");
        assert_eq!(r.name_source, NameSource::Manual);
        assert_eq!(s.workspaces[0].name, "foo");
        assert_eq!(f.desktop_name_of(&w.desktop_guid.unwrap()).as_deref(), Some("foo"));
        assert_eq!(f.desktop_count(), count);
    }

    #[test]
    fn rename_workspace_trims_and_rejects_blank() {
        let (f, mut s, w) = rename_ws_setup();
        assert!(rename_workspace(&mut s, &f, &w.id, "  ").is_err());
        assert_eq!(s.workspaces[0].name, "xyz: a");
        assert_ne!(s.workspaces[0].name_source, NameSource::Manual);
        assert_eq!(f.desktop_name_of(&w.desktop_guid.clone().unwrap()).as_deref(), Some("xyz: a"));
        assert_eq!(rename_workspace(&mut s, &f, &w.id, " foo ").unwrap().name, "foo");
    }

    #[test]
    fn rename_workspace_unknown_id_errs() {
        let (f, mut s, _) = rename_ws_setup();
        assert!(rename_workspace(&mut s, &f, "nope", "foo").is_err());
    }

    #[test]
    fn rename_closed_workspace_renames_surviving_desktop() {
        let (f, mut s, w) = rename_ws_setup();
        let guid = w.desktop_guid.unwrap();
        f.add_window(300, "Notepad", &guid);
        f.remove_window(100);
        close_dead_terminals(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        let r = rename_workspace(&mut s, &f, &w.id, "foo").unwrap();
        assert_eq!(r.name, "foo");
        assert_eq!(f.desktop_name_of(&guid).as_deref(), Some("foo"));
    }

    #[test]
    fn rename_closed_workspace_without_desktop_creates_none() {
        let (f, mut s, w) = rename_ws_setup();
        f.remove_window(100);
        close_dead_terminals(&mut s, &f).unwrap();
        let count = f.desktop_count();
        let r = rename_workspace(&mut s, &f, &w.id, "foo").unwrap();
        assert_eq!(r.name, "foo");
        assert_eq!(s.workspaces[0].name_source, NameSource::Manual);
        assert_eq!(f.desktop_count(), count);
    }

    #[test]
    fn rename_workspace_leaves_first_desktop_name() {
        let (f, mut s, w) = rename_ws_setup();
        let main = f.desktops().unwrap()[0].guid.clone();
        s.workspaces[0].desktop_guid = Some(main.clone());
        let r = rename_workspace(&mut s, &f, &w.id, "foo").unwrap();
        assert_eq!(r.name, "foo");
        assert_eq!(f.desktop_name_of(&main).as_deref(), Some("Main"));
    }

    #[test]
    fn rename_session_leaves_first_desktop_name() {
        let (f, main) = setup();
        let mut s = State::default();
        attach_with_id(&f, &mut s, 100, "sid-1");
        s.workspaces[0].desktop_guid = Some(main.clone());
        let w = rename_session(&mut s, &f, "sid-1", "renamed", NamingMode::Manual).unwrap().unwrap();
        assert_eq!(w.name, "xyz: renamed");
        assert_eq!(f.desktop_name_of(&main).as_deref(), Some("Main"));
    }

    // Window handles are reused, e.g. after a reboot.
    #[test]
    fn reconcile_forgets_chrome_handle_reused_by_another_window() {
        let (f, main) = setup();
        let mut s = State::default();
        attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        f.add_window(600, CHROME_CLASS, &main);
        f.add_window(650, "Notepad", &main);
        s.workspaces[0].chrome_hwnd = Some(600);
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(600));
        s.workspaces[0].chrome_hwnd = Some(650);
        reconcile(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].chrome_hwnd, None);
    }

    // Edge and Electron apps (VS Code, Slack, Teams) share Chrome's class.
    #[test]
    fn live_chrome_rejects_same_class_non_chrome_window() {
        let (f, main) = setup();
        f.add_window(600, CHROME_CLASS, &main);
        f.set_process(600, "Code.exe");
        let mut w = attach(&mut State::default(), &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        w.chrome_hwnd = Some(600);
        assert_eq!(live_chrome(&mut w, &f), None);
        assert_eq!(w.chrome_hwnd, None);
    }

    #[test]
    fn close_dead_terminals_removes_empty_desktop() {
        let (f, _) = setup();
        let mut s = State::default();
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        f.remove_window(100);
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
        let w = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        let guid = w.desktop_guid.unwrap();
        f.add_window(300, "Notepad", &guid);
        f.remove_window(100);
        close_dead_terminals(&mut s, &f).unwrap();
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert!(f.desktop_name_of(&guid).is_some());
        assert_eq!(s.workspaces[0].desktop_guid, Some(guid));
    }

    #[test]
    fn close_dead_terminals_lookup_error_keeps_record_live_and_retries() {
        let (f, main) = setup();
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut s = State::default();
        let a = attach(&mut s, &f, req(100, "xyz", "a"), Utc::now(), NamingMode::Manual).unwrap();
        let b = attach(&mut s, &f, req(101, "xyz", "b"), Utc::now(), NamingMode::Manual).unwrap();
        let (ga, gb) = (a.desktop_guid.unwrap(), b.desktop_guid.unwrap());
        f.remove_window(100);
        f.remove_window(101);
        f.fail_lookup(Some(&ga));

        assert!(close_dead_terminals(&mut s, &f).is_err());
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert_eq!(s.workspaces[0].desktop_guid, Some(ga.clone()));
        assert!(f.desktop_name_of(&ga).is_some());
        // The loop carries on past the failing workspace.
        assert_eq!(s.workspaces[1].status, Status::Closed);
        assert_eq!(f.desktop_name_of(&gb), None);

        f.fail_lookup(None);
        assert_eq!(close_dead_terminals(&mut s, &f).unwrap(), vec![a.id]);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(f.desktop_name_of(&ga), None);
    }
}
