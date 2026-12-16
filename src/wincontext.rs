//! Context for an attach from a native Windows shell (Claude Code on Windows):
//! git and PR info, the Claude session file, and the Windows Terminal environment.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};

use crate::state::{GitInfo, Shell};
use crate::workspace::AttachRequest;

/// Git and GitHub CLI access, injectable for tests.
pub trait Git {
    /// Trimmed stdout of `git <args>` run in `cwd`; `None` on failure.
    fn run(&self, cwd: &Path, args: &[&str]) -> Option<String>;
    /// Number and URL of the current branch's PR (`gh pr view`); `None` when `gh` is missing or fails.
    fn pr(&self, cwd: &Path) -> Option<(u32, String)>;
}

/// `git.exe` and `gh.exe` from the PATH, without console windows.
pub struct RealGit;

const PR_TIMEOUT: Duration = Duration::from_secs(3);

fn command(program: &str, cwd: &Path) -> Command {
    let mut c = Command::new(program);
    c.current_dir(cwd).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

impl Git for RealGit {
    fn run(&self, cwd: &Path, args: &[&str]) -> Option<String> {
        let out = command("git", cwd).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn pr(&self, cwd: &Path) -> Option<(u32, String)> {
        let mut child = command("gh", cwd)
            .args(["pr", "view", "--json", "number,url"])
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let start = Instant::now();
        loop {
            match child.try_wait().ok()? {
                Some(status) if status.success() => break,
                Some(_) => return None,
                None if start.elapsed() > PR_TIMEOUT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let out = child.wait_with_output().ok()?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        let number = u32::try_from(v.get("number")?.as_u64()?).ok()?;
        Some((number, v.get("url")?.as_str()?.to_string()))
    }
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

fn dir_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The repo's directory name (also from worktrees and subfolders), else `cwd`'s; `cwd` itself
/// at a drive root.
pub fn project_name(cwd: &Path, git: &dyn Git) -> String {
    let common = nonempty(git.run(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    match common.as_deref().and_then(|c| Path::new(c).parent()) {
        Some(repo) if !dir_name(repo).is_empty() => dir_name(repo),
        _ => Some(dir_name(cwd)).filter(|n| !n.is_empty()).unwrap_or_else(|| cwd.to_string_lossy().into_owned()),
    }
}

/// Remote, branch and PR of `cwd`'s repo; `None` when none was found.
pub fn git_info(cwd: &Path, git: &dyn Git) -> Option<GitInfo> {
    let remote = nonempty(git.run(cwd, &["remote", "get-url", "origin"]));
    let branch = nonempty(git.run(cwd, &["branch", "--show-current"]));
    let pr = branch.as_ref().and_then(|_| git.pr(cwd));
    if remote.is_none() && branch.is_none() {
        return None;
    }
    Some(GitInfo {
        remote,
        branch,
        pr_number: pr.as_ref().map(|p| p.0),
        pr_url: pr.map(|p| p.1),
    })
}

/// What the Claude session file says about a session.
#[derive(Debug, PartialEq, Eq)]
pub struct ClaudeSession {
    pub interactive: bool,
    pub name: String,
}

/// Reads `<claude_dir>/sessions/<pid>.json` of the Claude process running the hook. Interactive
/// only when that file exists with `kind == "interactive"`, whatever its `sessionId` (it
/// differs after `/clear`); no pid or no file is not interactive. `name` is taken only when the
/// file's `sessionId` is `id`.
pub fn claude_session(claude_dir: &Path, pid: Option<u32>, id: &str) -> ClaudeSession {
    let none = ClaudeSession { interactive: false, name: String::new() };
    let Some(pid) = pid else { return none };
    let Ok(text) = std::fs::read_to_string(claude_dir.join("sessions").join(format!("{pid}.json")))
    else {
        return none;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return none };
    let str_of = |k: &str| v.get(k).and_then(|x| x.as_str());
    ClaudeSession {
        interactive: str_of("kind") == Some("interactive"),
        name: if str_of("sessionId") == Some(id) {
            str_of("name").unwrap_or_default().to_string()
        } else {
            String::new()
        },
    }
}

/// Session name: the hook's title, else the session file's name, else the linked worktree's
/// directory name, else the branch, else the first 8 characters of the session id.
pub fn resolve_name(
    id: &str,
    title: Option<&str>,
    file_name: &str,
    cwd: &Path,
    git: &dyn Git,
) -> String {
    if let Some(t) = title.filter(|t| !t.is_empty()) {
        return t.to_string();
    }
    if !file_name.is_empty() {
        return file_name.to_string();
    }
    let rev = |flag: &str| nonempty(git.run(cwd, &["rev-parse", "--path-format=absolute", flag]));
    if rev("--git-dir") != rev("--git-common-dir") {
        if let Some(top) = nonempty(git.run(cwd, &["rev-parse", "--show-toplevel"])) {
            return dir_name(Path::new(&top));
        }
    }
    if let Some(branch) = nonempty(git.run(cwd, &["branch", "--show-current"])) {
        return branch;
    }
    id.chars().take(8).collect()
}

/// `$CLAUDE_CONFIG_DIR`, else `%USERPROFILE%\.claude`.
pub fn claude_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return d.into();
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".claude")
}

/// The Windows Terminal variables of the calling tab.
pub struct WinEnv {
    pub wt_profile: Option<String>,
    pub wt_session: Option<String>,
}

impl WinEnv {
    pub fn from_env() -> Self {
        let var = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
        WinEnv { wt_profile: var("WT_PROFILE_ID"), wt_session: var("WT_SESSION") }
    }
}

/// Attach request for the Windows shell at `cwd`. `named` when the user typed a project or session.
pub fn attach_request(
    hwnd: i64,
    cwd: &Path,
    project: Option<String>,
    session: Option<String>,
    env: &WinEnv,
    git: &dyn Git,
) -> Result<AttachRequest> {
    let guid = env
        .wt_profile
        .clone()
        .ok_or_else(|| anyhow!("not in a Windows Terminal tab (WT_PROFILE_ID unset)"))?;
    let named = project.is_some() || session.is_some();
    Ok(AttachRequest {
        hwnd,
        project: project.unwrap_or_else(|| project_name(cwd, git)),
        session_name: session,
        cwd: cwd.to_string_lossy().into_owned(),
        distro: String::new(),
        shell: Shell::Profile { guid },
        git: git_info(cwd, git),
        claude_session_id: None,
        wt_session: env.wt_session.clone(),
        from_hook: false,
        named,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct FakeGit {
        replies: HashMap<String, String>,
        pr: Option<(u32, String)>,
        asked_pr: std::cell::Cell<bool>,
    }

    impl FakeGit {
        fn with(replies: &[(&str, &str)]) -> Self {
            FakeGit {
                replies: replies.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                ..Default::default()
            }
        }
    }

    impl Git for FakeGit {
        fn run(&self, _: &Path, args: &[&str]) -> Option<String> {
            self.replies.get(&args.join(" ")).cloned()
        }
        fn pr(&self, _: &Path) -> Option<(u32, String)> {
            self.asked_pr.set(true);
            self.pr.clone()
        }
    }

    const COMMON: &str = "rev-parse --path-format=absolute --git-common-dir";
    const GIT_DIR: &str = "rev-parse --path-format=absolute --git-dir";

    #[test]
    fn project_name_from_common_dir() {
        let g = FakeGit::with(&[(COMMON, "C:/src/repo/.git")]);
        assert_eq!(project_name(Path::new("C:/src/repo/sub"), &g), "repo");
        assert_eq!(project_name(Path::new("C:/src/other"), &FakeGit::default()), "other");
    }

    #[test]
    fn project_name_at_a_drive_root_is_the_path() {
        assert_eq!(project_name(Path::new("C:\\"), &FakeGit::default()), "C:\\");
    }

    #[test]
    fn git_info_reads_remote_branch_pr() {
        let mut g = FakeGit::with(&[
            ("remote get-url origin", "git@github.com:o/r.git"),
            ("branch --show-current", "feat"),
        ]);
        g.pr = Some((7, "https://github.com/o/r/pull/7".into()));
        let i = git_info(Path::new("C:/r"), &g).unwrap();
        assert_eq!(i.remote.as_deref(), Some("git@github.com:o/r.git"));
        assert_eq!(i.branch.as_deref(), Some("feat"));
        assert_eq!(i.pr_number, Some(7));
        assert_eq!(i.pr_url.as_deref(), Some("https://github.com/o/r/pull/7"));
    }

    #[test]
    fn git_info_none_outside_a_repo() {
        assert!(git_info(Path::new("C:/x"), &FakeGit::default()).is_none());
    }

    #[test]
    fn pr_is_not_asked_for_without_a_branch() {
        let g = FakeGit::with(&[("remote get-url origin", "u"), ("branch --show-current", "")]);
        let i = git_info(Path::new("C:/r"), &g).unwrap();
        assert!(i.branch.is_none());
        assert!(!g.asked_pr.get());
    }

    #[test]
    fn claude_session_reads_the_pid_file() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sessions")).unwrap();
        let w = |pid: u32, body: &str| {
            std::fs::write(d.path().join("sessions").join(format!("{pid}.json")), body).unwrap()
        };
        w(123, r#"{"sessionId":"s1","kind":"interactive","name":"Fix it"}"#);
        w(124, r#"{"sessionId":"s1","kind":"sdk","name":"x"}"#);
        let s = claude_session(d.path(), Some(123), "s1");
        assert_eq!(s, ClaudeSession { interactive: true, name: "Fix it".into() });
        assert!(!claude_session(d.path(), Some(124), "s1").interactive);
        assert!(!claude_session(d.path(), Some(999), "s1").interactive);
    }

    #[test]
    fn no_session_file_is_not_interactive_even_with_cli_entrypoint() {
        let d = tempfile::tempdir().unwrap();
        let none = ClaudeSession { interactive: false, name: String::new() };
        assert_eq!(claude_session(d.path(), Some(123), "s1"), none);
        assert_eq!(claude_session(d.path(), None, "s1"), none);
    }

    #[test]
    fn pid_file_with_other_id_is_interactive_without_name() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("sessions")).unwrap();
        let f = |pid: u32, body: &str| {
            std::fs::write(d.path().join("sessions").join(format!("{pid}.json")), body).unwrap()
        };
        f(123, r#"{"sessionId":"s1","kind":"interactive","name":"Fix it"}"#);
        f(124, r#"{"sessionId":"s1","kind":"sdk","name":"x"}"#);
        let s = claude_session(d.path(), Some(123), "cleared");
        assert_eq!(s, ClaudeSession { interactive: true, name: String::new() });
        assert!(!claude_session(d.path(), Some(124), "cleared").interactive);
    }

    #[test]
    fn resolve_name_order() {
        let cwd = Path::new("C:/r");
        let id = "abcdefgh-1234";
        let none = FakeGit::default();
        assert_eq!(resolve_name(id, Some("Title"), "File", cwd, &none), "Title");
        assert_eq!(resolve_name(id, None, "File", cwd, &none), "File");
        let wt = FakeGit::with(&[
            (GIT_DIR, "C:/r/.git/worktrees/w"),
            (COMMON, "C:/r/.git"),
            ("rev-parse --show-toplevel", "C:/wt/feature-x"),
            ("branch --show-current", "main"),
        ]);
        assert_eq!(resolve_name(id, None, "", cwd, &wt), "feature-x");
        let main = FakeGit::with(&[
            (GIT_DIR, "C:/r/.git"),
            (COMMON, "C:/r/.git"),
            ("branch --show-current", "main"),
        ]);
        assert_eq!(resolve_name(id, None, "", cwd, &main), "main");
        assert_eq!(resolve_name(id, Some(""), "", cwd, &none), "abcdefgh");
    }

    #[test]
    fn attach_request_from_windows_context() {
        let env = WinEnv { wt_profile: Some("{g}".into()), wt_session: Some("ws".into()) };
        let g = FakeGit::with(&[(COMMON, "C:/src/repo/.git")]);
        let r = attach_request(5, Path::new("C:/src/repo"), None, None, &env, &g).unwrap();
        assert_eq!(r.shell, Shell::Profile { guid: "{g}".into() });
        assert_eq!((r.distro.as_str(), r.named, r.project.as_str()), ("", false, "repo"));
        assert_eq!(r.wt_session.as_deref(), Some("ws"));
        let r = attach_request(5, Path::new("C:/src/repo"), Some("p".into()), None, &env, &g).unwrap();
        assert!(r.named);
        assert_eq!(r.project, "p");
        let none = WinEnv { wt_profile: None, wt_session: None };
        let e = attach_request(5, Path::new("C:/x"), None, None, &none, &g).unwrap_err();
        assert_eq!(e.to_string(), "not in a Windows Terminal tab (WT_PROFILE_ID unset)");
    }
}
