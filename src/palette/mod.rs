//! Palette model: builds the ordered entry list (live workspaces, other
//! desktops, closed workspaces) and filters it by a multi-term query.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::state::{State, Status, Workspace};
use crate::winsys::DesktopInfo;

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
}

/// Order: live workspaces (newest `last_active` first), unmanaged desktops
/// (Windows order), closed workspaces (newest first). Ties break by name.
pub fn entries(state: &State, desktops: &[DesktopInfo]) -> Vec<Entry> {
    let by_recency = |status: Status| {
        let mut ws: Vec<&Workspace> =
            state.workspaces.iter().filter(|w| w.status == status).collect();
        ws.sort_by(|a, b| b.last_active.cmp(&a.last_active).then_with(|| a.name.cmp(&b.name)));
        ws
    };
    let owned: HashSet<&str> =
        state.workspaces.iter().filter_map(|w| w.desktop_guid.as_deref()).collect();

    let mut out: Vec<Entry> = by_recency(Status::Live)
        .into_iter()
        .map(|w| workspace_entry(w, EntryKind::Live))
        .collect();
    for (i, d) in desktops.iter().enumerate() {
        if owned.contains(d.guid.as_str()) {
            continue;
        }
        let title = desktop_label(i, d);
        out.push(Entry {
            target: Target::Desktop { guid: d.guid.clone() },
            kind: EntryKind::Unmanaged,
            search: title.to_lowercase(),
            title,
            detail: "desktop".into(),
            current: false,
        });
    }
    out.extend(by_recency(Status::Closed).into_iter().map(|w| workspace_entry(w, EntryKind::Closed)));
    out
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

/// Keeps entries whose search text contains every whitespace-separated term
/// of `query` (case-insensitive), preserving order. A blank query keeps all.
pub fn filter(entries: &[Entry], query: &str) -> Vec<Entry> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    entries
        .iter()
        .filter(|e| terms.iter().all(|t| e.search.contains(t.as_str())))
        .cloned()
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
        assert_eq!(titles(&all), ["b", "a", "Docs", "Desktop 4", "c"]);
        assert_eq!(filter(&all, "  "), all);
    }

    #[test]
    fn equal_last_active_breaks_by_name() {
        let now = Utc::now();
        let mut y = ws("y", "P", Status::Live, 0);
        let mut x = ws("x", "P", Status::Live, 0);
        y.last_active = now;
        x.last_active = now;
        let s = State { version: 1, workspaces: vec![y, x], ..State::default() };
        assert_eq!(titles(&entries(&s, &[])), ["x", "y"]);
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
        assert_eq!(got.iter().map(|e| e.search.contains("projecta")).collect::<Vec<_>>(), [false, true]);
        assert_eq!(titles(&got), ["b", "a"]);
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
        assert_eq!(unmanaged[0].target, Target::Desktop { guid: "x1".into() });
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

    #[test]
    fn entry_json_without_current_parses_and_filter_keeps_flag() {
        let json = r#"{"target":{"kind":"desktop","guid":"g"},"kind":"unmanaged","title":"T","detail":"d","search":"t"}"#;
        let mut e: Entry = serde_json::from_str(json).unwrap();
        assert!(!e.current);
        e.current = true;
        assert!(filter(&[e], "t")[0].current);
    }
}
