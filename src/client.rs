//! Client side of the daemon pipe; starts the daemon on demand.
use std::ffi::OsString;
use std::io::BufReader;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use interprocess::local_socket::{prelude::*, GenericFilePath, Stream};
use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
    PROCESS_CREATION_FLAGS,
};

use crate::ipc::{self, Request, Response};
use crate::paths;
use crate::process;
use crate::restore::is_safe_url;

const RETRY_EVERY: Duration = Duration::from_millis(50);
const START_TIMEOUT: Duration = Duration::from_secs(3);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Long enough for a restore to wait for a terminal and a Chrome window.
const LONG_REPLY_TIMEOUT: Duration = Duration::from_secs(45);

/// The daemon is not listening and could not be started: the request was not sent.
#[derive(Debug)]
pub struct Unreachable(pub String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreachable {}

/// Sends `req` to the daemon on `paths::pipe_name()`, starting it if needed.
pub fn send(req: &Request) -> Result<Response> {
    send_with(req, &paths::pipe_name(), &|| {
        spawn_unless_elevated(process::is_elevated(), &spawn_daemon)
    })
}

/// Runs `spawn` unless this process is elevated, so the daemon never inherits elevation.
pub fn spawn_unless_elevated(elevated: bool, spawn: &dyn Fn() -> Result<()>) -> Result<()> {
    if elevated {
        anyhow::bail!(
            "linch daemon is not running (an elevated linch does not start it; run linch.exe ping from a normal shell)"
        );
    }
    spawn()
}

/// `send_with_timeout` with the `reply_timeout` for `req`.
pub fn send_with(req: &Request, pipe: &str, spawn: &dyn Fn() -> Result<()>) -> Result<Response> {
    send_with_timeout(req, pipe, spawn, reply_timeout(req))
}

/// 45 s for requests that may launch programs and wait for their windows, or close
/// windows and desktops (`Close`), or move windows (`MoveWindow`, `MoveToFirstDesktop`); else 10 s.
pub fn reply_timeout(req: &Request) -> Duration {
    match req {
        Request::Go { .. }
        | Request::Activate(_)
        | Request::Restore { .. }
        | Request::Browser { .. }
        | Request::Close { .. }
        | Request::Open { .. }
        | Request::NewWorkspace { .. }
        | Request::MoveWindow { .. }
        | Request::MoveToFirstDesktop { .. } => LONG_REPLY_TIMEOUT,
        _ => REPLY_TIMEOUT,
    }
}

/// Sends `req` over `pipe` and waits up to `reply_timeout` for the reply. If
/// nothing is listening, calls `spawn` once and retries connecting for up to
/// 3 s. Failing to connect or to send the request is an `Unreachable` (an
/// `Err` from `spawn` keeps its message).
pub fn send_with_timeout(
    req: &Request,
    pipe: &str,
    spawn: &dyn Fn() -> Result<()>,
    reply_timeout: Duration,
) -> Result<Response> {
    let mut conn = connect(pipe);
    if conn.is_err() {
        spawn().map_err(|e| Unreachable(format!("{e:#}")))?;
        let deadline = Instant::now() + START_TIMEOUT;
        while conn.is_err() && Instant::now() < deadline {
            sleep(RETRY_EVERY);
            conn = connect(pipe);
        }
    }
    let conn = conn.map_err(|_| {
        Unreachable(format!("linch daemon did not start (see {})", paths::log_path().display()))
    })?;
    write_request(&mut &conn, req)?;
    // The pipe stream has no read timeout, so read on a helper thread. On
    // timeout that thread stays blocked until the reply comes or the process exits.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(ipc::read_line(&mut BufReader::new(&conn)));
    });
    match rx.recv_timeout(reply_timeout) {
        Ok(reply) => reply,
        Err(RecvTimeoutError::Timeout) => Err(anyhow!(
            "linch daemon not responding (see {})",
            paths::log_path().display()
        )),
        Err(RecvTimeoutError::Disconnected) => Err(anyhow!("reading the daemon's reply failed")),
    }
}

/// What `open_link` did with a URL.
#[derive(Debug, PartialEq)]
pub enum Opened {
    ByDaemon,
    /// Opened plainly in Chrome: the daemon was unreachable or failed.
    Fallback,
    /// Not opened: it fails `is_safe_url`.
    Refused,
    /// The daemon may or may not have opened it (e.g. reply timeout); not retried.
    Unknown(String),
}

/// `linchd.exe open <url>`: sends `Request::Open` via `send`. Falls back to
/// `chrome` only when the daemon is `Unreachable` or replies not ok, so a link
/// is never lost; never on other errors such as a reply timeout, as the
/// daemon may still open it (a fallback would duplicate it).
pub fn open_link(
    url: &str,
    send: impl FnOnce(&Request) -> Result<Response>,
    chrome: impl FnOnce(&str) -> Result<()>,
) -> Result<Opened> {
    if !is_safe_url(url) {
        return Ok(Opened::Refused);
    }
    match send(&Request::Open { url: url.to_string() }) {
        Ok(r) if r.ok => Ok(Opened::ByDaemon),
        Err(e) if !e.is::<Unreachable>() => Ok(Opened::Unknown(format!("{e:#}"))),
        _ => chrome(url).map(|()| Opened::Fallback),
    }
}

/// Writes `req`; a failure is an `Unreachable`, as the daemon never got it.
fn write_request(w: &mut impl std::io::Write, req: &Request) -> Result<()> {
    ipc::write_line(w, req)
        .map_err(|e| Unreachable(format!("sending to the linch daemon: {e:#}")).into())
}

fn connect(pipe: &str) -> std::io::Result<Stream> {
    Stream::connect(pipe.to_fs_name::<GenericFilePath>()?)
}

/// Starts the daemon (see `daemon_cmdline`) fully detached, inheriting no
/// handles (see `process::spawn`).
fn spawn_daemon() -> Result<()> {
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    match create_daemon_process(base | CREATE_BREAKAWAY_FROM_JOB) {
        // Breakaway is refused inside a job that does not allow it.
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
            create_daemon_process(base).map_err(Into::into)
        }
        r => r.map_err(Into::into),
    }
}

fn create_daemon_process(flags: PROCESS_CREATION_FLAGS) -> windows::core::Result<()> {
    let exe = std::env::current_exe()?;
    process::spawn(&daemon_cmdline(&exe, Path::exists), flags)
}

/// Command line that starts the daemon: `linchd.exe` beside `exe` if
/// `exists` says it is there (no console, palette included), else `<exe> daemon`.
fn daemon_cmdline(exe: &Path, exists: impl Fn(&Path) -> bool) -> OsString {
    let linchd = exe.with_file_name("linchd.exe");
    let mut line = OsString::from("\"");
    if exists(&linchd) {
        line.push(&linchd);
        line.push("\"");
    } else {
        line.push(exe);
        line.push("\" daemon");
    }
    line
}

#[cfg(test)]
mod tests {
    #[test]
    fn elevated_never_spawns() {
        assert!(super::spawn_unless_elevated(true, &|| panic!("spawned")).is_err());
        assert!(super::spawn_unless_elevated(false, &|| Ok(())).is_ok());
    }

    use super::*;

    #[test]
    fn long_requests_get_the_long_timeout() {
        use crate::palette::Target;
        let long = [
            Request::Go { query: "x".into() },
            Request::Activate(Target::Workspace { id: "w".into() }),
            Request::Restore { id: "w".into() },
            Request::Browser { hwnd: 1, urls: vec!["http://a".into()] },
            Request::Close { hwnd: Some(1), query: None, all: false, id: None },
            Request::MoveWindow { hwnd: 1, id: "w".into() },
            Request::MoveToFirstDesktop { hwnd: 1 },
            Request::Open { url: "http://a".into() },
            Request::NewWorkspace { hwnd: 1 },
        ];
        for r in &long {
            assert_eq!(reply_timeout(r), Duration::from_secs(45), "{r:?}");
        }
        for r in [Request::Ping, Request::List, Request::Entries, Request::Status] {
            assert_eq!(reply_timeout(&r), Duration::from_secs(10), "{r:?}");
        }
    }

    /// Runs `open_link` on `url` with `reply` as the daemon's answer; returns
    /// the outcome and the URLs given to the Chrome fallback.
    fn open(url: &str, reply: Result<Response>) -> (Opened, Vec<String>) {
        let sent = std::cell::RefCell::new(Vec::new());
        let chrome = std::cell::RefCell::new(Vec::new());
        let out = open_link(
            url,
            |r| {
                sent.borrow_mut().push(format!("{r:?}"));
                reply
            },
            |u| {
                chrome.borrow_mut().push(u.to_string());
                Ok(())
            },
        )
        .unwrap();
        let sent = sent.into_inner();
        if out != Opened::Refused {
            assert_eq!(sent, [format!("{:?}", Request::Open { url: url.into() })]);
        } else {
            assert!(sent.is_empty());
        }
        (out, chrome.into_inner())
    }

    #[test]
    fn open_link_goes_through_the_daemon() {
        assert_eq!(open("http://a", Ok(Response::ok("Opened"))), (Opened::ByDaemon, vec![]));
    }

    #[test]
    fn open_link_falls_back_to_chrome_when_daemon_unreachable_or_failing() {
        let unreachable = Err(anyhow::Error::new(Unreachable("no daemon".into())));
        assert_eq!(open("http://a", unreachable), (Opened::Fallback, vec!["http://a".into()]));
        let failed = Ok(Response::err("Chrome did not open"));
        assert_eq!(open("http://b", failed), (Opened::Fallback, vec!["http://b".into()]));
    }

    // The daemon may still open it after a timeout; a fallback would duplicate it.
    #[test]
    fn open_link_does_not_fall_back_on_other_errors() {
        let (out, chrome) = open("http://a", Err(anyhow!("linch daemon not responding")));
        assert!(matches!(out, Opened::Unknown(ref m) if m.contains("not responding")), "{out:?}");
        assert!(chrome.is_empty());
    }

    #[test]
    fn open_link_refuses_unsafe_urls() {
        for bad in ["", "--gpu-launcher=calc.exe", "/x", " http://a"] {
            assert_eq!(open(bad, Ok(Response::ok(""))), (Opened::Refused, vec![]));
        }
    }

    #[test]
    fn unreachable_daemon_is_an_unreachable_error() {
        let pipe = format!(r"\\.\pipe\linch-test-unreachable-{}", std::process::id());
        let spawn = || Err(anyhow!("spawn failed"));
        let e = send_with_timeout(&Request::Ping, &pipe, &spawn, REPLY_TIMEOUT).unwrap_err();
        assert!(e.is::<Unreachable>(), "{e:#}");
        assert_eq!(e.to_string(), "spawn failed");
    }

    // A failed write means the daemon never got the request: safe to fall back.
    #[test]
    fn failed_request_write_is_unreachable() {
        struct Broken;
        impl std::io::Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let e = write_request(&mut Broken, &Request::Ping).unwrap_err();
        assert!(e.is::<Unreachable>(), "{e:#}");
        let mut buf = Vec::new();
        write_request(&mut buf, &Request::Ping).unwrap();
        assert_eq!(buf, b"{\"cmd\":\"ping\"}\n");
    }

    #[test]
    fn starts_linchd_beside_the_exe() {
        let exe = Path::new(r"C:\bin\linch.exe");
        let line = daemon_cmdline(exe, |p| p == Path::new(r"C:\bin\linchd.exe"));
        assert_eq!(line, OsString::from(r#""C:\bin\linchd.exe""#));
    }

    #[test]
    fn falls_back_to_exe_daemon() {
        let line = daemon_cmdline(Path::new(r"C:\bin\linch.exe"), |_| false);
        assert_eq!(line, OsString::from(r#""C:\bin\linch.exe" daemon"#));
    }
}
