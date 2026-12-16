//! Moves a window to a live workspace's desktop (palette "Move to workspace")
//! or to Windows' first desktop (the first row of the palette's `Move to`).
use anyhow::{bail, Context, Result};

use crate::state::{State, Status, Workspace};
use crate::winsys::WinSys;

/// Fails for a live workspace's terminal, which must stay on its desktop.
fn refuse_workspace_terminal(state: &State, hwnd: i64) -> Result<()> {
    if state
        .workspaces
        .iter()
        .any(|w| w.status == Status::Live && w.terminal_hwnd == Some(hwnd))
    {
        bail!("a workspace's own terminal can't be moved");
    }
    Ok(())
}

/// Moves window `hwnd` to Windows' first desktop and switches there; returns
/// that desktop's label. Refuses a live workspace's terminal. A Chrome window
/// leaves any workspace that recorded it.
pub fn move_to_first_desktop(state: &mut State, ws: &impl WinSys, hwnd: i64) -> Result<String> {
    refuse_workspace_terminal(state, hwnd)?;
    if !ws.is_window(hwnd) {
        bail!("window {hwnd} is gone");
    }
    let desktops = ws.desktops()?;
    let first = desktops.first().context("no desktops")?;
    ws.move_window(hwnd, &first.guid)?;
    if ws.is_chrome_window(hwnd) {
        for w in &mut state.workspaces {
            if w.chrome_hwnd == Some(hwnd) {
                w.chrome_hwnd = None;
            }
        }
    }
    ws.switch_to(&first.guid)?;
    Ok(crate::palette::desktop_label(0, first))
}

/// Moves window `hwnd` to the desktop of live workspace `id` and switches there.
/// Refuses a live workspace's terminal. A Chrome window leaves any workspace
/// that recorded it and becomes the target's Chrome unless that has a live one.
pub fn move_window(state: &mut State, ws: &impl WinSys, hwnd: i64, id: &str) -> Result<Workspace> {
    refuse_workspace_terminal(state, hwnd)?;
    let i = state
        .workspaces
        .iter()
        .position(|w| w.status == Status::Live && w.id == id && w.desktop_guid.is_some())
        .with_context(|| format!("no live workspace {id} with a desktop"))?;
    let guid = state.workspaces[i].desktop_guid.clone().unwrap_or_default();

    ws.move_window(hwnd, &guid)?;
    if ws.is_chrome_window(hwnd) {
        for w in &mut state.workspaces {
            if w.chrome_hwnd == Some(hwnd) {
                w.chrome_hwnd = None;
            }
        }
        let target = &mut state.workspaces[i];
        if crate::workspace::live_chrome(target, ws).is_none() {
            target.chrome_hwnd = Some(hwnd);
        }
    }
    ws.switch_to(&guid)?;
    Ok(state.workspaces[i].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{NameSource, Status};
    use crate::winsys::FakeWinSys;
    use crate::workspace::{CHROME_CLASS, TERMINAL_CLASS};
    use chrono::Utc;

    fn workspace(id: &str, desk: Option<&str>, terminal: i64, status: Status) -> Workspace {
        Workspace {
            id: id.into(),
            name: format!("{id} name"),
            name_source: NameSource::Hook,
            project: id.into(),
            session_name: None,
            status,
            desktop_guid: desk.map(Into::into),
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: "/c".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: Some(terminal),
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: Utc::now(),
            closed_at: None,
            color: None,
        }
    }

    /// Desktops Main (current), "a" (terminal 100), "b" (terminal 101); a Notepad
    /// window 700 on Main. Returns (fake, state, main, a, b).
    fn setup() -> (FakeWinSys, State, String, String, String) {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        let a = f.add_desktop("a");
        let b = f.add_desktop("b");
        f.add_window(100, TERMINAL_CLASS, &a);
        f.add_window(101, TERMINAL_CLASS, &b);
        f.add_window(700, "Notepad", &main);
        let s = State {
            workspaces: vec![
                workspace("w1", Some(&a), 100, Status::Live),
                workspace("w2", Some(&b), 101, Status::Live),
            ],
            ..State::default()
        };
        (f, s, main, a, b)
    }

    #[test]
    fn moves_window_to_target_desktop_and_switches() {
        let (f, mut s, _, a, _) = setup();
        let w = move_window(&mut s, &f, 700, "w1").unwrap();
        assert_eq!(w.id, "w1");
        assert_eq!(f.desktop_of_window(700), Some(a.clone()));
        assert_eq!(f.current(), Some(a));
        assert_eq!(s.workspaces[0].chrome_hwnd, None);
    }

    #[test]
    fn chrome_window_becomes_targets_chrome_and_leaves_old_workspace() {
        let (f, mut s, _, a, b) = setup();
        f.add_window(600, CHROME_CLASS, &b);
        s.workspaces[1].chrome_hwnd = Some(600);
        move_window(&mut s, &f, 600, "w1").unwrap();
        assert_eq!(f.desktop_of_window(600), Some(a));
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(600));
        assert_eq!(s.workspaces[1].chrome_hwnd, None);
    }

    #[test]
    fn chrome_window_into_workspace_with_live_chrome_is_moved_not_recorded() {
        let (f, mut s, _, a, b) = setup();
        f.add_window(601, CHROME_CLASS, &a);
        f.add_window(600, CHROME_CLASS, &b);
        s.workspaces[0].chrome_hwnd = Some(601);
        s.workspaces[1].chrome_hwnd = Some(600);
        move_window(&mut s, &f, 600, "w1").unwrap();
        assert_eq!(f.desktop_of_window(600), Some(a));
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(601));
        assert_eq!(s.workspaces[1].chrome_hwnd, None);
    }

    #[test]
    fn refuses_a_live_workspaces_terminal() {
        let (f, mut s, main, _, _) = setup();
        let before = s.clone();
        let e = move_window(&mut s, &f, 101, "w1").unwrap_err();
        assert_eq!(e.to_string(), "a workspace's own terminal can't be moved");
        assert_eq!(s, before);
        assert_ne!(f.desktop_of_window(101), Some(main));
    }

    #[test]
    fn refuses_closed_or_unknown_target() {
        let (f, mut s, _, _, _) = setup();
        s.workspaces[1].status = Status::Closed;
        s.workspaces[1].desktop_guid = None;
        for id in ["w2", "nope"] {
            let before = s.clone();
            assert!(move_window(&mut s, &f, 700, id).is_err(), "{id}");
            assert_eq!(s, before);
        }
        assert_eq!(f.desktop_of_window(700).as_deref().and_then(|g| f.desktop_name_of(g)).as_deref(), Some("Main"));
    }

    #[test]
    fn first_desktop_moves_switches_and_names_it() {
        let (f, mut s, main, a, _) = setup();
        f.add_window(702, "Notepad", &a);
        f.switch_to(&a).unwrap();
        let label = move_to_first_desktop(&mut s, &f, 702).unwrap();
        assert_eq!(label, "Main");
        assert_eq!(f.desktop_of_window(702), Some(main.clone()));
        assert_eq!(f.current(), Some(main));
    }

    #[test]
    fn first_desktop_label_for_an_unnamed_desktop() {
        let f = FakeWinSys::new();
        let first = f.add_desktop("");
        let other = f.add_desktop("x");
        f.add_window(703, "Notepad", &other);
        let mut s = State::default();
        assert_eq!(move_to_first_desktop(&mut s, &f, 703).unwrap(), "Desktop 1");
        assert_eq!(f.desktop_of_window(703), Some(first));
    }

    #[test]
    fn first_desktop_takes_chrome_out_of_its_workspace() {
        let (f, mut s, main, _, b) = setup();
        f.add_window(600, CHROME_CLASS, &b);
        s.workspaces[1].chrome_hwnd = Some(600);
        move_to_first_desktop(&mut s, &f, 600).unwrap();
        assert_eq!(f.desktop_of_window(600), Some(main));
        assert_eq!(s.workspaces[1].chrome_hwnd, None);
    }

    #[test]
    fn first_desktop_refuses_a_live_workspaces_terminal() {
        let (f, mut s, _, _, b) = setup();
        let before = s.clone();
        let e = move_to_first_desktop(&mut s, &f, 101).unwrap_err();
        assert_eq!(e.to_string(), "a workspace's own terminal can't be moved");
        assert_eq!(s, before);
        assert_eq!(f.desktop_of_window(101), Some(b));
    }

    #[test]
    fn first_desktop_refuses_a_gone_window() {
        let (f, mut s, _, a, _) = setup();
        f.switch_to(&a).unwrap();
        let before = s.clone();
        assert!(move_to_first_desktop(&mut s, &f, 999).is_err());
        assert_eq!(s, before);
        assert_eq!(f.current(), Some(a));
    }
}
