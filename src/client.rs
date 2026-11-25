//! Client side of the daemon pipe; starts the daemon on demand.
use std::io::BufReader;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use interprocess::local_socket::{prelude::*, GenericFilePath, Stream};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
use windows::Win32::System::Threading::{
    CreateProcessW, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
    DETACHED_PROCESS, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::ipc::{self, Request, Response};
use crate::paths;

const RETRY_EVERY: Duration = Duration::from_millis(50);
const START_TIMEOUT: Duration = Duration::from_secs(3);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Sends `req` to the daemon on `paths::pipe_name()`, starting it if needed.
pub fn send(req: &Request) -> Result<Response> {
    send_with(req, &paths::pipe_name(), &spawn_daemon)
}

/// `send_with_timeout` with a 10 s reply timeout.
pub fn send_with(req: &Request, pipe: &str, spawn: &dyn Fn() -> Result<()>) -> Result<Response> {
    send_with_timeout(req, pipe, spawn, REPLY_TIMEOUT)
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

/// Starts `<current exe> daemon` fully detached. Uses `CreateProcessW` with
/// handle inheritance off: `std::process::Command` always inherits handles,
/// and an inherited WSL interop pipe makes a WSL caller wait for the daemon to exit.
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
    let mut cmdline: Vec<u16> = std::ffi::OsStr::new("\"")
        .encode_wide()
        .chain(exe.as_os_str().encode_wide())
        .chain("\" daemon\0".encode_utf16())
        .collect();
    // Off the WSL share, so the daemon does not keep a `\\wsl.localhost` directory open.
    let cwd = HSTRING::from(std::env::temp_dir().as_os_str());
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            None,
            PWSTR(cmdline.as_mut_ptr()),
            None,
            None,
            false,
            flags,
            None,
            &cwd,
            &si,
            &mut pi,
        )?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}
