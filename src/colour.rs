//! The workspace colour pool and how colours are assigned.
//!
//! Each workspace carries the name of one pool entry. Choice favours the
//! least used shades, then the least used family, among live workspaces.
use crate::state::{State, Status, Workspace};

/// One pool entry; `dark` and `light` are `0xRRGGBB` for dark and light themes.
#[derive(Debug, PartialEq, Eq)]
pub struct Colour {
    pub name: &'static str,
    pub family: &'static str,
    pub dark: u32,
    pub light: u32,
}

impl Colour {
    /// The colour for the light or dark theme.
    pub fn value(&self, light: bool) -> u32 {
        if light { self.light } else { self.dark }
    }
}

pub const POOL: [Colour; 20] = [
    Colour { name: "red", family: "red", dark: 0xE5534B, light: 0xC62828 },
    Colour { name: "maroon", family: "red", dark: 0xA8323A, light: 0x8B1E24 },
    Colour { name: "orange", family: "orange", dark: 0xF0883E, light: 0xD9631E },
    Colour { name: "rust", family: "orange", dark: 0xC2571A, light: 0xA8460F },
    Colour { name: "gold", family: "yellow", dark: 0xE3B341, light: 0xB88A00 },
    Colour { name: "olive", family: "yellow", dark: 0xA89A2E, light: 0x7F7417 },
    Colour { name: "green", family: "green", dark: 0x3FB950, light: 0x2E8B3A },
    Colour { name: "forest", family: "green", dark: 0x2D7D46, light: 0x1F6131 },
    Colour { name: "lime", family: "green", dark: 0x8CC63F, light: 0x5E8F1F },
    Colour { name: "cyan", family: "cyan", dark: 0x39C5CF, light: 0x0E8A94 },
    Colour { name: "teal", family: "cyan", dark: 0x1C8A9C, light: 0x136B78 },
    Colour { name: "aqua", family: "cyan", dark: 0x5FD3BC, light: 0x1F9E86 },
    Colour { name: "blue", family: "blue", dark: 0x4C8DF6, light: 0x1F5FD1 },
    Colour { name: "navy", family: "blue", dark: 0x3355B5, light: 0x23408F },
    Colour { name: "sky", family: "blue", dark: 0x79B8FF, light: 0x3A7FC4 },
    Colour { name: "purple", family: "purple", dark: 0xA371F7, light: 0x7A3FD1 },
    Colour { name: "violet", family: "purple", dark: 0x7B5CD6, light: 0x5B3FB0 },
    Colour { name: "lavender", family: "purple", dark: 0xC3A6FF, light: 0x8C6AD9 },
    Colour { name: "pink", family: "pink", dark: 0xF778BA, light: 0xD6337F },
    Colour { name: "magenta", family: "pink", dark: 0xD2399A, light: 0xA8217A },
];

/// The pool entry called `name`.
pub fn by_name(name: &str) -> Option<&'static Colour> {
    POOL.iter().find(|c| c.name == name)
}

/// The workspace's colour; an unknown name (pool changed) is no colour.
pub fn of(w: &Workspace) -> Option<&'static Colour> {
    w.color.as_deref().and_then(by_name)
}

/// The colour of the workspace on desktop `guid`, preferring a live one.
pub fn on_desktop(state: &State, guid: &str) -> Option<&'static Colour> {
    let mut on = state.workspaces.iter().filter(|w| w.desktop_guid.as_deref() == Some(guid));
    let first = on.next()?;
    let pick = if first.status == Status::Live { first } else { on.find(|w| w.status == Status::Live).unwrap_or(first) };
    of(pick)
}

/// FNV-1a 32-bit; breaks ties stably per workspace id.
fn hash(id: &str) -> u32 {
    id.bytes().fold(0x811c_9dc5, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Picks the colour for workspace `id`. Only the least used shades are
/// candidates (so 20 live workspaces never repeat one); among them the
/// family least used by live workspaces wins, ties broken by a hash of `id`.
pub fn choose(state: &State, id: &str) -> &'static Colour {
    let live: Vec<&Colour> =
        state.workspaces.iter().filter(|w| w.status == Status::Live).filter_map(of).collect();
    let h = hash(id);
    let used = |c: &Colour| live.iter().filter(|l| l.name == c.name).count();
    let min = POOL.iter().map(used).min().unwrap_or(0);
    let candidates: Vec<&Colour> = POOL.iter().filter(|c| used(c) == min).collect();

    let used_family = |f: &str| live.iter().filter(|c| c.family == f).count();
    let mut families: Vec<&str> = Vec::new();
    for c in &candidates {
        if !families.contains(&c.family) {
            families.push(c.family);
        }
    }
    let min = families.iter().map(|f| used_family(f)).min().unwrap_or(0);
    let ties: Vec<&str> = families.into_iter().filter(|f| used_family(f) == min).collect();
    let family = ties[h as usize % ties.len()];

    let shades: Vec<&Colour> = candidates.into_iter().filter(|c| c.family == family).collect();
    shades[(h >> 16) as usize % shades.len()]
}

/// Colours every workspace lacking one: live first, then closed, each most
/// recently active first, each choice seeing the earlier assignments.
pub fn assign_missing(state: &mut State) {
    let mut order: Vec<usize> = (0..state.workspaces.len()).collect();
    order.sort_by_key(|&i| {
        let w = &state.workspaces[i];
        (w.status != Status::Live, std::cmp::Reverse(w.last_active))
    });
    for i in order {
        if of(&state.workspaces[i]).is_none() {
            let name = choose(state, &state.workspaces[i].id).name;
            state.workspaces[i].color = Some(name.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::NameSource;
    use chrono::{Duration, Utc};

    fn ws(id: &str, status: Status, color: Option<&str>) -> Workspace {
        Workspace {
            id: id.into(),
            name: id.into(),
            name_source: NameSource::Hook,
            project: "p".into(),
            session_name: None,
            status,
            desktop_guid: None,
            distro: "D".into(),
            shell: Default::default(),
            cwd: "/c".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: Vec::new(),
            tags: Vec::new(),
            last_active: Utc::now(),
            closed_at: None,
            color: color.map(Into::into),
        }
    }

    fn state_of(live: &[&str]) -> State {
        let mut s = State::default();
        for (i, c) in live.iter().enumerate() {
            s.workspaces.push(ws(&format!("w{i}"), Status::Live, Some(c)));
        }
        s
    }

    const SEVEN: [&str; 7] = ["red", "orange", "gold", "green", "cyan", "blue", "purple"];

    #[test]
    fn pool_has_20_unique_names_in_the_8_claude_families() {
        let mut names: Vec<_> = POOL.iter().map(|c| c.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 20);
        let count = |f: &str| POOL.iter().filter(|c| c.family == f).count();
        let mut fams: Vec<_> = POOL.iter().map(|c| c.family).collect();
        fams.sort();
        fams.dedup();
        assert_eq!(fams, ["blue", "cyan", "green", "orange", "pink", "purple", "red", "yellow"]);
        for f in ["blue", "green", "purple", "cyan"] {
            assert_eq!(count(f), 3, "{f}");
        }
        for f in ["red", "yellow", "orange", "pink"] {
            assert_eq!(count(f), 2, "{f}");
        }
    }

    #[test]
    fn value_picks_theme() {
        let c = by_name("red").unwrap();
        assert_eq!((c.value(false), c.value(true)), (0xE5534B, 0xC62828));
    }

    #[test]
    fn choose_prefers_the_unused_family() {
        assert_eq!(choose(&state_of(&SEVEN), "x").family, "pink");
    }

    #[test]
    fn choose_prefers_an_unused_shade() {
        let all8 = [SEVEN.as_slice(), &["pink"]].concat();
        let c = choose(&state_of(&all8), "x");
        assert!(!all8.contains(&c.name), "{}", c.name);
    }

    #[test]
    fn closed_workspaces_do_not_count() {
        let mut s = state_of(&SEVEN);
        s.workspaces.push(ws("c", Status::Closed, Some("pink")));
        assert_eq!(choose(&s, "x").family, "pink");
    }

    #[test]
    fn unknown_colour_name_counts_as_none() {
        let w = ws("a", Status::Live, Some("mauve"));
        assert_eq!(of(&w), None);
        let mut s = state_of(&SEVEN);
        s.workspaces.push(w);
        assert_eq!(choose(&s, "x").family, "pink");
    }

    #[test]
    fn choose_is_stable_for_an_id() {
        let s = state_of(&["red"]);
        assert_eq!(choose(&s, "abc").name, choose(&s, "abc").name);
    }

    #[test]
    fn twenty_live_workspaces_get_twenty_colours() {
        let mut s = State::default();
        for i in 0..20 {
            let mut w = ws(&format!("id-{i}"), Status::Live, None);
            w.color = Some(choose(&s, &w.id).name.into());
            s.workspaces.push(w);
        }
        let mut names: Vec<_> = s.workspaces.iter().map(|w| w.color.clone().unwrap()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 20);
    }

    #[test]
    fn assign_missing_keeps_existing_and_fills_live_first() {
        let mut s = State::default();
        s.workspaces.push(ws("old-closed", Status::Closed, None));
        s.workspaces.push(ws("has", Status::Live, Some("teal")));
        s.workspaces.push(ws("live2", Status::Live, None));
        s.workspaces.push(ws("live3", Status::Live, None));
        s.workspaces[0].last_active = Utc::now() + Duration::hours(1);
        assign_missing(&mut s);
        assert_eq!(s.workspaces[1].color.as_deref(), Some("teal"));
        assert!(s.workspaces.iter().all(|w| of(w).is_some()));
        let fam = |i: usize| of(&s.workspaces[i]).unwrap().family;
        assert_ne!(fam(2), "cyan");
        assert_ne!(fam(3), "cyan");
        assert_ne!(fam(2), fam(3));
    }

    #[test]
    fn on_desktop_prefers_live() {
        let mut s = State::default();
        let mut closed = ws("c", Status::Closed, Some("red"));
        closed.desktop_guid = Some("g".into());
        let mut live = ws("l", Status::Live, Some("blue"));
        live.desktop_guid = Some("g".into());
        s.workspaces.push(closed);
        s.workspaces.push(live);
        assert_eq!(on_desktop(&s, "g").unwrap().name, "blue");
        assert_eq!(on_desktop(&s, "other"), None);
    }
}
