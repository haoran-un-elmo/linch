//! Renders workspace state as the tree printed by `linch list`.
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};

use crate::colour;
use crate::state::{State, Status, Workspace};

const GAP: &str = "    ";

fn pr_cell(w: &Workspace) -> String {
    match w.git.as_ref().and_then(|g| g.pr_number) {
        Some(n) => format!("PR #{n}"),
        None => String::new(),
    }
}

fn colour_cell(w: &Workspace) -> String {
    colour::of(w).map(|c| c.name.to_string()).unwrap_or_default()
}

fn windows_cell(w: &Workspace) -> String {
    if w.chrome_hwnd.is_some() { "terminal + chrome".into() } else { "terminal".into() }
}

fn sorted_recent_first(mut v: Vec<&Workspace>) -> Vec<&Workspace> {
    v.sort_by(|a, b| b.last_active.cmp(&a.last_active));
    v
}

/// Live workspaces grouped by project (most recently active group first),
/// then closed workspaces (name, colour name, PR); columns (label, colour
/// name, PR, windows) are padded to the widest entry in their section.
pub fn render(state: &State) -> String {
    let live: Vec<&Workspace> = state.workspaces.iter().filter(|w| w.status == Status::Live).collect();
    let closed = sorted_recent_first(
        state.workspaces.iter().filter(|w| w.status == Status::Closed).collect(),
    );
    if live.is_empty() && closed.is_empty() {
        return "No workspaces yet. Run linch attach in a terminal.\n".into();
    }

    let mut groups: BTreeMap<&str, Vec<&Workspace>> = BTreeMap::new();
    for w in &live {
        groups.entry(w.project.as_str()).or_default().push(w);
    }
    let mut groups: Vec<(&str, Vec<&Workspace>)> = groups
        .into_iter()
        .map(|(p, v)| (p, sorted_recent_first(v)))
        .collect();
    let newest = |g: &(&str, Vec<&Workspace>)| -> DateTime<Utc> { g.1[0].last_active };
    groups.sort_by(|a, b| newest(b).cmp(&newest(a)));

    let label = |w: &Workspace| w.session_name.clone().unwrap_or_else(|| "-".into());
    let label_w = live.iter().map(|w| label(w).chars().count()).max().unwrap_or(0);
    // No column at all until some workspace has a colour.
    let colour_w = live.iter().map(|w| colour_cell(w).chars().count()).max().unwrap_or(0);
    let pr_w = live.iter().map(|w| pr_cell(w).chars().count()).max().unwrap_or(0);
    let win_w = live.iter().map(|w| windows_cell(w).chars().count()).max().unwrap_or(0);

    let mut out = String::new();
    for (project, entries) in &groups {
        let header_cwd = &entries[0].cwd;
        out.push_str(&format!("{project}  ({header_cwd})\n"));
        for w in entries {
            let mut line = format!("  {:<label_w$}{GAP}", label(w));
            if colour_w > 0 {
                line.push_str(&format!("{:<colour_w$}{GAP}", colour_cell(w)));
            }
            line.push_str(&format!("{:<pr_w$}{GAP}{:<win_w$}", pr_cell(w), windows_cell(w)));
            if &w.cwd != header_cwd {
                line.push_str(&format!("{GAP}{}", w.cwd));
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }

    if !closed.is_empty() {
        out.push_str("closed\n");
        let name_w = closed.iter().map(|w| w.name.chars().count()).max().unwrap_or(0);
        let colour_w = closed.iter().map(|w| colour_cell(w).chars().count()).max().unwrap_or(0);
        for w in closed {
            let mut line = format!("  {:<name_w$}{GAP}", w.name);
            if colour_w > 0 {
                line.push_str(&format!("{:<colour_w$}{GAP}", colour_cell(w)));
            }
            line.push_str(&pr_cell(w));
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::GitInfo;

    fn ws(name: &str, project: &str, session: Option<&str>, status: Status, mins: i64) -> Workspace {
        Workspace {
            id: name.into(),
            name: name.into(),
            name_source: Default::default(),
            project: project.into(),
            session_name: session.map(Into::into),
            status,
            desktop_guid: None,
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: format!("/home/haoran/code/{project}"),
            git: None,
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: vec![],
            tags: vec![],
            last_active: DateTime::<Utc>::from_timestamp(1_800_000_000 + mins * 60, 0).unwrap(),
            closed_at: None,
            color: None,
        }
    }

    fn with_pr(mut w: Workspace, n: u32) -> Workspace {
        w.git = Some(GitInfo { pr_number: Some(n), ..Default::default() });
        w
    }

    fn spec_state() -> State {
        let mut chrome = ws("xyz: project-9x", "xyz", Some("project-9x"), Status::Live, 10);
        chrome.chrome_hwnd = Some(7);
        chrome.color = Some("teal".into());
        let mut w2 = ws("project2: workspace-2", "project2", Some("workspace-2"), Status::Live, 5);
        w2.chrome_hwnd = Some(8);
        w2.color = Some("red".into());
        let mut old = ws("oldproj: fix-login", "oldproj", Some("fix-login"), Status::Closed, 1);
        old.color = Some("navy".into());
        State {
            version: 1,
            workspaces: vec![
                with_pr(chrome, 223),
                ws("project2: workspace-1", "project2", Some("workspace-1"), Status::Live, 4),
                w2,
                with_pr(old, 198),
                ws("oldproj: spike", "oldproj", Some("spike"), Status::Closed, 0),
            ],
            ..State::default()
        }
    }

    // The spec example is hand-aligned off by one column; this is the same
    // layout with consistent padding (label, colour, PR and windows columns, 4-space gaps;
    // closed rows: name, colour, PR).
    #[test]
    fn render_matches_spec_example() {
        let expected = "\
xyz  (/home/haoran/code/xyz)
  project-9x     teal    PR #223    terminal + chrome
project2  (/home/haoran/code/project2)
  workspace-2    red                terminal + chrome
  workspace-1                       terminal
closed
  oldproj: fix-login    navy    PR #198
  oldproj: spike
";
        assert_eq!(render(&spec_state()), expected);
    }

    #[test]
    fn render_empty_state() {
        assert_eq!(render(&State::default()), "No workspaces yet. Run linch attach in a terminal.\n");
    }

    #[test]
    fn render_omits_closed_header_when_none() {
        let s = State {
            version: 1,
            workspaces: vec![ws("a: b", "a", Some("b"), Status::Live, 1)],
            ..State::default()
        };
        let out = render(&s);
        assert!(!out.contains("closed"));
        assert_eq!(out, "a  (/home/haoran/code/a)\n  b        terminal\n");
    }

    #[test]
    fn render_shows_differing_worktree_path() {
        let newest = ws("a: main", "a", Some("main"), Status::Live, 2);
        let mut wt = ws("a: feat", "a", None, Status::Live, 1);
        wt.cwd = "/home/haoran/code/a.worktrees/feat".into();
        let s = State { version: 1, workspaces: vec![wt, newest], ..State::default() };
        let out = render(&s);
        assert_eq!(
            out,
            "a  (/home/haoran/code/a)\n  main        terminal\n  -           terminal    /home/haoran/code/a.worktrees/feat\n"
        );
        assert!(out.lines().all(|l| l == l.trim_end()));
    }
}
