//! Palette model: builds the ordered entry list (live workspaces, other
//! desktops, closed workspaces) and filters it by a multi-term query.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::state::{State, Status, Workspace};
use crate::winsys::{DesktopInfo, WindowInfo};

#[cfg(windows)]
mod draw;
#[cfg(windows)]
pub mod toast;
#[cfg(windows)]
pub mod win32;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Workspace { id: String },
    Desktop { guid: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Live,
    Unmanaged,
    Closed,
}

/// A window on an entry's desktop that `filter` can match.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WindowHit {
    pub hwnd: i64,
    /// `title  ·  app`, original case.
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub target: Target,
    pub kind: EntryKind,
    pub title: String,
    pub detail: String,
    /// Lowercased, space-joined text that `filter` matches against.
    pub search: String,
    /// The desktop the user is on now; set by `mark_current`.
    #[serde(default)]
    pub current: bool,
    /// Each window on this entry's desktop; set by `add_windows`, matched
    /// by `filter` on its label.
    #[serde(default)]
    pub windows: Vec<WindowHit>,
    /// The window `filter` matched when `search` alone did not; the palette
    /// shows it in place of `detail`.
    #[serde(default)]
    pub hit: Option<WindowHit>,
}

/// Order: unmanaged desktops (Windows' first desktop on top, the rest A–Z),
/// live workspaces (their desktops' Windows order), closed workspaces (A–Z).
/// Names compare ignoring case.
pub fn entries(state: &State, desktops: &[DesktopInfo]) -> Vec<Entry> {
    let owned: HashSet<&str> =
        state.workspaces.iter().filter_map(|w| w.desktop_guid.as_deref()).collect();
    let with_status = |status: Status| state.workspaces.iter().filter(move |w| w.status == status);

    let mut unmanaged: Vec<(usize, Entry)> = desktops
        .iter()
        .enumerate()
        .filter(|(_, d)| !owned.contains(d.guid.as_str()))
        .map(|(i, d)| {
            let title = desktop_label(i, d);
            let entry = Entry {
                target: Target::Desktop { guid: d.guid.clone() },
                kind: EntryKind::Unmanaged,
                search: title.to_lowercase(),
                title,
                detail: "desktop".into(),
                current: false,
                windows: vec![],
                hit: None,
            };
            (i, entry)
        })
        .collect();
    unmanaged.sort_by(|(i, a), (j, b)| (*i != 0).cmp(&(*j != 0)).then_with(|| alphabetical(&a.title, &b.title)));

    // A live workspace whose desktop is not listed sorts last.
    let position = |w: &Workspace| {
        w.desktop_guid.as_deref().and_then(|g| desktops.iter().position(|d| d.guid == g)).unwrap_or(usize::MAX)
    };
    let mut live: Vec<&Workspace> = with_status(Status::Live).collect();
    live.sort_by(|a, b| position(a).cmp(&position(b)).then_with(|| alphabetical(&a.name, &b.name)));

    let mut closed: Vec<&Workspace> = with_status(Status::Closed).collect();
    closed.sort_by(|a, b| alphabetical(&a.name, &b.name));

    let mut out: Vec<Entry> = unmanaged.into_iter().map(|(_, e)| e).collect();
    out.extend(live.into_iter().map(|w| workspace_entry(w, EntryKind::Live)));
    out.extend(closed.into_iter().map(|w| workspace_entry(w, EntryKind::Closed)));
    out
}

impl EntryKind {
    /// The title the palette shows above this kind's group.
    pub fn group_title(self) -> &'static str {
        match self {
            EntryKind::Unmanaged => "Desktops",
            EntryKind::Live => "Workspaces",
            EntryKind::Closed => "Closed",
        }
    }
}

/// Case-insensitive A–Z; names equal but for case fall back to exact order so
/// the result is stable.
fn alphabetical(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Whether `entries[i]` opens a group (it is first, or its kind differs from
/// the entry above), so the palette draws the group title over it.
pub fn starts_group(entries: &[Entry], i: usize) -> bool {
    match (entries.get(i), i.checked_sub(1).and_then(|p| entries.get(p))) {
        (Some(e), Some(prev)) => e.kind != prev.kind,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// What the palette calls desktop `d`, at `index` in Windows order: its
/// name, or `Desktop N` (1-based) when unnamed, as Windows shows it.
pub fn desktop_label(index: usize, d: &DesktopInfo) -> String {
    if d.name.is_empty() { format!("Desktop {}", index + 1) } else { d.name.clone() }
}

fn workspace_entry(w: &Workspace, kind: EntryKind) -> Entry {
    let git = w.git.as_ref();
    let pr = git.and_then(|g| g.pr_number);

    let mut detail = w.cwd.clone();
    if let Some(n) = pr {
        detail.push_str(&format!("  ·  PR #{n}"));
    }
    if kind == EntryKind::Closed {
        detail.push_str("  ·  closed");
    }

    let mut parts: Vec<String> = vec![w.name.clone(), w.project.clone()];
    parts.extend(w.session_name.clone());
    parts.push(w.cwd.clone());
    parts.extend(git.and_then(|g| g.branch.clone()));
    if let Some(n) = pr {
        parts.push(format!("PR #{n}"));
        parts.push(n.to_string());
    }
    parts.extend(git.and_then(|g| g.pr_url.clone()));
    parts.extend(w.urls.iter().cloned());
    parts.extend(w.tags.iter().cloned());

    Entry {
        target: Target::Workspace { id: w.id.clone() },
        kind,
        title: w.name.clone(),
        detail,
        search: parts.join(" ").to_lowercase(),
        current: false,
        windows: vec![],
        hit: None,
    }
}

/// Sets `current` on the entry for the desktop `guid`: a live workspace
/// owning it, or the unmanaged desktop. Closed workspaces are never current.
pub fn mark_current(entries: &mut [Entry], state: &State, guid: &str) {
    for e in entries {
        e.current = match (&e.target, e.kind) {
            (_, EntryKind::Closed) => false,
            (Target::Desktop { guid: g }, _) => g == guid,
            (Target::Workspace { id }, _) => state
                .workspaces
                .iter()
                .any(|w| &w.id == id && w.desktop_guid.as_deref() == Some(guid)),
        };
    }
}

/// Gives each unmanaged desktop and live workspace the windows on its desktop.
/// Closed workspaces have none.
pub fn add_windows(entries: &mut [Entry], state: &State, windows: &[WindowInfo]) {
    for e in entries {
        let guid = match (&e.target, e.kind) {
            (_, EntryKind::Closed) => continue,
            (Target::Desktop { guid }, _) => Some(guid.as_str()),
            (Target::Workspace { id }, _) => {
                state.workspaces.iter().find(|w| &w.id == id).and_then(|w| w.desktop_guid.as_deref())
            }
        };
        e.windows = windows
            .iter()
            .filter(|w| Some(w.desktop_guid.as_str()) == guid && !w.title.is_empty())
            .map(|w| WindowHit { hwnd: w.hwnd, label: format!("{}  ·  {}", w.title, w.app) })
            .collect();
    }
}

/// Keeps entries where every whitespace-separated term of `query` is found,
/// case-insensitive, in the search text or one of the windows, preserving
/// order. A blank query keeps all. When some term is only in the windows,
/// `hit` names the first window holding all such terms (else any of them).
pub fn filter(entries: &[Entry], query: &str) -> Vec<Entry> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    entries
        .iter()
        .filter_map(|e| {
            let missing: Vec<&str> =
                terms.iter().map(String::as_str).filter(|t| !e.search.contains(t)).collect();
            let lower: Vec<String> = e.windows.iter().map(|w| w.label.to_lowercase()).collect();
            if !missing.iter().all(|t| lower.iter().any(|w| w.contains(t))) {
                return None;
            }
            let hit = (!missing.is_empty())
                .then(|| {
                    let all = lower.iter().position(|w| missing.iter().all(|t| w.contains(t)));
                    all.or_else(|| lower.iter().position(|w| missing.iter().any(|t| w.contains(t))))
                })
                .flatten();
            Some(Entry { hit: hit.map(|i| e.windows[i].clone()), ..e.clone() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::GitInfo;
    use chrono::{Duration, Utc};

    fn ws(name: &str, project: &str, status: Status, age_mins: i64) -> Workspace {
        Workspace {
            id: format!("id-{name}"),
            name: name.into(),
            name_source: Default::default(),
            project: project.into(),
            session_name: None,
            status,
            desktop_guid: Some(format!("g-{name}")),
            distro: "Debian".into(),
            cwd: format!("/home/u/{name}"),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: vec![],
            tags: vec![],
            last_active: Utc::now() - Duration::minutes(age_mins),
        }
    }

    fn desk(guid: &str, name: &str) -> DesktopInfo {
        DesktopInfo { guid: guid.into(), name: name.into() }
    }

    fn sample() -> (State, Vec<DesktopInfo>) {
        let mut a = ws("a", "ProjectA", Status::Live, 5);
        a.git = Some(GitInfo {
            branch: Some("feature/login".into()),
            pr_number: Some(223),
            pr_url: Some("https://github.com/o/r/pull/223".into()),
            ..Default::default()
        });
        a.tags = vec!["urgent".into()];
        let b = ws("b", "ProjectB", Status::Live, 1);
        let c = ws("c", "Other", Status::Closed, 10);
        let state = State { version: 1, workspaces: vec![a, b, c], ..State::default() };
        let desktops = vec![desk("g-a", "a"), desk("g-b", "b"), desk("x1", "Docs"), desk("x2", "")];
        (state, desktops)
    }

    fn titles(es: &[Entry]) -> Vec<&str> {
        es.iter().map(|e| e.title.as_str()).collect()
    }

    #[test]
    fn empty_query_returns_all_in_order() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert_eq!(titles(&all), ["Desktop 4", "Docs", "a", "b", "c"]);
        assert_eq!(filter(&all, "  "), all);
    }

    #[test]
    fn first_desktop_pinned_then_desktops_a_to_z() {
        let d = vec![desk("x1", "salary"), desk("x2", "CF"), desk("x3", "cf"), desk("x4", "Alpha")];
        assert_eq!(titles(&entries(&State::default(), &d)), ["salary", "Alpha", "CF", "cf"]);
    }

    #[test]
    fn workspaces_in_desktop_order_closed_a_to_z() {
        let s = State {
            version: 1,
            workspaces: vec![
                ws("gone", "P", Status::Live, 0),
                ws("Alpha", "P", Status::Live, 0),
                ws("beta", "P", Status::Live, 0),
                ws("Zed", "P", Status::Closed, 0),
                ws("echo", "P", Status::Closed, 60),
            ],
            ..State::default()
        };
        // "gone" has no desktop in the list, so it sorts after the rest.
        let d = vec![desk("main", "Main"), desk("g-beta", "beta"), desk("g-Alpha", "Alpha")];
        assert_eq!(titles(&entries(&s, &d)), ["Main", "beta", "Alpha", "gone", "echo", "Zed"]);
    }

    #[test]
    fn group_starts_at_top_and_where_kind_changes() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        let starts: Vec<bool> = (0..all.len()).map(|i| starts_group(&all, i)).collect();
        assert_eq!(starts, [true, false, true, false, true]);
        assert!(!starts_group(&all, all.len()));
        let first_of_each: Vec<&str> =
            all.iter().enumerate().filter(|(i, _)| starts[*i]).map(|(_, e)| e.kind.group_title()).collect();
        assert_eq!(first_of_each, ["Desktops", "Workspaces", "Closed"]);
    }

    #[test]
    fn terms_must_all_match() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert_eq!(titles(&filter(&all, "proj 223")), ["a"]);
        assert!(filter(&all, "projectb 223").is_empty());
    }

    #[test]
    fn prefix_finds_both_projects() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        let got = filter(&all, "Proj");
        assert_eq!(got.iter().map(|e| e.search.contains("projecta")).collect::<Vec<_>>(), [true, false]);
        assert_eq!(titles(&got), ["a", "b"]);
    }

    #[test]
    fn pr_number_matches() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert_eq!(titles(&filter(&all, "223")), ["a"]);
        assert_eq!(titles(&filter(&all, "PR #223")), ["a"]);
    }

    #[test]
    fn matches_branch_url_tag_cwd() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        for q in ["login", "github.com", "URGENT", "/home/u/a"] {
            assert_eq!(titles(&filter(&all, q)), ["a"], "query {q}");
        }
    }

    #[test]
    fn workspace_desktops_not_listed_as_unmanaged() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        let unmanaged: Vec<_> = all.iter().filter(|e| e.kind == EntryKind::Unmanaged).collect();
        assert_eq!(unmanaged.len(), 2);
        assert!(unmanaged.iter().all(|e| e.detail == "desktop"));
        assert_eq!(unmanaged[0].target, Target::Desktop { guid: "x2".into() });
    }

    #[test]
    fn unnamed_desktop_label() {
        let all = entries(&State::default(), &[desk("g0", "")]);
        assert_eq!(all[0].title, "Desktop 1");
        assert_eq!(all[0].search, "desktop 1");
    }

    #[test]
    fn closed_marked_in_detail() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        let closed = all.last().unwrap();
        assert_eq!(closed.kind, EntryKind::Closed);
        assert_eq!(closed.detail, "/home/u/c  ·  closed");
        let a = all.iter().find(|e| e.title == "a").unwrap();
        assert_eq!(a.detail, "/home/u/a  ·  PR #223");
    }

    fn current_titles(es: &[Entry]) -> Vec<&str> {
        es.iter().filter(|e| e.current).map(|e| e.title.as_str()).collect()
    }

    #[test]
    fn marks_live_workspace_desktop() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "g-a");
        assert_eq!(current_titles(&all), ["a"]);
    }

    #[test]
    fn marks_unmanaged_desktop() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "x1");
        assert_eq!(current_titles(&all), ["Docs"]);
    }

    #[test]
    fn closed_workspace_never_current() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "g-c");
        assert!(current_titles(&all).is_empty());
    }

    #[test]
    fn unknown_guid_marks_nothing() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "nope");
        assert!(current_titles(&all).is_empty());
    }

    fn win(hwnd: i64, guid: &str, title: &str, app: &str) -> WindowInfo {
        WindowInfo { hwnd, desktop_guid: guid.into(), title: title.into(), app: app.into() }
    }

    #[test]
    fn window_titles_and_apps_match_and_name_the_hit() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        let windows = [
            win(1, "x1", "Meet - abc-defg-hij - Google Chrome", "chrome"),
            win(2, "g-b", "Huddle", "slack"),
            win(3, "g-c", "Meet - closed", "chrome"),
        ];
        add_windows(&mut all, &s, &windows);
        let got = filter(&all, "meet");
        assert_eq!(titles(&got), ["Docs"]);
        assert_eq!(
            got[0].hit,
            Some(WindowHit { hwnd: 1, label: "Meet - abc-defg-hij - Google Chrome  ·  chrome".into() })
        );
        let got = filter(&all, "slack");
        assert_eq!(titles(&got), ["b"]);
        // Matched by its own search text: no hit shown.
        assert_eq!(filter(&all, "docs")[0].hit, None);
        assert!(filter(&all, "meet slack").is_empty());
    }

    #[test]
    fn hit_prefers_the_window_holding_every_missing_term() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        let windows = [
            win(1, "x1", "alpha only", "app"),
            win(2, "x1", "beta only", "app"),
            win(3, "x1", "alpha beta", "app"),
        ];
        add_windows(&mut all, &s, &windows);
        assert_eq!(filter(&all, "alpha beta")[0].hit.as_ref().map(|h| h.hwnd), Some(3));
    }

    #[test]
    fn hit_falls_back_to_first_window_holding_any_term() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        let windows = [
            win(1, "x1", "unrelated", "app"),
            win(2, "x1", "beta only", "app"),
            win(3, "x1", "alpha only", "app"),
        ];
        add_windows(&mut all, &s, &windows);
        assert_eq!(filter(&all, "alpha beta")[0].hit.as_ref().map(|h| h.hwnd), Some(2));
    }

    #[test]
    fn workspace_without_desktop_gets_no_windows() {
        let (mut s, mut d) = sample();
        s.workspaces[1].desktop_guid = None; // "b"
        d.retain(|x| x.guid != "g-b"); // else it lists as an unmanaged desktop
        let mut all = entries(&s, &d);
        add_windows(&mut all, &s, &[win(2, "g-b", "Huddle", "slack")]);
        assert!(filter(&all, "slack").is_empty());
    }

    #[test]
    fn untitled_windows_are_skipped() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        add_windows(&mut all, &s, &[win(3, "x1", "", "slack")]);
        assert!(filter(&all, "slack").is_empty());
    }

    #[test]
    fn entry_json_without_current_parses_and_filter_keeps_flag() {
        let json = r#"{"target":{"kind":"desktop","guid":"g"},"kind":"unmanaged","title":"T","detail":"d","search":"t"}"#;
        let mut e: Entry = serde_json::from_str(json).unwrap();
        assert!(!e.current);
        e.current = true;
        assert!(filter(&[e], "t")[0].current);
    }
}
