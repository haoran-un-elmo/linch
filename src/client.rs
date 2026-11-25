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

const RETRY_EVERY: Duration = Duration::from_millis(50);
const START_TIMEOUT: Duration = Duration::from_secs(3);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Long enough for a restore to wait for a terminal and a Chrome window.
const LONG_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Sends `req` to the daemon on `paths::pipe_name()`, starting it if needed.
pub fn send(req: &Request) -> Result<Response> {
    send_with(req, &paths::pipe_name(), &spawn_daemon)
}

/// `send_with_timeout` with the `reply_timeout` for `req`.
pub fn send_with(req: &Request, pipe: &str, spawn: &dyn Fn() -> Result<()>) -> Result<Response> {
    send_with_timeout(req, pipe, spawn, reply_timeout(req))
}

/// 30 s for requests that may launch programs and wait for their windows, or close
/// windows and desktops (`Close`); else 10 s.
pub fn reply_timeout(req: &Request) -> Duration {
    match req {
        Request::Go { .. }
        | Request::Activate(_)
        | Request::Restore { .. }
        | Request::Browser { .. }
        | Request::Close { .. } => LONG_REPLY_TIMEOUT,
        _ => REPLY_TIMEOUT,
    }
}

/// Sends `req` over `pipe` and waits up to `reply_timeout` for the reply. If
/// nothing is listening, calls `spawn` once (an `Err` from it is returned as
/// is) and retries connecting for up to 3 s.
pub fn send_with_timeout(
    req: &Request,
    pipe: &str,
    spawn: &dyn Fn() -> Result<()>,
    reply_timeout: Duration,
) -> Result<Response> {
    let mut conn = connect(pipe);
    if conn.is_err() {
        spawn()?;
        let deadline = Instant::now() + START_TIMEOUT;
        while conn.is_err() && Instant::now() < deadline {
            sleep(RETRY_EVERY);
            conn = connect(pipe);
        }
    }
    let conn = conn
        .map_err(|_| anyhow!("linch daemon did not start (see {})", paths::log_path().display()))?;
    ipc::write_line(&mut &conn, req)?;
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
    use super::*;

    #[test]
    fn long_requests_get_the_long_timeout() {
        use crate::palette::Target;
        let long = [
            Request::Go { query: "x".into() },
            Request::Activate(Target::Workspace { id: "w".into() }),
            Request::Restore { id: "w".into() },
            Request::Browser { hwnd: 1, urls: vec!["http://a".into()] },
            Request::Close { hwnd: Some(1), query: None, all: false },
        ];
        for r in &long {
            assert_eq!(reply_timeout(r), Duration::from_secs(30), "{r:?}");
        }
        for r in [Request::Ping, Request::List, Request::Entries, Request::Status] {
            assert_eq!(reply_timeout(&r), Duration::from_secs(10), "{r:?}");
        }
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
