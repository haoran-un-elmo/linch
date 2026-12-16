//! Recognises GitHub PR and Jira pages (and falls back to a trimmed title) from
//! window titles, and maps a PR back to a local checkout. Pure: no I/O.
use crate::state::State;

/// What a window title says about the window.
#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub name: String,
    pub project: String,
    pub url: Option<String>,
    /// Lowercase `org/repo`; GitHub only.
    pub repo: Option<String>,
}

const CHROME_SUFFIX: &str = " - Google Chrome";
const NAME_MAX_CHARS: usize = 40;

/// Classifies a window. GitHub PR and Jira rules apply to Chrome windows only;
/// anything else gets the title minus its trailing ` - <app>` part (for
/// Chrome, ` - Google Chrome`), cut to 40 chars.
pub fn detect(title: &str, app: &str, is_chrome: bool) -> Detected {
    let title = if is_chrome { title.strip_suffix(CHROME_SUFFIX).unwrap_or(title) } else { title };
    if is_chrome {
        if let Some(d) = github_pr(title).or_else(|| jira_issue(title)) {
            return d;
        }
    }
    // Chrome's own suffix is already gone; elsewhere the last ` - ` part is the app name.
    let base = if is_chrome { title } else { title.rsplit_once(" - ").map_or(title, |(head, _)| head) }.trim();
    let name: String = base.chars().take(NAME_MAX_CHARS).collect();
    let name = if !name.is_empty() {
        name
    } else if !app.is_empty() {
        app.to_string()
    } else {
        "workspace".to_string()
    };
    Detected { project: name.clone(), name, url: None, repo: None }
}

/// `... · Pull Request #<n> · <org>/<repo>`
fn github_pr(title: &str) -> Option<Detected> {
    let mut parts = title.rsplit(" · ");
    let repo_path = parts.next()?.trim();
    let pr = parts.next()?.trim();
    let n = pr.rsplit_once("Pull Request #")?.1;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (org, repo) = repo_path.split_once('/')?;
    if org.is_empty() || repo.is_empty() || repo.contains('/') || repo_path.contains(char::is_whitespace) {
        return None;
    }
    Some(Detected {
        name: format!("{repo} #{n}"),
        project: repo.to_string(),
        url: Some(format!("https://github.com/{org}/{repo}/pull/{n}")),
        repo: Some(repo_path.to_lowercase()),
    })
}

/// A Jira issue page: title ends ` - Jira` and holds a key like `LAB-1082`.
fn jira_issue(title: &str) -> Option<Detected> {
    let head = title.strip_suffix(" - Jira")?;
    let key = find_issue_key(head)?;
    Some(Detected { name: key.to_string(), project: key.to_string(), url: None, repo: None })
}

/// First `[A-Z][A-Z0-9]+-[0-9]+` not preceded by an uppercase letter or digit.
fn find_issue_key(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let upper_digit = |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit();
    for start in 0..b.len() {
        if !b[start].is_ascii_uppercase() || (start > 0 && upper_digit(b[start - 1])) {
            continue;
        }
        let mut i = start + 1;
        while i < b.len() && upper_digit(b[i]) {
            i += 1;
        }
        if i - start < 2 || i >= b.len() || b[i] != b'-' {
            continue;
        }
        let digits_start = i + 1;
        let mut end = digits_start;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        if end > digits_start {
            return Some(&s[start..end]);
        }
    }
    None
}

/// `org/repo` (lowercase) for a GitHub remote URL, else `None`.
pub fn repo_of_remote(remote: &str) -> Option<String> {
    let r = remote.trim();
    let path = r
        .strip_prefix("git@github.com:")
        .or_else(|| r.strip_prefix("https://github.com/"))
        .or_else(|| r.get(..19).filter(|p| p.eq_ignore_ascii_case("https://github.com/")).map(|_| &r[19..]))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (org, repo) = path.split_once('/')?;
    if org.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some(path.to_lowercase())
}

/// Working directory of the local checkout for a PR: the most recently active
/// workspace (any status) that already has the PR, else the most recent one on
/// the repo. Workspaces whose cwd is `~` or empty are not checkouts and are skipped.
pub fn pick_cwd(state: &State, repo: &str, pr_url: &str) -> Option<String> {
    let newest = |f: &dyn Fn(&crate::state::Workspace) -> bool| {
        state
            .workspaces
            .iter()
            .filter(|w| !matches!(w.cwd.trim(), "" | "~") && f(w))
            .max_by_key(|w| w.last_active)
            .map(|w| w.cwd.clone())
    };
    newest(&|w| {
        w.git.as_ref().and_then(|g| g.pr_url.as_deref()) == Some(pr_url) || w.urls.iter().any(|u| u == pr_url)
    })
    .or_else(|| {
        newest(&|w| {
            w.git.as_ref().and_then(|g| g.remote.as_deref()).and_then(repo_of_remote).as_deref() == Some(repo)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{GitInfo, Status, Workspace};
    use chrono::{Duration, Utc};

    const PR_TITLE: &str = "feat(api): say on GET /internal-salaries when ELMO Payroll sent no pay rates (LAB-1082) by andreipanaligan-elmo · Pull Request #242 · elmo-software/salary - Google Chrome";

    #[test]
    fn github_pr() {
        let d = detect(PR_TITLE, "chrome", true);
        assert_eq!(d.name, "salary #242");
        assert_eq!(d.project, "salary");
        assert_eq!(d.url.as_deref(), Some("https://github.com/elmo-software/salary/pull/242"));
        assert_eq!(d.repo.as_deref(), Some("elmo-software/salary"));
    }

    #[test]
    fn github_needs_chrome() {
        let d = detect(PR_TITLE, "WindowsTerminal", false);
        assert_eq!(d.url, None);
        assert_eq!(d.repo, None);
        assert_eq!(d.name.chars().count(), 40);
    }

    #[test]
    fn jira_issue() {
        let d = detect("[LAB-1082] Fix login - Jira - Google Chrome", "chrome", true);
        assert_eq!(d.name, "LAB-1082");
        assert_eq!(d.project, "LAB-1082");
        assert_eq!(d.url, None);
    }

    #[test]
    fn other_window() {
        let d = detect("New chat - Claude - Google Chrome", "chrome", true);
        assert_eq!(d.name, "New chat - Claude");
        let d = detect("linch - Windows Terminal", "WindowsTerminal", false);
        assert_eq!(d.name, "linch");
        assert_eq!(d.project, "linch");
        let long = "x".repeat(60);
        assert_eq!(detect(&long, "app", false).name, "x".repeat(40));
        let multi = "é".repeat(60);
        assert_eq!(detect(&multi, "app", false).name, "é".repeat(40));
        assert_eq!(detect("", "Notepad", false).name, "Notepad");
        assert_eq!(detect("", "", false).name, "workspace");
    }

    #[test]
    fn remote_forms() {
        for r in [
            "git@github.com:elmo-software/salary.git",
            "https://github.com/elmo-software/salary",
            "https://github.com/elmo-software/salary.git",
            "https://github.com/elmo-software/salary/",
            "https://GitHub.com/Elmo-Software/Salary.git",
        ] {
            assert_eq!(repo_of_remote(r).as_deref(), Some("elmo-software/salary"), "{r}");
        }
        assert_eq!(repo_of_remote("git@gitlab.com:a/b.git"), None);
    }

    fn ws(cwd: &str, remote: &str, pr_url: Option<&str>, urls: &[&str], mins: i64, status: Status) -> Workspace {
        Workspace {
            id: cwd.into(),
            name: cwd.into(),
            name_source: Default::default(),
            project: cwd.into(),
            session_name: None,
            status,
            desktop_guid: None,
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: cwd.into(),
            git: Some(GitInfo {
                remote: Some(remote.into()),
                branch: None,
                pr_number: None,
                pr_url: pr_url.map(String::from),
            }),
            claude_session_id: None,
            wt_session: None,
            terminal_hwnd: None,
            chrome_hwnd: None,
            urls: urls.iter().map(|s| s.to_string()).collect(),
            tags: vec![],
            last_active: Utc::now() - Duration::minutes(mins),
            closed_at: None,
            color: None,
        }
    }

    #[test]
    fn pick_cwd_prefers_exact_pr_then_recent_remote() {
        let pr = "https://github.com/o/r/pull/1";
        let remote = "git@github.com:o/r.git";
        let mut st = State::default();
        st.workspaces = vec![
            ws("/recent", remote, None, &[], 1, Status::Live),
            ws("/exact", remote, Some(pr), &[], 50, Status::Closed),
            ws("/viaurl", remote, None, &[pr], 20, Status::Closed),
            ws("/other", "git@github.com:x/y.git", None, &[], 0, Status::Live),
        ];
        assert_eq!(pick_cwd(&st, "o/r", pr).as_deref(), Some("/viaurl"));
        let pr2 = "https://github.com/o/r/pull/2";
        assert_eq!(pick_cwd(&st, "o/r", pr2).as_deref(), Some("/recent"));
        assert_eq!(pick_cwd(&st, "q/z", pr2), None);
    }

    #[test]
    fn pick_cwd_skips_home_and_empty_cwd() {
        let pr = "https://github.com/o/r/pull/1";
        let remote = "git@github.com:o/r.git";
        let mut st = State::default();
        st.workspaces = vec![
            ws("~", remote, None, &[pr], 1, Status::Live),
            ws("", remote, Some(pr), &[], 2, Status::Live),
            ws("/checkout", remote, None, &[], 50, Status::Closed),
        ];
        assert_eq!(pick_cwd(&st, "o/r", pr).as_deref(), Some("/checkout"));
        st.workspaces.pop();
        assert_eq!(pick_cwd(&st, "o/r", pr), None);
    }
}
