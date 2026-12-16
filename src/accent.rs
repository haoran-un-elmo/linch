//! The Windows accent colour follows the workspace on the current desktop.
//!
//! `State.own_accent` is the user's accent, put back off workspace desktops
//! and when linch stops marking. `State.set_accent` is the pair linch last
//! set, as read back: an accent on screen that differs from it is the user's.
//! Only the `accent` field is compared: Windows derives the Start shade from
//! it and may change that shade later, while a user change always changes it.
//! Every set is preceded by `save` (the caller persists the state), so the
//! saved `set_accent` names linch's colour before it reaches the screen.
use anyhow::Result;

use crate::colour;
use crate::state::{Accent, State};
use crate::winsys::WinSys;

/// Reads the accent on screen. If it is not the one linch last set, the user
/// (or Windows) chose it: it becomes `own_accent`. Returns it.
pub fn capture_own(state: &mut State, ws: &impl WinSys) -> Result<Accent> {
    let current = ws.accent()?;
    if !is_linch(state, current) {
        state.own_accent = Some(current);
    }
    Ok(current)
}

/// Whether `a` is the accent linch last set.
fn is_linch(state: &State, a: Accent) -> bool {
    state.set_accent.is_some_and(|s| s.accent == a.accent)
}

/// Sets the accent for the current desktop and light mode: the colour of the
/// workspace there, else the user's own. Does nothing while the pair matches
/// `applied` (the last one handled), or while the user's accent is unknown.
pub fn follow(
    state: &mut State,
    ws: &impl WinSys,
    applied: &mut Option<(String, bool)>,
    save: &mut dyn FnMut(&State) -> Result<()>,
) -> Result<()> {
    let guid = ws.current_desktop()?;
    let light = ws.light_mode();
    if applied.as_ref().is_some_and(|(g, l)| *g == guid && *l == light) {
        return Ok(());
    }
    // Capture before any set: a set first would overwrite the user's accent
    // before it was recorded, and it could never be restored.
    let current = capture_own(state, ws)?;
    let Some(own) = state.own_accent else {
        return Ok(());
    };
    // Windows derives the Start shade from the accent; passing it for both is fine.
    let target = match colour::on_desktop(state, &guid) {
        Some(c) => Accent { start: c.value(light), accent: c.value(light) },
        None => own,
    };
    if target != current {
        set(state, ws, target, save)?;
    }
    *applied = Some((guid, light));
    Ok(())
}

/// Puts the user's accent back if linch's is still on screen. A colour the
/// user chose meanwhile is left alone (and becomes `own_accent`).
pub fn restore_own(state: &mut State, ws: &impl WinSys, save: &mut dyn FnMut(&State) -> Result<()>) -> Result<()> {
    let current = capture_own(state, ws)?;
    match state.own_accent {
        Some(own) if is_linch(state, current) && own.accent != current.accent => set(state, ws, own, save),
        _ => Ok(()),
    }
}

/// Saves the state naming `a` as `set_accent`, sets `a`, and records what
/// Windows reports back (it may adjust the start colour). `set_accent`, in
/// memory and on disk, must name whatever linch put on screen even when a call
/// fails or the daemon dies, or the next capture takes linch's colour as the
/// user's. Sets nothing if the save fails.
fn set(state: &mut State, ws: &impl WinSys, a: Accent, save: &mut dyn FnMut(&State) -> Result<()>) -> Result<()> {
    let prev = state.set_accent;
    // Recorded first, for a read-back that fails after a successful set.
    state.set_accent = Some(a);
    if let Err(e) = save(state) {
        state.set_accent = prev;
        return Err(e.context("saving state before setting the accent"));
    }
    if let Err(e) = ws.set_accent(a) {
        // A failed set may still have applied; keep `a` only if it did.
        if !ws.accent().is_ok_and(|now| now.accent == a.accent) {
            state.set_accent = prev;
            // Best effort: the file still names `a`. Left there, a crash would
            // make the colour on screen (maybe linch's `prev`) the user's.
            let _ = save(state);
        }
        return Err(e);
    }
    state.set_accent = Some(ws.accent()?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Accent, NameSource, State, Status, Workspace};
    use crate::winsys::{FakeWinSys, WinSys};
    use chrono::Utc;

    const OWN: Accent = Accent { start: 0x74633B, accent: 0x847545 };
    const TEAL: Accent = Accent { start: 0x1C8A9C, accent: 0x1C8A9C };
    const X: Accent = Accent { start: 0x101010, accent: 0x202020 };

    /// Desktops D (holding a `teal` workspace, current) and U (unmanaged).
    fn setup() -> (FakeWinSys, State, String, String) {
        let f = FakeWinSys::new();
        let d = f.add_desktop("D");
        let u = f.add_desktop("U");
        let w = Workspace {
            id: "w".into(),
            name: "w".into(),
            name_source: NameSource::Hook,
            project: "p".into(),
            session_name: None,
            status: Status::Live,
            desktop_guid: Some(d.clone()),
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: "/c".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: Some(1),
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: Utc::now(),
            closed_at: None,
            color: Some("teal".into()),
        };
        (f, State { workspaces: vec![w], ..State::default() }, d, u)
    }

    /// A state save that always succeeds.
    fn ok(_: &State) -> Result<()> {
        Ok(())
    }

    fn last(f: &FakeWinSys) -> Option<Accent> {
        f.accent_sets().last().copied()
    }

    #[test]
    fn follow_sets_the_workspace_colour_on_its_desktop() {
        let (f, mut s, _, _) = setup();
        follow(&mut s, &f, &mut None, &mut ok).unwrap();
        assert_eq!(last(&f), Some(TEAL));
        assert_eq!(s.own_accent, Some(OWN));
        assert_eq!(s.set_accent, Some(TEAL));
    }

    #[test]
    fn follow_restores_own_accent_off_workspace_desktops() {
        let (f, mut s, _, u) = setup();
        let mut applied = None;
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(f.accent_sets(), vec![TEAL, OWN]);
    }

    #[test]
    fn follow_does_nothing_when_desktop_and_mode_are_unchanged() {
        let (f, mut s, _, _) = setup();
        let mut applied = None;
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(f.accent_sets().len(), 1);
    }

    #[test]
    fn follow_uses_the_light_value_in_light_mode() {
        let (f, mut s, _, _) = setup();
        let mut applied = None;
        f.set_light_mode(true);
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(last(&f), Some(Accent { start: 0x136B78, accent: 0x136B78 }));
        f.set_light_mode(false);
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(last(&f), Some(TEAL));
        assert_eq!(f.accent_sets().len(), 2);
    }

    #[test]
    fn follow_picks_up_user_change_as_own() {
        let (f, mut s, d, u) = setup();
        let mut applied = None;
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        f.set_user_accent(X);
        f.switch_to(&d).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(X));
        assert_eq!(last(&f), Some(X));
    }

    // After a crash `set_accent` still names the linch colour on screen, so it
    // must not be mistaken for the user's own.
    #[test]
    fn crash_leftover_is_not_taken_as_own() {
        let (f, mut s, _, u) = setup();
        s.own_accent = Some(X);
        s.set_accent = Some(TEAL);
        f.set_user_accent(TEAL);
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut None, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(X));
        assert_eq!(last(&f), Some(X));
    }

    #[test]
    fn restore_own_puts_back_the_users_accent() {
        let (f, mut s, _, _) = setup();
        follow(&mut s, &f, &mut None, &mut ok).unwrap();
        restore_own(&mut s, &f, &mut ok).unwrap();
        assert_eq!(f.accent_sets(), vec![TEAL, OWN]);
        assert_eq!(s.set_accent, Some(OWN));
    }

    #[test]
    fn restore_own_leaves_a_user_change_alone() {
        let (f, mut s, _, _) = setup();
        follow(&mut s, &f, &mut None, &mut ok).unwrap();
        f.set_user_accent(X);
        restore_own(&mut s, &f, &mut ok).unwrap();
        assert_eq!(f.accent_sets(), vec![TEAL]);
        assert_eq!(s.own_accent, Some(X));
    }

    #[test]
    fn follow_errs_without_setting_when_the_accent_cannot_be_read() {
        let (f, mut s, _, _) = setup();
        f.fail_accent(true);
        assert!(follow(&mut s, &f, &mut None, &mut ok).is_err());
        assert!(f.accent_sets().is_empty());
    }

    // The colour reached the screen but reading it back failed: it must still
    // count as linch's, not become the user's own.
    #[test]
    fn a_failed_read_back_does_not_make_linch_colour_own() {
        let (f, mut s, _, u) = setup();
        let mut applied = None;
        f.fail_next_read_back();
        assert!(follow(&mut s, &f, &mut applied, &mut ok).is_err());
        assert_eq!(f.accent_sets(), vec![TEAL]);
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(OWN));
        assert_eq!(last(&f), Some(OWN));
    }

    // A set that fails yet changes the screen leaves linch's colour there.
    #[test]
    fn a_failed_set_that_applies_does_not_make_linch_colour_own() {
        let (f, mut s, _, u) = setup();
        let mut applied = None;
        f.fail_next_set(true);
        assert!(follow(&mut s, &f, &mut applied, &mut ok).is_err());
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(OWN));
        assert_eq!(last(&f), Some(OWN));
    }

    // A restore that fails leaves linch's colour on screen; it must not
    // then be taken as the user's.
    #[test]
    fn a_failed_restore_does_not_make_linch_colour_own() {
        let (f, mut s, _, _) = setup();
        follow(&mut s, &f, &mut None, &mut ok).unwrap();
        f.fail_next_set(false);
        assert!(restore_own(&mut s, &f, &mut ok).is_err());
        restore_own(&mut s, &f, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(OWN));
        assert_eq!(f.accent_sets(), vec![TEAL, OWN]);
    }

    // Windows derives the Start shade itself and may change it after a set.
    #[test]
    fn a_start_shade_change_does_not_make_linch_colour_own() {
        let (f, mut s, _, u) = setup();
        let mut applied = None;
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        f.set_user_accent(Accent { start: 0x086A7B, accent: TEAL.accent });
        f.switch_to(&u).unwrap();
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(OWN));
        assert_eq!(last(&f), Some(OWN));

        // restore_own also sees the reshaded colour as linch's.
        let (f, mut s, _, _) = setup();
        follow(&mut s, &f, &mut None, &mut ok).unwrap();
        f.set_user_accent(Accent { start: 0x086A7B, accent: TEAL.accent });
        restore_own(&mut s, &f, &mut ok).unwrap();
        assert_eq!(s.own_accent, Some(OWN));
        assert_eq!(f.accent_sets(), vec![TEAL, OWN]);
    }

    // The accent on screen is linch's own (`set_accent`) but the user's was
    // never recorded: there is nothing to restore to, so nothing is set.
    #[test]
    fn follow_sets_nothing_while_own_accent_is_unknown() {
        let (f, mut s, _, _) = setup();
        s.set_accent = Some(X);
        f.set_user_accent(X);
        let mut applied = None;
        follow(&mut s, &f, &mut applied, &mut ok).unwrap();
        assert!(f.accent_sets().is_empty());
        assert_eq!(s.own_accent, None);
        assert_eq!(applied, None);
    }

    // A crash between a set and the next save must not leave linch's colour
    // on screen unrecorded: the state is saved, naming it, before the set.
    #[test]
    fn set_saves_the_state_before_setting() {
        let (f, mut s, _, _) = setup();
        let mut saves = Vec::new();
        follow(&mut s, &f, &mut None, &mut |st: &State| {
            saves.push((st.own_accent, st.set_accent, f.accent_sets().len()));
            Ok(())
        })
        .unwrap();
        assert_eq!(saves, vec![(Some(OWN), Some(TEAL), 0)]);
        assert_eq!(f.accent_sets(), vec![TEAL]);
    }

    #[test]
    fn a_failed_save_sets_nothing() {
        let (f, mut s, _, _) = setup();
        let mut applied = None;
        let r = follow(&mut s, &f, &mut applied, &mut |_: &State| Err(anyhow::anyhow!("disk full")));
        assert!(r.is_err());
        assert!(f.accent_sets().is_empty());
        assert_eq!(s.set_accent, None);
        assert_eq!(applied, None);
    }

    // The saved file named a colour that never reached the screen; it is
    // saved again with what is there, or a crash could make that colour's
    // predecessor (linch's) the user's.
    #[test]
    fn a_failed_set_that_does_not_apply_saves_the_previous_record() {
        let (f, mut s, _, _) = setup();
        s.set_accent = Some(X);
        f.set_user_accent(X);
        s.own_accent = Some(OWN);
        f.fail_next_set(false);
        let mut saves = Vec::new();
        let r = follow(&mut s, &f, &mut None, &mut |st: &State| {
            saves.push(st.set_accent);
            Ok(())
        });
        assert!(r.is_err());
        assert_eq!(saves, vec![Some(TEAL), Some(X)]);
        assert_eq!(s.set_accent, Some(X));
    }
}
