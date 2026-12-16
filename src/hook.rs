//! `linch.exe hook`: the Claude Code session hook for Windows. `session-start` attaches the
//! calling Windows Terminal tab to a workspace; `prompt` renames the workspace when the
//! session name changed. Never fails: outcomes go to `hook.log`, and the only stdout is an
//! optional `systemMessage` line, which Claude Code reads.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;
use clap::ValueEnum;

use crate::ipc::{Request, Response};
use crate::wincontext::{self, Git, WinEnv};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Event {
    SessionStart,
    Prompt,
}

impl Event {
    fn as_str(self) -> &'static str {
        match self {
            Event::SessionStart => "session-start",
            Event::Prompt => "prompt",
        }
    }
}

/// Everything the hook reads from the process environment.
pub struct HookEnv {
    pub win: WinEnv,
    pub claude_pid: Option<u32>,
    pub entrypoint: Option<String>,
    pub claude_dir: PathBuf,
    /// `%TEMP%\linch`: `hook.log` and the per-session name cache.
    pub cache_dir: PathBuf,
    /// The foreground window when the hook started (the terminal running Claude).
    pub hwnd: i64,
}

impl HookEnv {
    pub fn from_env(hwnd: i64) -> Self {
        let var = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
        HookEnv {
            win: WinEnv::from_env(),
            claude_pid: var("CLAUDE_PID").and_then(|p| p.parse().ok()),
            entrypoint: var("CLAUDE_CODE_ENTRYPOINT"),
            claude_dir: wincontext::claude_dir(),
            cache_dir: std::env::temp_dir().join("linch"),
            hwnd,
        }
    }
}

pub struct Outcome {
    /// Text for `hook.log`.
    pub log: String,
    /// The one line the hook may print.
    pub stdout: Option<String>,
}

fn outcome(log: impl Into<String>) -> Outcome {
    Outcome { log: log.into(), stdout: None }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The hook input's `session_id` when it is a usable id, else `""` (for the log line).
pub fn session_id(input: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    v.get("session_id").and_then(|i| i.as_str()).filter(|i| valid_id(i)).unwrap_or("").to_string()
}

/// Handles one hook call. `send` talks to the daemon.
pub fn run(
    event: Event,
    input: &str,
    env: &HookEnv,
    git: &dyn Git,
    send: &mut dyn FnMut(&Request) -> Result<Response>,
) -> Outcome {
    let v: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    let field = |k: &str| v.get(k).and_then(|f| f.as_str()).filter(|f| !f.is_empty());
    let (Some(id), Some(cwd)) = (field("session_id").filter(|i| valid_id(i)), field("cwd")) else {
        return outcome("skipped: bad input");
    };
    if event == Event::SessionStart {
        // Attach takes the focused window; outside Windows Terminal that is the wrong one.
        if env.win.wt_session.is_none() {
            return outcome("skipped: WT_SESSION unset");
        }
        if field("source") == Some("compact") {
            return outcome("skipped: compact");
        }
        if env.win.wt_profile.is_none() {
            return outcome("skipped: WT_PROFILE_ID unset");
        }
    }
    let session = wincontext::claude_session(&env.claude_dir, env.claude_pid, id, env.entrypoint.as_deref());
    if !session.interactive {
        return outcome("skipped: not an interactive session");
    }
    let cwd = Path::new(cwd);
    if !cwd.is_dir() {
        return outcome("skipped: cwd missing");
    }
    let name = wincontext::resolve_name(id, field("session_title"), &session.name, cwd, git);
    match event {
        Event::SessionStart => session_start(id, &name, cwd, env, git, send),
        Event::Prompt => prompt(id, &name, env, send),
    }
}

fn session_start(
    id: &str,
    name: &str,
    cwd: &Path,
    env: &HookEnv,
    git: &dyn Git,
    send: &mut dyn FnMut(&Request) -> Result<Response>,
) -> Outcome {
    let mut req = match wincontext::attach_request(env.hwnd, cwd, None, Some(name.to_string()), &env.win, git) {
        Ok(r) => r,
        Err(e) => return outcome(format!("failed: {e:#}")),
    };
    req.claude_session_id = Some(id.to_string());
    req.from_hook = true;
    req.named = false;
    match send(&Request::Attach(req)) {
        Err(e) => return outcome(format!("failed: {e:#}")),
        Ok(r) if r.message.starts_with("ignored:") => return outcome(r.message),
        Ok(r) if !r.ok => return outcome(format!("failed: {}", r.message)),
        Ok(_) => {}
    }
    let mut out = outcome(format!("attached {name}"));
    out.stdout = send(&Request::Color { claude_session_id: Some(id.to_string()) })
        .ok()
        .filter(|r| r.ok)
        .and_then(|r| {
            let mut words = r.message.split_whitespace();
            let hex = words.next()?;
            (hex.len() == 7 && hex.starts_with('#')).then(|| words.next().map(str::to_string))?
        })
        .filter(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_lowercase()))
        .map(|family| format!(r#"{{"systemMessage":"linch: /color {family}"}}"#));
    out
}

/// Renames unless the cache shows the workspace already has `name`. The cache is written
/// only after the rename succeeds, so a failure is retried on the next prompt.
fn prompt(
    id: &str,
    name: &str,
    env: &HookEnv,
    send: &mut dyn FnMut(&Request) -> Result<Response>,
) -> Outcome {
    let cache = env.cache_dir.join(format!("{id}.name"));
    if std::fs::read_to_string(&cache).is_ok_and(|c| c == name) {
        return outcome("skipped: name unchanged");
    }
    let req = Request::Rename { claude_session_id: id.to_string(), session_name: name.to_string() };
    match send(&req) {
        Err(e) => return outcome(format!("failed: {e:#}")),
        Ok(r) if !r.ok => return outcome(format!("failed: {}", r.message)),
        Ok(_) => {}
    }
    if let Err(e) = write_cache(&env.cache_dir, id, &cache, name) {
        return outcome(format!("failed: {e:#}"));
    }
    outcome(format!("renamed {name}"))
}

/// Prompt hooks run async and can overlap, so each writes its own temp file.
fn write_cache(dir: &Path, id: &str, cache: &Path, name: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{id}.{}.tmp", std::process::id()));
    let result = std::fs::write(&tmp, name).and_then(|()| std::fs::rename(&tmp, cache));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(result?)
}

/// At most `limit` bytes of `r`; `""` if nothing finishes within `timeout` (a helper thread
/// does the blocking read).
pub fn read_input(r: impl Read + Send + 'static, limit: usize, timeout: Duration) -> String {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.take(limit as u64).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx.recv_timeout(timeout).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Appends `<local time> <event> <id[..8]> <outcome>` to `<cache_dir>/hook.log`, the only trace
/// a hook leaves. Trimmed to the last 200 lines past 500. Never fails.
pub fn log(cache_dir: &Path, event: Event, id: &str, outcome: &str) {
    let _ = try_log(cache_dir, event, id, outcome);
}

fn try_log(cache_dir: &Path, event: Event, id: &str, outcome: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(cache_dir)?;
    let path = cache_dir.join("hook.log");
    let short: String = id.chars().take(8).collect();
    let when = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
    let line = format!("{when} {} {short} {outcome}\n", event.as_str());
    std::fs::OpenOptions::new().create(true).append(true).open(&path)?.write_all(line.as_bytes())?;
    let text = std::fs::read_to_string(&path)?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > 500 {
        let kept = lines[lines.len() - 200..].join("\n") + "\n";
        let tmp = cache_dir.join(format!("hook.log.{}", std::process::id()));
        std::fs::write(&tmp, kept)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{Request, Response};
    use crate::state::Shell;
    use crate::wincontext::{Git, WinEnv};
    use anyhow::{anyhow, Result};
    use std::collections::VecDeque;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    struct NoGit;
    impl Git for NoGit {
        fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
            None
        }
        fn pr(&self, _: &Path) -> Option<(u32, String)> {
            None
        }
    }

    const ID: &str = "abcdef12-3456";

    struct Fixture {
        claude: tempfile::TempDir,
        cache: tempfile::TempDir,
        cwd: tempfile::TempDir,
        env: HookEnv,
    }

    fn fixture() -> Fixture {
        let claude = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let env = HookEnv {
            win: WinEnv { wt_profile: Some("{g}".into()), wt_session: Some("ws".into()) },
            claude_pid: Some(11),
            entrypoint: Some("cli".into()),
            claude_dir: claude.path().to_path_buf(),
            cache_dir: cache.path().to_path_buf(),
            hwnd: 5,
        };
        Fixture { claude, cache, cwd, env }
    }

    impl Fixture {
        fn input(&self, extra: &str) -> String {
            let cwd = self.cwd.path().to_string_lossy().replace('\\', "\\\\");
            format!(r#"{{"session_id":"{ID}","cwd":"{cwd}"{extra}}}"#)
        }

        fn session_file(&self, kind: &str, name: &str) {
            let dir = self.claude.path().join("sessions");
            std::fs::create_dir_all(&dir).unwrap();
            let body = format!(r#"{{"sessionId":"{ID}","kind":"{kind}","name":"{name}"}}"#);
            std::fs::write(dir.join("11.json"), body).unwrap();
        }
    }

    /// Runs the hook against canned replies; returns the outcome and what was sent.
    fn run_with(
        f: &Fixture,
        event: Event,
        input: &str,
        replies: Vec<Result<Response>>,
    ) -> (Outcome, Vec<Request>) {
        let mut sent = Vec::new();
        let mut replies: VecDeque<_> = replies.into();
        let out = run(event, input, &f.env, &NoGit, &mut |r: &Request| {
            sent.push(r.clone());
            replies.pop_front().unwrap_or_else(|| Err(anyhow!("no reply queued")))
        });
        (out, sent)
    }

    #[test]
    fn hook_bad_input_is_skipped() {
        let f = fixture();
        for input in ["", "[]", r#"{"session_id":"a/b","cwd":"C:\\"}"#, r#"{"session_id":"a"}"#] {
            let (o, sent) = run_with(&f, Event::SessionStart, input, vec![]);
            assert_eq!(o.log, "skipped: bad input", "{input}");
            assert!(sent.is_empty());
        }
    }

    #[test]
    fn hook_session_start_needs_wt_session_and_profile() {
        let mut f = fixture();
        f.session_file("interactive", "n");
        f.env.win.wt_session = None;
        let (o, sent) = run_with(&f, Event::SessionStart, &f.input(""), vec![]);
        assert_eq!(o.log, "skipped: WT_SESSION unset");
        f.env.win.wt_session = Some("ws".into());
        f.env.win.wt_profile = None;
        let (o2, _) = run_with(&f, Event::SessionStart, &f.input(""), vec![]);
        assert_eq!(o2.log, "skipped: WT_PROFILE_ID unset");
        assert!(sent.is_empty());
    }

    #[test]
    fn hook_skips_compact() {
        let f = fixture();
        f.session_file("interactive", "n");
        let (o, sent) = run_with(&f, Event::SessionStart, &f.input(r#","source":"compact""#), vec![]);
        assert_eq!(o.log, "skipped: compact");
        assert!(sent.is_empty());
    }

    #[test]
    fn hook_skips_non_interactive() {
        let mut f = fixture();
        f.session_file("sdk", "n");
        let (o, sent) = run_with(&f, Event::SessionStart, &f.input(""), vec![]);
        assert_eq!(o.log, "skipped: not an interactive session");
        assert!(sent.is_empty());
        std::fs::remove_dir_all(f.claude.path().join("sessions")).unwrap();
        f.env.entrypoint = Some("sdk-cli".into());
        let (o, _) = run_with(&f, Event::Prompt, &f.input(""), vec![]);
        assert_eq!(o.log, "skipped: not an interactive session");
    }

    #[test]
    fn hook_skips_missing_cwd() {
        let f = fixture();
        f.session_file("interactive", "n");
        let input = format!(r#"{{"session_id":"{ID}","cwd":"Z:\\no\\such\\dir"}}"#);
        let (o, _) = run_with(&f, Event::SessionStart, &input, vec![]);
        assert_eq!(o.log, "skipped: cwd missing");
    }

    #[test]
    fn hook_session_start_attaches_and_prints_colour() {
        let f = fixture();
        f.session_file("interactive", "My task");
        let replies = vec![Ok(Response::ok("attached")), Ok(Response::ok("#112233 teal Teal"))];
        let (o, sent) = run_with(&f, Event::SessionStart, &f.input(""), replies);
        assert_eq!(o.log, "attached My task");
        assert_eq!(o.stdout.as_deref(), Some(r#"{"systemMessage":"linch: /color teal"}"#));
        match &sent[0] {
            Request::Attach(a) => {
                assert!(a.from_hook && !a.named);
                assert_eq!(a.shell, Shell::Profile { guid: "{g}".into() });
                assert_eq!(a.session_name.as_deref(), Some("My task"));
                assert_eq!(a.claude_session_id.as_deref(), Some(ID));
                assert_eq!(a.hwnd, 5);
            }
            r => panic!("not attach: {r:?}"),
        }
        match &sent[1] {
            Request::Color { claude_session_id } => {
                assert_eq!(claude_session_id.as_deref(), Some(ID))
            }
            r => panic!("not color: {r:?}"),
        }
    }

    #[test]
    fn hook_odd_colour_reply_prints_nothing() {
        let f = fixture();
        f.session_file("interactive", "n");
        let replies = vec![Ok(Response::ok("attached")), Ok(Response::ok("no workspace"))];
        let (o, _) = run_with(&f, Event::SessionStart, &f.input(""), replies);
        assert_eq!(o.stdout, None);
        let replies = vec![Ok(Response::ok("attached")), Err(anyhow!("down"))];
        let (o, _) = run_with(&f, Event::SessionStart, &f.input(""), replies);
        assert_eq!((o.log.as_str(), o.stdout), ("attached n", None));
    }

    #[test]
    fn hook_ignored_attach_is_logged() {
        let f = fixture();
        f.session_file("interactive", "n");
        let msg = "ignored: terminal was closed with linch close";
        let (o, sent) = run_with(&f, Event::SessionStart, &f.input(""), vec![Ok(Response::ok(msg))]);
        assert_eq!(o.log, msg);
        assert_eq!(o.stdout, None);
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn hook_send_failure_is_logged() {
        let f = fixture();
        f.session_file("interactive", "n");
        let (o, _) = run_with(&f, Event::SessionStart, &f.input(""), vec![Err(anyhow!("pipe gone"))]);
        assert_eq!(o.log, "failed: pipe gone");
        assert_eq!(o.stdout, None);
    }

    #[test]
    fn hook_prompt_renames_once() {
        let f = fixture();
        f.session_file("interactive", "Named");
        let cache = f.env.cache_dir.join(format!("{ID}.name"));
        let (o, sent) = run_with(&f, Event::Prompt, &f.input(""), vec![Err(anyhow!("down"))]);
        assert_eq!(o.log, "failed: down");
        assert_eq!(sent.len(), 1);
        assert!(!cache.exists());
        let (o, sent) = run_with(&f, Event::Prompt, &f.input(""), vec![Ok(Response::ok("renamed"))]);
        assert_eq!(o.log, "renamed Named");
        match &sent[0] {
            Request::Rename { claude_session_id, session_name } => {
                assert_eq!((claude_session_id.as_str(), session_name.as_str()), (ID, "Named"));
            }
            r => panic!("not rename: {r:?}"),
        }
        assert_eq!(std::fs::read_to_string(&cache).unwrap(), "Named");
        let (o, sent) = run_with(&f, Event::Prompt, &f.input(""), vec![]);
        assert_eq!(o.log, "skipped: name unchanged");
        assert!(sent.is_empty());
    }

    struct Endless(usize);
    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.0);
            buf[..n].fill(b'x');
            self.0 -= n;
            Ok(n)
        }
    }

    struct Blocked;
    impl Read for Blocked {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_secs(5));
            Ok(0)
        }
    }

    #[test]
    fn read_input_stops_at_limit_and_timeout() {
        let s = read_input(Endless(2 << 20), 1 << 20, Duration::from_secs(5));
        assert_eq!(s.len(), 1 << 20);
        let started = std::time::Instant::now();
        assert_eq!(read_input(Blocked, 1 << 20, Duration::from_millis(100)), "");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn log_trims() {
        let d = tempfile::tempdir().unwrap();
        let path: PathBuf = d.path().join("hook.log");
        let old: String = (0..501).map(|i| format!("old {i}\n")).collect();
        std::fs::write(&path, old).unwrap();
        log(d.path(), Event::Prompt, ID, "renamed x");
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 200);
        assert!(lines[199].ends_with(" prompt abcdef12 renamed x"), "{}", lines[199]);
    }
}
