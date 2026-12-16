//! Palette model: builds the ordered entry list (live workspaces, other
//! desktops, closed workspaces) and filters it by a multi-term query.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::colour;
use crate::state::{State, Status, Workspace};
use crate::winsys::{DesktopInfo, WindowInfo};

#[cfg(windows)]
mod draw;
#[cfg(windows)]
mod icons;
pub mod theme;
#[cfg(windows)]
pub mod toast;
#[cfg(windows)]
pub mod win32;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Workspace { id: String },
    Desktop { guid: String },
    /// A single window; activating it only focuses it.
    Window { hwnd: i64 },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Live,
    Unmanaged,
    Closed,
    /// A window of the entry above it, listed under that entry.
    Window,
}

/// A window on an entry's desktop that `filter` can match.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct WindowHit {
    pub hwnd: i64,
    /// `title  ·  app`, original case; what `filter` matches.
    pub label: String,
    /// The title as the palette shows it (app suffix stripped).
    #[serde(default)]
    pub title: String,
    /// The friendly app name.
    #[serde(default)]
    pub app: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub target: Target,
    pub kind: EntryKind,
    pub title: String,
    /// Lowercased, space-joined text that `filter` matches against.
    pub search: String,
    /// The desktop the user is on now; set by `mark_current`.
    #[serde(default)]
    pub current: bool,
    /// The desktop the user was on before this one; set by `mark_previous`.
    #[serde(default)]
    pub previous: bool,
    /// Each window on this entry's desktop; set by `add_windows`, matched
    /// by `filter` on its label.
    #[serde(default)]
    pub windows: Vec<WindowHit>,
    /// The window `filter` matched when `search` alone did not; the palette
    /// shows it in place of `path`.
    #[serde(default)]
    pub hit: Option<WindowHit>,
    /// On a `Window` row: it is the foreground window.
    #[serde(default)]
    pub focused: bool,
    /// On a live workspace: its terminal window.
    #[serde(default)]
    pub terminal_hwnd: Option<i64>,
    /// On a workspace row: its colour, dark-theme `0xRRGGBB`.
    #[serde(default)]
    pub color: Option<u32>,
    /// A workspace's PR number.
    #[serde(default)]
    pub pr: Option<u32>,
    /// A workspace's working directory, home shortened to `~`.
    #[serde(default)]
    pub path: String,
    /// On an unmanaged row: Windows' first desktop.
    #[serde(default)]
    pub first_desktop: bool,
}

/// Order: unmanaged desktops (Windows' first desktop on top, the rest A–Z),
/// live workspaces (A–Z), closed workspaces (A–Z). Names compare ignoring case.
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
                current: false,
                previous: false,
                windows: vec![],
                hit: None,
                focused: false,
                terminal_hwnd: None,
                color: None,
                pr: None,
                path: String::new(),
                first_desktop: i == 0,
            };
            (i, entry)
        })
        .collect();
    unmanaged.sort_by(|(i, a), (j, b)| (*i != 0).cmp(&(*j != 0)).then_with(|| alphabetical(&a.title, &b.title)));

    let mut live: Vec<&Workspace> = with_status(Status::Live).collect();
    live.sort_by(|a, b| alphabetical(&a.name, &b.name));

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
            EntryKind::Window => "Windows",
        }
    }
}

/// Case-insensitive A–Z; names equal but for case fall back to exact order so
/// the result is stable.
fn alphabetical(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Whether `entries[i]` opens a group (it is first, or its kind differs from
/// the nearest row above that is not a window), so the palette draws the
/// group title over it. Window rows continue the group above. A ranked list
/// (see `is_ranked`) has no groups.
pub fn starts_group(entries: &[Entry], i: usize, ranked: bool) -> bool {
    let Some(e) = entries.get(i) else { return false };
    if ranked || e.kind == EntryKind::Window {
        return false;
    }
    match entries[..i].iter().rev().find(|p| p.kind != EntryKind::Window) {
        Some(prev) => e.kind != prev.kind,
        None => true,
    }
}

/// What the palette calls desktop `d`, at `index` in Windows order: its
/// name, or `Desktop N` (1-based) when unnamed, as Windows shows it.
pub fn desktop_label(index: usize, d: &DesktopInfo) -> String {
    if d.name.is_empty() { format!("Desktop {}", index + 1) } else { d.name.clone() }
}

/// A window's (display title, friendly app name) from its raw title and exe
/// stem. A trailing ` - <app>` is stripped only for the known long names.
pub fn window_parts(title: &str, exe: &str) -> (String, String) {
    let (app, suffix) = match exe {
        "chrome" => ("Chrome", Some(" - Google Chrome")),
        "WindowsTerminal" => ("Terminal", None),
        "Code" => ("VS Code", Some(" - Visual Studio Code")),
        "slack" => ("Slack", Some(" - Slack")),
        other => (other, None),
    };
    let title = suffix.and_then(|s| title.strip_suffix(s)).unwrap_or(title);
    (title.to_string(), app.to_string())
}

/// `cwd` with `/home/<user>` or `<drive>:\Users\<user>` shortened to `~`; other paths unchanged.
pub fn short_path(cwd: &str) -> String {
    if let Some(rest) = cwd.strip_prefix("/home/") {
        let (user, tail) = rest.split_once('/').unwrap_or((rest, ""));
        if !user.is_empty() {
            return if tail.is_empty() { "~".into() } else { format!("~/{tail}") };
        }
    }
    // `<drive>:\Users\<user>[\tail]` is a Windows home.
    let b = cwd.as_bytes();
    if b.len() > 9 && b[1] == b':' && b[2] == b'\\' && cwd.get(3..9).is_some_and(|d| d.eq_ignore_ascii_case("users\\")) {
        let rest = &cwd[9..];
        let (user, tail) = rest.split_once('\\').unwrap_or((rest, ""));
        if !user.is_empty() {
            return if tail.is_empty() { "~".into() } else { format!("~\\{tail}") };
        }
    }
    cwd.to_string()
}

/// What the switch toast shows for desktop `guid`: the dark colour and
/// `~`-form cwd of the live workspace on it; `(None, None)` for a plain
/// desktop (a closed workspace's desktop counts as plain).
pub fn toast_info(state: &State, guid: &str) -> (Option<u32>, Option<String>) {
    let live = state.workspaces.iter().find(|w| w.status == Status::Live && w.desktop_guid.as_deref() == Some(guid));
    match live {
        Some(w) => (colour::on_desktop(state, guid).map(|c| c.dark), Some(short_path(&w.cwd))),
        None => (None, None),
    }
}

/// The status tag shown on a workspace row: `Current`, `Restore` (closed),
/// or `PR #n`.
pub fn tag(e: &Entry) -> Option<String> {
    match e.kind {
        EntryKind::Live if e.current => Some("Current".into()),
        EntryKind::Closed => Some("Restore".into()),
        EntryKind::Live => e.pr.map(|n| format!("PR #{n}")),
        _ => None,
    }
}

fn workspace_entry(w: &Workspace, kind: EntryKind) -> Entry {
    let git = w.git.as_ref();
    let pr = git.and_then(|g| g.pr_number);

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
        search: parts.join(" ").to_lowercase(),
        current: false,
        previous: false,
        windows: vec![],
        hit: None,
        focused: false,
        terminal_hwnd: if kind == EntryKind::Live { w.terminal_hwnd } else { None },
        color: crate::colour::of(w).map(|c| c.dark),
        pr,
        path: short_path(&w.cwd),
        first_desktop: false,
    }
}

/// Whether `e` is the entry for desktop `guid`: a live workspace owning it,
/// or the unmanaged desktop. Closed workspaces and windows never are.
fn is_on_desktop(e: &Entry, state: &State, guid: &str) -> bool {
    match (&e.target, e.kind) {
        (_, EntryKind::Closed | EntryKind::Window) => false,
        (Target::Window { .. }, _) => false,
        (Target::Desktop { guid: g }, _) => g == guid,
        (Target::Workspace { id }, _) => state
            .workspaces
            .iter()
            .any(|w| &w.id == id && w.desktop_guid.as_deref() == Some(guid)),
    }
}

/// Sets `current` on the entry for the desktop `guid`.
pub fn mark_current(entries: &mut [Entry], state: &State, guid: &str) {
    for e in entries {
        e.current = is_on_desktop(e, state, guid);
    }
}

/// Sets `previous` on the entry for the desktop `guid`, the one the user was on before.
pub fn mark_previous(entries: &mut [Entry], state: &State, guid: &str) {
    for e in entries {
        e.previous = is_on_desktop(e, state, guid);
    }
}

/// Row Tab selects: the `previous` desktop's row, or the `current` one when
/// `selected` is already the previous row; a missing target falls back to the
/// other. Window rows never count. `None` when neither is listed.
pub fn tab_target(rows: &[Entry], selected: Option<usize>) -> Option<usize> {
    let find = |f: fn(&Entry) -> bool| rows.iter().position(|e| e.kind != EntryKind::Window && f(e));
    let previous = find(|e| e.previous);
    let current = find(|e| e.current);
    if previous.is_some() && previous == selected {
        current.or(previous)
    } else {
        previous.or(current)
    }
}

/// Gives each unmanaged desktop and live workspace the windows on its desktop.
/// Closed workspaces have none.
pub fn add_windows(entries: &mut [Entry], state: &State, windows: &[WindowInfo]) {
    for e in entries {
        let guid = match (&e.target, e.kind) {
            (_, EntryKind::Closed | EntryKind::Window) => continue,
            (Target::Window { .. }, _) => continue,
            (Target::Desktop { guid }, _) => Some(guid.as_str()),
            (Target::Workspace { id }, _) => {
                state.workspaces.iter().find(|w| &w.id == id).and_then(|w| w.desktop_guid.as_deref())
            }
        };
        e.windows = windows
            .iter()
            .filter(|w| Some(w.desktop_guid.as_str()) == guid && !w.title.is_empty())
            .map(|w| {
                let (title, app) = window_parts(&w.title, &w.app);
                WindowHit { hwnd: w.hwnd, label: format!("{}  ·  {}", w.title, w.app), title, app }
            })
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

/// Whether `query` has a term, so `rank` orders by match quality and the
/// palette hides its group titles.
pub fn is_ranked(query: &str) -> bool {
    !query.trim().is_empty()
}

/// `filter`, then (for a ranked query) best match first. An entry's score is
/// the sum over terms of the best tier: 0 title prefix, 1 word start in the
/// title, 2 inside the title, 3 other searched fields, 4 a window label.
/// Ties go live workspaces, unmanaged desktops, closed workspaces, then A–Z.
/// A blank query keeps `filter`'s order.
pub fn rank(entries: &[Entry], query: &str) -> Vec<Entry> {
    let mut out = filter(entries, query);
    if !is_ranked(query) {
        return out;
    }
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let score = |e: &Entry| -> usize {
        let title = e.title.to_lowercase();
        terms
            .iter()
            .map(|t| {
                if title.starts_with(t.as_str()) {
                    0
                } else if at_word_start(&title, t) {
                    1
                } else if title.contains(t.as_str()) {
                    2
                } else if e.search.contains(t.as_str()) {
                    3
                } else {
                    4
                }
            })
            .sum()
    };
    let kind_order = |k: EntryKind| match k {
        EntryKind::Live => 0,
        EntryKind::Unmanaged => 1,
        _ => 2,
    };
    out.sort_by_cached_key(|e| (score(e), kind_order(e.kind), e.title.to_lowercase(), e.title.clone()));
    out
}

/// Whether `term` occurs in `text` right after a non-alphanumeric character.
fn at_word_start(text: &str, term: &str) -> bool {
    // Every boundary is tried: `match_indices` would skip overlapping occurrences.
    text.char_indices().any(|(i, _)| {
        text[i..].starts_with(term) && text[..i].chars().next_back().is_some_and(|c| !c.is_alphanumeric())
    })
}

/// Which entries the user expanded or collapsed by hand; overrides the
/// automatic expansion of `auto_expanded`.
#[derive(Default, Clone, Debug)]
pub struct Expansion {
    pub expanded: HashSet<Target>,
    pub collapsed: HashSet<Target>,
}

/// Whether `query` is ranked and some term is missing from `e.search`, so
/// the entry matched only through its windows.
pub fn auto_expanded(e: &Entry, query: &str) -> bool {
    is_ranked(query) && query.split_whitespace().any(|t| !e.search.contains(&t.to_lowercase()))
}

/// The windows listed under `e`: all of them when expanded by hand; else, for
/// an automatically expanded entry (not collapsed by hand), those holding
/// every term missing from `search`, falling back to those holding any.
fn listed_windows<'a>(e: &'a Entry, query: &str, view: &Expansion) -> Vec<&'a WindowHit> {
    if e.kind == EntryKind::Closed {
        return vec![];
    }
    if view.expanded.contains(&e.target) {
        return e.windows.iter().collect();
    }
    if !auto_expanded(e, query) || view.collapsed.contains(&e.target) {
        return vec![];
    }
    let missing: Vec<String> =
        query.split_whitespace().map(str::to_lowercase).filter(|t| !e.search.contains(t.as_str())).collect();
    let labels: Vec<String> = e.windows.iter().map(|w| w.label.to_lowercase()).collect();
    let pick = |all: bool| -> Vec<&'a WindowHit> {
        let holds = |l: &String| {
            if all { missing.iter().all(|t| l.contains(t.as_str())) } else { missing.iter().any(|t| l.contains(t.as_str())) }
        };
        e.windows.iter().zip(&labels).filter(|(_, l)| holds(l)).map(|(w, _)| w).collect()
    };
    let all = pick(true);
    if all.is_empty() { pick(false) } else { all }
}

/// Whether `e` shows window rows (see `listed_windows`).
pub fn is_expanded(e: &Entry, query: &str, view: &Expansion) -> bool {
    !listed_windows(e, query, view).is_empty()
}

/// A collapsed row's window icons: how many to draw (at most 6) and the
/// `+N` count of the rest.
pub fn chips(count: usize) -> (usize, usize) {
    const MAX: usize = 6;
    (count.min(MAX), count.saturating_sub(MAX))
}

/// The palette's rows for `query`: `rank`, each entry followed by its window
/// rows (`listed_windows`) when `is_expanded`. An entry keeps its `hit`, so
/// Enter on it focuses the matched window. `focused` marks the foreground
/// window's row.
pub fn rows(entries: &[Entry], query: &str, focused: Option<i64>, view: &Expansion) -> Vec<Entry> {
    let mut out = Vec::new();
    for e in &rank(entries, query) {
        let windows = listed_windows(e, query, view);
        out.push(e.clone());
        out.extend(windows.into_iter().map(|w| Entry {
            target: Target::Window { hwnd: w.hwnd },
            kind: EntryKind::Window,
            title: w.label.clone(),
            search: w.label.to_lowercase(),
            current: false,
            previous: false,
            windows: vec![],
            hit: None,
            focused: Some(w.hwnd) == focused,
            terminal_hwnd: None,
            color: None,
            pr: None,
            path: String::new(),
            first_desktop: false,
        }));
    }
    out
}

/// The `Move to` panel's rows for moving a window: live workspaces and
/// Windows' first desktop (when unmanaged), minus `exclude` (the window's own
/// row). A blank query lists the first desktop on top, then workspaces; any
/// other is `rank`ed together. Rows are bare (no `hit`, no windows).
pub fn pick_rows(entries: &[Entry], query: &str, exclude: Option<&Target>) -> Vec<Entry> {
    let mut rows: Vec<Entry> = rank(entries, query)
        .into_iter()
        .filter(|e| (e.kind == EntryKind::Live || e.first_desktop) && Some(&e.target) != exclude)
        .map(|e| Entry { hit: None, windows: vec![], ..e })
        .collect();
    if !is_ranked(query) {
        // Stable: first desktop to the front, workspaces keep A-Z.
        rows.sort_by_key(|e| !e.first_desktop);
    }
    rows
}

/// For a window row, the index of the nearest non-window row above it.
pub fn parent_of(rows: &[Entry], i: usize) -> Option<usize> {
    if rows.get(i)?.kind != EntryKind::Window {
        return None;
    }
    rows[..i].iter().rposition(|e| e.kind != EntryKind::Window)
}

/// What Right does on a row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RightAction {
    /// Show the row's window rows.
    Expand,
    /// Open the row's side panel.
    Actions,
    Nothing,
}

/// Right on `rows[i]`: expands a collapsed row with windows; otherwise opens
/// the actions panel when the row has one (an expanded unmanaged row has none).
pub fn right_action(rows: &[Entry], i: usize, query: &str, view: &Expansion, entries: &[Entry]) -> RightAction {
    let Some(row) = rows.get(i) else { return RightAction::Nothing };
    match row.kind {
        EntryKind::Window if menu_for(rows, i, entries).is_empty() => RightAction::Nothing,
        EntryKind::Window | EntryKind::Closed => RightAction::Actions,
        EntryKind::Live | EntryKind::Unmanaged if !row.windows.is_empty() && !is_expanded(row, query, view) => {
            RightAction::Expand
        }
        EntryKind::Live => RightAction::Actions,
        EntryKind::Unmanaged => RightAction::Nothing,
    }
}

/// The row Left collapses: `rows[i]` if it is expanded, its parent if it is
/// a window row, else `None`.
pub fn collapses(rows: &[Entry], i: usize, query: &str, view: &Expansion) -> Option<usize> {
    let row = rows.get(i)?;
    if row.kind == EntryKind::Window {
        return parent_of(rows, i);
    }
    is_expanded(row, query, view).then_some(i)
}

/// The row to select when the palette opens or the query changes: with a
/// blank query the previous desktop's entry, else the current one, else the
/// first row.
pub fn initial_selection(rows: &[Entry], query: &str) -> usize {
    if is_ranked(query) {
        return 0;
    }
    let find = |f: fn(&Entry) -> bool| rows.iter().position(|e| e.kind != EntryKind::Window && f(e));
    find(|e| e.previous).or_else(|| find(|e| e.current)).unwrap_or(0)
}

/// An action offered in a row's menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuItem {
    OpenInNewWorkspace,
    /// Opens the `Move to` panel of live workspaces to move a window to.
    MoveToWorkspace,
    Rename,
    /// Closes a live workspace's terminal, Chrome window and desktop.
    Close,
}

impl MenuItem {
    pub fn label(self) -> &'static str {
        match self {
            MenuItem::OpenInNewWorkspace => "Open in new workspace",
            MenuItem::MoveToWorkspace => "Move to workspace",
            MenuItem::Rename => "Rename",
            MenuItem::Close => "Close",
        }
    }

    /// Whether the item opens a second panel beside the menu (drawn with a
    /// trailing `›`; Right opens it too).
    pub fn cascades(self) -> bool {
        self == MenuItem::MoveToWorkspace
    }
}

/// The actions for `rows[i]`: a window can open in a new workspace or move
/// to another (unless it is any live workspace's terminal, looked up in
/// `entries`, the rows' source); a live workspace can be renamed or closed, a
/// closed one only renamed.
pub fn menu_for(rows: &[Entry], i: usize, entries: &[Entry]) -> Vec<MenuItem> {
    let Some(row) = rows.get(i) else { return vec![] };
    match (row.kind, &row.target) {
        (EntryKind::Window, Target::Window { hwnd }) => {
            let is_terminal = entries.iter().any(|e| e.kind == EntryKind::Live && e.terminal_hwnd == Some(*hwnd));
            if is_terminal {
                vec![]
            } else {
                vec![MenuItem::OpenInNewWorkspace, MenuItem::MoveToWorkspace]
            }
        }
        (EntryKind::Live, _) => vec![MenuItem::Rename, MenuItem::Close],
        (EntryKind::Closed, _) => vec![MenuItem::Rename],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::GitInfo;

    #[test]
    fn chips_caps_at_six() {
        assert_eq!(chips(0), (0, 0));
        assert_eq!(chips(3), (3, 0));
        assert_eq!(chips(6), (6, 0));
        assert_eq!(chips(8), (6, 2));
    }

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
            shell: Default::default(),
            cwd: format!("/home/u/{name}"),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: vec![],
            tags: vec![],
            last_active: Utc::now() - Duration::minutes(age_mins),
            closed_at: None,
            color: None,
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
    fn workspace_entries_carry_their_colour() {
        let mut live = ws("a", "P", Status::Live, 1);
        live.color = Some("teal".into());
        let mut closed = ws("c", "P", Status::Closed, 2);
        closed.color = Some("navy".into());
        let s = State { version: 1, workspaces: vec![live, closed], ..State::default() };
        let d = vec![desk("g-a", "a"), desk("x1", "Docs")];
        let mut all = entries(&s, &d);
        add_windows(&mut all, &s, &[win(1, "g-a", "Huddle", "slack")]);
        mark_current(&mut all, &s, "g-a");
        let colour = |t: &str| all.iter().find(|e| e.title == t).unwrap().color;
        assert_eq!(colour("a"), Some(0x1C8A9C));
        assert_eq!(colour("c"), Some(0x3355B5));
        assert_eq!(colour("Docs"), None);
        let cur = all.iter().find(|e| e.current).unwrap();
        let shown = rows(&all, "", None, &expanded(&[cur]));
        let window = shown.iter().find(|e| e.kind == EntryKind::Window).unwrap();
        assert_eq!(window.color, None);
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
    fn live_workspaces_are_alphabetical() {
        let s = State {
            version: 1,
            workspaces: vec![
                ws("zeta", "P", Status::Live, 0),
                ws("Alpha", "P", Status::Live, 0),
                ws("Zed", "P", Status::Closed, 0),
                ws("echo", "P", Status::Closed, 60),
            ],
            ..State::default()
        };
        let d = vec![desk("main", "Main"), desk("g-zeta", "zeta"), desk("g-Alpha", "Alpha")];
        assert_eq!(titles(&entries(&s, &d)), ["Main", "Alpha", "zeta", "echo", "Zed"]);
    }

    fn named(title: &str, kind: EntryKind, search: &str) -> Entry {
        Entry {
            target: Target::Desktop { guid: format!("{title}-{kind:?}") },
            kind,
            title: title.into(),
            search: format!("{} {search}", title.to_lowercase()),
            current: false,
            previous: false,
            windows: vec![],
            hit: None,
            focused: false,
            terminal_hwnd: None,
            color: None,
            pr: None,
            path: String::new(),
            first_desktop: false,
        }
    }

    #[test]
    fn rank_prefers_title_prefix_over_word_start_over_substring_over_search_over_window() {
        let mut plain = named("plain", EntryKind::Live, "");
        plain.windows = vec![WindowHit { hwnd: 1, label: "doc.txt  ·  Notepad".into(), ..Default::default() }];
        let all = vec![
            plain,
            named("other", EntryKind::Live, "/home/u/doc"),
            named("xdoc", EntryKind::Live, ""),
            named("my-doc", EntryKind::Live, ""),
            named("doc-intel", EntryKind::Live, ""),
        ];
        assert_eq!(titles(&rank(&all, "doc")), ["doc-intel", "my-doc", "xdoc", "other", "plain"]);
    }

    #[test]
    fn word_start_finds_overlapping_occurrences() {
        assert!(at_word_start("ba-a-a", "a-a"));
        assert!(!at_word_start("baaa", "a"));
        assert!(!at_word_start("a-a", "b"));
    }

    #[test]
    fn rank_window_only_term_lists_entry_below_one_whose_title_holds_all_terms() {
        let mut by_window = named("alpha", EntryKind::Live, "");
        by_window.windows = vec![WindowHit { hwnd: 1, label: "beta page  ·  App".into(), ..Default::default() }];
        let all = vec![by_window, named("alpha beta", EntryKind::Live, "")];
        assert_eq!(titles(&rows(&all, "alpha beta", None, &Expansion::default())), ["alpha beta", "alpha", "beta page  ·  App"]);
    }

    #[test]
    fn rank_ties_go_workspaces_desktops_closed_then_az() {
        let all = vec![
            named("docs-a", EntryKind::Closed, ""),
            named("Docs", EntryKind::Unmanaged, ""),
            named("docs-b", EntryKind::Live, ""),
            named("docs-a", EntryKind::Live, ""),
        ];
        let r = rank(&all, "doc");
        assert_eq!(titles(&r), ["docs-a", "docs-b", "Docs", "docs-a"]);
        assert_eq!(r[0].kind, EntryKind::Live);
        assert_eq!(r[3].kind, EntryKind::Closed);
    }

    #[test]
    fn rank_sums_terms() {
        let all = vec![
            named("salary", EntryKind::Live, "fix"),
            named("salary: fix-login", EntryKind::Live, ""),
        ];
        assert_eq!(titles(&rank(&all, "sal fix")), ["salary: fix-login", "salary"]);
    }

    #[test]
    fn rank_blank_or_whitespace_keeps_order() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert_eq!(rank(&all, "   "), filter(&all, ""));
        assert!(!is_ranked("  "));
        assert!(is_ranked(" a "));
    }

    #[test]
    fn rank_drops_entries_missing_a_term() {
        let all = vec![named("alpha", EntryKind::Live, ""), named("beta", EntryKind::Live, "")];
        assert_eq!(titles(&rank(&all, "alp zzz")), Vec::<&str>::new());
    }

    #[test]
    fn starts_group_is_false_when_ranked() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert!((0..all.len()).all(|i| !starts_group(&all, i, true)));
    }

    #[test]
    fn group_starts_at_top_and_where_kind_changes() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        let starts: Vec<bool> = (0..all.len()).map(|i| starts_group(&all, i, false)).collect();
        assert_eq!(starts, [true, false, true, false, true]);
        assert!(!starts_group(&all, all.len(), false));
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
        assert_eq!(unmanaged[0].target, Target::Desktop { guid: "x2".into() });
    }

    #[test]
    fn unnamed_desktop_label() {
        let all = entries(&State::default(), &[desk("g0", "")]);
        assert_eq!(all[0].title, "Desktop 1");
        assert_eq!(all[0].search, "desktop 1");
    }

    #[test]
    fn closed_workspace_is_last_and_closed() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert_eq!(all.last().unwrap().kind, EntryKind::Closed);
        let a = all.iter().find(|e| e.title == "a").unwrap();
        assert_eq!(a.pr, Some(223));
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
            Some(WindowHit {
                hwnd: 1,
                label: "Meet - abc-defg-hij - Google Chrome  ·  chrome".into(),
                title: "Meet - abc-defg-hij".into(),
                app: "Chrome".into(),
            })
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
        let json = r#"{"target":{"kind":"desktop","guid":"g"},"kind":"unmanaged","title":"T","search":"t"}"#;
        let mut e: Entry = serde_json::from_str(json).unwrap();
        assert!(!e.current);
        e.current = true;
        assert!(filter(&[e], "t")[0].current);
    }

    fn with_windows() -> Vec<Entry> {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "g-a");
        add_windows(
            &mut all,
            &s,
            &[win(1, "g-a", "Editor", "code"), win(2, "g-a", "Docs page", "chrome"), win(3, "x1", "Other", "app")],
        );
        all
    }

    fn expanded(targets: &[&Entry]) -> Expansion {
        Expansion { expanded: targets.iter().map(|e| e.target.clone()).collect(), ..Default::default() }
    }

    fn live_with(title: &str, labels: &[&str]) -> Entry {
        let mut e = named(title, EntryKind::Live, "");
        e.windows = labels
            .iter()
            .enumerate()
            .map(|(i, l)| WindowHit { hwnd: i as i64 + 1, label: (*l).into(), ..Default::default() })
            .collect();
        e
    }

    #[test]
    fn blank_query_lists_entries_only() {
        let mut cur = live_with("a", &["Editor  ·  code", "Docs  ·  chrome"]);
        cur.current = true;
        let all = vec![cur, named("b", EntryKind::Live, "")];
        assert_eq!(rows(&all, "", None, &Expansion::default()), all);
    }

    #[test]
    fn expanded_entry_lists_all_its_windows() {
        let all = vec![live_with("a", &["one", "two", "three"]), named("b", EntryKind::Live, "")];
        let r = rows(&all, "", Some(2), &expanded(&[&all[0]]));
        assert_eq!(titles(&r), ["a", "one", "two", "three", "b"]);
        assert_eq!(r[1].target, Target::Window { hwnd: 1 });
        assert_eq!(r[1].kind, EntryKind::Window);
        assert_eq!(r[1].search, "one");
        assert_eq!(r.iter().map(|e| e.focused).collect::<Vec<_>>(), [false, false, true, false, false]);
    }

    #[test]
    fn closed_entries_never_expand() {
        let mut c = named("c", EntryKind::Closed, "");
        c.windows = vec![WindowHit { hwnd: 1, label: "w".into(), ..Default::default() }];
        let all = vec![c];
        assert_eq!(titles(&rows(&all, "", None, &expanded(&[&all[0]]))), ["c"]);
        assert!(!is_expanded(&all[0], "", &expanded(&[&all[0]])));
    }

    #[test]
    fn query_matching_only_through_a_window_auto_expands_with_matching_windows() {
        let all = vec![live_with("linch", &["linch  ·  Terminal", "elmo-software/salary #223  ·  Chrome"])];
        let r = rows(&all, "salary", None, &Expansion::default());
        assert_eq!(titles(&r), ["linch", "elmo-software/salary #223  ·  Chrome"]);
        assert_eq!(r[0].hit.as_ref().map(|h| h.hwnd), Some(2));
        assert_eq!(r[1].kind, EntryKind::Window);
    }

    #[test]
    fn auto_expansion_lists_only_windows_holding_the_missing_terms() {
        let all = vec![live_with("alpha", &["beta page", "other"])];
        let r = rows(&all, "alpha beta", None, &Expansion::default());
        assert_eq!(titles(&r), ["alpha", "beta page"]);
    }

    #[test]
    fn auto_expansion_with_terms_split_across_windows_lists_any_holding_window() {
        let all = vec![live_with("alpha", &["beta page", "gamma page", "other"])];
        let query = "alpha beta gamma";
        let r = rows(&all, query, None, &Expansion::default());
        assert_eq!(titles(&r), ["alpha", "beta page", "gamma page"]);
        assert!(is_expanded(&all[0], query, &Expansion::default()));
    }

    #[test]
    fn live_workspace_without_windows_offers_actions() {
        let all = vec![live_with("a", &[])];
        let r = rows(&all, "", None, &Expansion::default());
        assert_eq!(right_action(&r, 0, "", &Expansion::default(), &r), RightAction::Actions);
    }

    #[test]
    fn another_workspaces_terminal_has_no_menu() {
        let mut cur = live_with("cur", &["x"]);
        cur.current = true;
        let mut other = live_with("other", &["term", "page"]);
        other.terminal_hwnd = Some(1);
        let all = vec![cur, other];
        let view = expanded(&[&all[1]]);
        let r = rows(&all, "", None, &view);
        assert_eq!(titles(&r), ["cur", "other", "term", "page"]);
        assert_eq!(menu_for(&r, 2, &all), vec![]);
        assert_eq!(right_action(&r, 2, "", &view, &all), RightAction::Nothing);
        assert_eq!(menu_for(&r, 3, &all), vec![MenuItem::OpenInNewWorkspace, MenuItem::MoveToWorkspace]);
    }

    #[test]
    fn query_matching_by_name_stays_collapsed() {
        let all = vec![live_with("salary", &["salary #223  ·  Chrome"])];
        let r = rows(&all, "salary", None, &Expansion::default());
        assert_eq!(titles(&r), ["salary"]);
        assert!(!auto_expanded(&all[0], "salary"));
        assert!(!auto_expanded(&all[0], ""));
    }

    #[test]
    fn collapsed_overrides_auto_expansion() {
        let all = vec![live_with("linch", &["salary #223  ·  Chrome"])];
        let view = Expansion { collapsed: [all[0].target.clone()].into(), ..Default::default() };
        let r = rows(&all, "salary", None, &view);
        assert_eq!(titles(&r), ["linch"]);
        assert_eq!(r[0].hit.as_ref().map(|h| h.hwnd), Some(1));
    }

    #[test]
    fn expanded_row_only_lists_all_windows_even_when_query_auto_expands() {
        let all = vec![live_with("linch", &["salary #223", "other"])];
        let r = rows(&all, "salary", None, &expanded(&[&all[0]]));
        assert_eq!(titles(&r), ["linch", "salary #223", "other"]);
    }

    #[test]
    fn right_action_per_row() {
        let mut own = live_with("own", &["t"]);
        own.terminal_hwnd = Some(1);
        own.current = true;
        let mut closed = named("c", EntryKind::Closed, "");
        closed.windows = vec![WindowHit { hwnd: 9, label: "w".into(), ..Default::default() }];
        let mut unm = named("u", EntryKind::Unmanaged, "");
        unm.windows = vec![WindowHit { hwnd: 5, label: "x".into(), ..Default::default() }];
        let bare = named("bare", EntryKind::Unmanaged, "");
        let mut live = live_with("live", &["w"]);
        live.windows[0].hwnd = 7;
        let all = vec![own, live, closed, unm, bare];
        let collapsed = Expansion::default();
        let r = rows(&all, "", None, &collapsed);
        let acts = |r: &[Entry], v: &Expansion| -> Vec<RightAction> {
            (0..r.len()).map(|i| right_action(r, i, "", v, &all)).collect()
        };
        use RightAction::*;
        assert_eq!(acts(&r, &collapsed), [Expand, Expand, Actions, Expand, Nothing]);

        let view = expanded(&[&all[0], &all[1], &all[3]]);
        let r = rows(&all, "", None, &view);
        // own, own terminal, live, live window, closed, unmanaged, its window, bare
        assert_eq!(titles(&r), ["own", "t", "live", "w", "c", "u", "x", "bare"]);
        assert_eq!(acts(&r, &view), [Actions, Nothing, Actions, Actions, Actions, Nothing, Actions, Nothing]);
    }

    #[test]
    fn collapses_itself_or_parent() {
        let all = vec![live_with("a", &["one", "two"]), live_with("b", &["x"])];
        let view = expanded(&[&all[0]]);
        let r = rows(&all, "", None, &view);
        assert_eq!(titles(&r), ["a", "one", "two", "b"]);
        assert_eq!(collapses(&r, 0, "", &view), Some(0));
        assert_eq!(collapses(&r, 1, "", &view), Some(0));
        assert_eq!(collapses(&r, 2, "", &view), Some(0));
        assert_eq!(collapses(&r, 3, "", &view), None);
        assert_eq!(collapses(&r, 9, "", &view), None);
    }

    #[test]
    fn parent_of_window_rows() {
        let all = vec![live_with("a", &["one", "two"]), live_with("b", &["x"])];
        let r = rows(&all, "", None, &expanded(&[&all[0]]));
        assert_eq!(parent_of(&r, 0), None);
        assert_eq!(parent_of(&r, 1), Some(0));
        assert_eq!(parent_of(&r, 2), Some(0));
        assert_eq!(parent_of(&r, 3), None);
        assert_eq!(parent_of(&r, 9), None);
    }

    #[test]
    fn mark_previous_marks_desktop_or_live_workspace_not_closed() {
        let (s, d) = sample();
        let prev = |guid: &str| -> Vec<String> {
            let mut all = entries(&s, &d);
            mark_previous(&mut all, &s, guid);
            all.iter().filter(|e| e.previous).map(|e| e.title.clone()).collect()
        };
        assert_eq!(prev("g-a"), ["a"]);
        assert_eq!(prev("x1"), ["Docs"]);
        assert!(prev("g-c").is_empty());
        assert!(prev("nope").is_empty());
    }

    #[test]
    fn initial_selection_prefers_previous_then_current_then_zero() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "g-a");
        add_windows(&mut all, &s, &[win(1, "g-a", "Editor", "code")]);
        let r = rows(&all, "", None, &Expansion::default());
        let cur = r.iter().position(|e| e.current && e.kind != EntryKind::Window).unwrap();
        assert_eq!(initial_selection(&r, "  "), cur);

        mark_previous(&mut all, &s, "x1");
        let r = rows(&all, "", None, &Expansion::default());
        let prev = r.iter().position(|e| e.previous).unwrap();
        assert_ne!(prev, cur);
        assert_eq!(initial_selection(&r, ""), prev);
        assert_eq!(initial_selection(&r, "  "), prev);
        assert_eq!(initial_selection(&r, "a"), 0);

        let mut none = r.clone();
        none.iter_mut().for_each(|e| e.current = false);
        none.iter_mut().for_each(|e| e.previous = false);
        assert_eq!(initial_selection(&none, ""), 0);
    }

    #[test]
    fn initial_selection_is_zero_with_query() {
        let r = rows(&with_windows(), "a", None, &Expansion::default());
        assert_eq!(initial_selection(&r, "a"), 0);
        assert_eq!(initial_selection(&[], ""), 0);
    }

    #[test]
    fn menu_for_each_row_kind() {
        let mut all = with_windows();
        all[2].terminal_hwnd = Some(1);
        let r = rows(&all, "", None, &expanded(&[&all[2]]));
        let kinds: Vec<Vec<MenuItem>> = (0..r.len()).map(|i| menu_for(&r, i, &all)).collect();
        use MenuItem::*;
        // Desktop 4, Docs, a, own terminal window, other window, b, c
        assert_eq!(
            kinds,
            [
                vec![],
                vec![],
                vec![Rename, Close],
                vec![],
                vec![OpenInNewWorkspace, MoveToWorkspace],
                vec![Rename, Close],
                vec![Rename]
            ]
        );
        assert_eq!(menu_for(&r, 99, &all), vec![]);
        assert_eq!(OpenInNewWorkspace.label(), "Open in new workspace");
    }

    #[test]
    fn a_workspace_terminal_under_another_desktops_row_has_no_menu() {
        let mut ws = live_with("ws", &["term"]);
        ws.terminal_hwnd = Some(9);
        let mut desktop = named("d", EntryKind::Unmanaged, "");
        desktop.windows = vec![WindowHit { hwnd: 9, label: "term  ·  wt".into(), ..Default::default() }];
        let all = vec![desktop, ws];
        let r = rows(&all, "", None, &expanded(&[&all[0]]));
        let at = r.iter().position(|e| e.kind == EntryKind::Window).unwrap();
        assert_eq!(menu_for(&r, at, &all), vec![]);
        assert_eq!(right_action(&r, at, "", &expanded(&[&all[0]]), &all), RightAction::Nothing);
    }

    #[test]
    fn window_menu_offers_move_to_workspace() {
        let mut own = live_with("own", &["term", "page"]);
        own.terminal_hwnd = Some(1);
        let all = vec![own];
        let r = rows(&all, "", None, &expanded(&[&all[0]]));
        assert_eq!(titles(&r), ["own", "term", "page"]);
        assert_eq!(menu_for(&r, 1, &all), vec![]);
        assert_eq!(menu_for(&r, 2, &all), vec![MenuItem::OpenInNewWorkspace, MenuItem::MoveToWorkspace]);
        assert_eq!(MenuItem::MoveToWorkspace.label(), "Move to workspace");
        assert!(MenuItem::MoveToWorkspace.cascades());
        assert!(![MenuItem::OpenInNewWorkspace, MenuItem::Rename, MenuItem::Close].iter().any(|i| i.cascades()));
    }

    #[test]
    fn pick_rows_lists_other_live_workspaces_only() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        add_windows(&mut all, &s, &[win(1, "g-b", "Huddle", "slack"), win(2, "x1", "Huddle notes", "app")]);
        let own = Target::Workspace { id: "id-a".into() };
        let r = pick_rows(&all, "", Some(&own));
        assert_eq!(titles(&r), ["b"]);
        // Matched only through a window: listed bare, without the hit or windows.
        let r = pick_rows(&all, "huddle", Some(&own));
        assert_eq!(titles(&r), ["b"]);
        assert!(r.iter().all(|e| e.kind == EntryKind::Live && e.hit.is_none() && e.windows.is_empty()));
    }

    #[test]
    fn pick_rows_ranks_by_query() {
        let all = vec![
            named("linch", EntryKind::Live, "salary"),
            named("my-salary", EntryKind::Live, ""),
            named("salary", EntryKind::Live, ""),
            named("salary", EntryKind::Closed, ""),
        ];
        assert_eq!(titles(&pick_rows(&all, "sal", None)), ["salary", "my-salary", "linch"]);
    }

    #[test]
    fn entries_mark_the_first_desktop() {
        let state = State::default();
        let desktops = vec![desk("g0", ""), desk("g1", "Docs")];
        let e = entries(&state, &desktops);
        assert!(e.iter().find(|e| e.title == "Desktop 1").unwrap().first_desktop);
        assert!(!e.iter().find(|e| e.title == "Docs").unwrap().first_desktop);
    }

    #[test]
    fn pick_rows_puts_first_desktop_first() {
        let state = State { workspaces: vec![ws("a", "Alpha", Status::Live, 1)], ..State::default() };
        let desktops = vec![desk("g0", ""), desk("g-a", "a"), desk("g2", "Docs")];
        let all = entries(&state, &desktops);
        assert_eq!(titles(&pick_rows(&all, "", None)), ["Desktop 1", "a"]);
        // Query matching only the desktop row.
        assert_eq!(titles(&pick_rows(&all, "1", None)), ["Desktop 1"]);
        assert_eq!(titles(&pick_rows(&all, "desk", None)), ["Desktop 1"]);
        // A named first desktop keeps its name and its place.
        let named = vec![desk("g0", "Main"), desk("g-a", "a")];
        let all = entries(&state, &named);
        assert_eq!(titles(&pick_rows(&all, "", None)), ["Main", "a"]);
    }

    #[test]
    fn pick_rows_ranks_first_desktop_with_the_workspaces_for_a_query() {
        let state = State { workspaces: vec![ws("salary", "P", Status::Live, 1)], ..State::default() };
        let desktops = vec![desk("g0", ""), desk("g-salary", "salary")];
        let mut all = entries(&state, &desktops);
        add_windows(&mut all, &state, &[win(1, "g0", "Salary sheet", "excel")]);
        // Letters in "Desktop 1" and a Desktop 1 window title do not beat a name prefix.
        assert_eq!(titles(&pick_rows(&all, "s", None)), ["salary", "Desktop 1"]);
        assert_eq!(titles(&pick_rows(&all, "sal", None)), ["salary", "Desktop 1"]);
        assert_eq!(titles(&pick_rows(&all, "", None)), ["Desktop 1", "salary"]);
        assert_eq!(titles(&pick_rows(&all, "desk", None)), ["Desktop 1"]);
        assert_eq!(titles(&pick_rows(&all, "1", None)), ["Desktop 1"]);
    }

    #[test]
    fn pick_rows_from_a_plain_desktop_lists_all_live() {
        let (s, d) = sample();
        let all = entries(&s, &d);
        assert_eq!(titles(&pick_rows(&all, "", None)), ["a", "b"]);
    }

    #[test]
    fn live_workspace_menu_is_rename_and_close() {
        let r = [named("a", EntryKind::Live, "")];
        assert_eq!(menu_for(&r, 0, &r), vec![MenuItem::Rename, MenuItem::Close]);
        assert_eq!(MenuItem::Close.label(), "Close");
    }

    #[test]
    fn closed_workspace_menu_is_rename_only() {
        let r = [named("a", EntryKind::Closed, "")];
        assert_eq!(menu_for(&r, 0, &r), vec![MenuItem::Rename]);
    }

    #[test]
    fn window_rows_never_start_a_group() {
        let all = with_windows();
        let r = rows(&all, "", None, &expanded(&[&all[2]]));
        let starts: Vec<bool> = (0..r.len()).map(|i| starts_group(&r, i, false)).collect();
        assert_eq!(starts, [true, false, true, false, false, false, true]);
    }

    #[test]
    fn window_parts_cases() {
        let p = |t, e| window_parts(t, e);
        assert_eq!(
            p("Fix login · Pull Request #242 · org/salary - Google Chrome", "chrome"),
            ("Fix login · Pull Request #242 · org/salary".into(), "Chrome".into())
        );
        assert_eq!(p("linch", "WindowsTerminal"), ("linch".into(), "Terminal".into()));
        assert_eq!(p("a - Visual Studio Code", "Code"), ("a".into(), "VS Code".into()));
        assert_eq!(p("x - Notepad", "notepad"), ("x - Notepad".into(), "notepad".into()));
    }

    #[test]
    fn short_path_cases() {
        assert_eq!(short_path("/home/haoran/haoran/linch"), "~/haoran/linch");
        assert_eq!(short_path("/home/haoran"), "~");
        assert_eq!(short_path("/mnt/c/x"), "/mnt/c/x");
        assert_eq!(short_path(r"C:\Users\haoran.un"), "~");
        assert_eq!(short_path(r"C:\Users\haoran.un\src\x"), r"~\src\x");
        assert_eq!(short_path(r"D:\work"), r"D:\work");
    }

    #[test]
    fn tag_cases() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        mark_current(&mut all, &s, "g-a");
        let by = |t: &str| all.iter().find(|e| e.title == t).unwrap().clone();
        assert_eq!(tag(&by("a")).as_deref(), Some("Current"));
        let mut pr = by("b");
        pr.pr = Some(242);
        assert_eq!(tag(&pr).as_deref(), Some("PR #242"));
        pr.pr = None;
        assert_eq!(tag(&pr), None);
        let closed = Entry { kind: EntryKind::Closed, ..by("b") };
        assert_eq!(tag(&closed).as_deref(), Some("Restore"));
        let desk = all.iter().find(|e| e.kind == EntryKind::Unmanaged).unwrap();
        assert_eq!(tag(desk), None);
    }

    #[test]
    fn add_windows_fills_title_and_app() {
        let (s, d) = sample();
        let mut all = entries(&s, &d);
        let w = vec![win(1, "g-a", "Fix - Google Chrome", "chrome")];
        add_windows(&mut all, &s, &w);
        let a = all.iter().find(|e| e.title == "a").unwrap();
        assert_eq!(a.windows[0].title, "Fix");
        assert_eq!(a.windows[0].app, "Chrome");
        assert_eq!(a.windows[0].label, "Fix - Google Chrome  ·  chrome");
    }

    #[test]
    fn workspace_entry_sets_pr_and_path() {
        let (s, d) = sample();
        let a = entries(&s, &d).into_iter().find(|e| e.title == "a").unwrap();
        assert_eq!(a.pr, Some(223));
        assert_eq!(a.path, "~/a");
    }

    #[test]
    fn toast_info_for_workspace_desktop() {
        let mut w = ws("x", "p", Status::Live, 1);
        w.color = Some("teal".into());
        let s = State { version: 1, workspaces: vec![w], ..State::default() };
        let teal = crate::colour::by_name("teal").unwrap().dark;
        assert_eq!(toast_info(&s, "g-x"), (Some(teal), Some("~/x".to_string())));
    }

    #[test]
    fn toast_info_for_plain_desktop() {
        let s = State { version: 1, workspaces: vec![ws("x", "p", Status::Live, 1)], ..State::default() };
        assert_eq!(toast_info(&s, "other"), (None, None));
    }

    #[test]
    fn toast_info_ignores_closed_workspaces() {
        let mut w = ws("x", "p", Status::Closed, 1);
        w.color = Some("teal".into());
        let s = State { version: 1, workspaces: vec![w], ..State::default() };
        assert_eq!(toast_info(&s, "g-x"), (None, None));
    }

    #[test]
    fn tab_target_toggles_previous_and_current() {
        let mut r = vec![named("a", EntryKind::Live, ""), named("b", EntryKind::Live, ""), named("c", EntryKind::Unmanaged, "")];
        r[0].current = true;
        r[2].previous = true;
        assert_eq!(tab_target(&r, Some(2)), Some(0));
        assert_eq!(tab_target(&r, Some(0)), Some(2));
    }

    #[test]
    fn tab_target_from_another_row() {
        let mut r = vec![named("a", EntryKind::Live, ""), named("w", EntryKind::Window, ""), named("b", EntryKind::Live, "")];
        r[0].current = true;
        r[2].previous = true;
        assert_eq!(tab_target(&r, Some(1)), Some(2));
        assert_eq!(tab_target(&r, None), Some(2));
        r[1].previous = true; // a window row never counts
        r[2].previous = false;
        assert_eq!(tab_target(&r, Some(0)), Some(0));
    }

    #[test]
    fn tab_target_without_previous() {
        let mut r = vec![named("a", EntryKind::Live, ""), named("b", EntryKind::Live, "")];
        r[1].current = true;
        assert_eq!(tab_target(&r, Some(0)), Some(1));
        assert_eq!(tab_target(&r, Some(1)), Some(1));
        r[1].current = false;
        assert_eq!(tab_target(&r, Some(0)), None);
    }

    #[test]
    fn tab_target_when_filtered() {
        let mut r = vec![named("a", EntryKind::Live, "")];
        r[0].previous = true; // current filtered out
        assert_eq!(tab_target(&r, Some(0)), Some(0));
        assert_eq!(tab_target(&[], None), None);
    }
}
