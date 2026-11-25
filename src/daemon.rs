//! The linch daemon: single writer of `state.json`. Serves one request per
//! pipe connection and closes workspaces whose terminal window has gone.
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use chrono::{Local, Utc};
use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions, Stream};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

use crate::ipc::{self, Request, Response};
use crate::paths::{log_path_in, state_path_in};
use crate::state::{self, State};
use crate::winsys::WinSys;
use crate::workspace::{attach, close_dead_terminals, reconcile};

const WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// Applies one request to `state`. Errors become `ok: false` responses.
pub fn handle<W: WinSys>(state: &mut State, ws: &W, req: Request) -> Response {
    let result = match req {
        Request::Ping => Ok(Response::ok("pong")),
        Request::Attach(a) => attach(state, ws, a, Utc::now())
            .map(|w| Response::ok(format!("Workspace \"{}\"", w.name))),
        Request::List => close_dead_terminals(state, ws).map(|_| Response {
            ok: true,
            message: String::new(),
            state: Some(state.clone()),
        }),
        Request::Shutdown => Ok(Response::ok("linch daemon stopped")),
    };
    result.unwrap_or_else(|e| Response::err(format!("{e:#}")))
}

/// Runs the daemon until a `Shutdown` request. Returns `Ok(())` at once if
/// another daemon already serves `pipe`.
pub fn run<W: WinSys + Send + Sync + 'static>(ws: W, home: PathBuf, pipe: String) -> Result<()> {
    let log = log_path_in(&home);
    let Some(_lock) = InstanceLock::acquire(&pipe)? else {
        append_log(&log, &format!("another daemon already serves {pipe}; exiting"));
        return Ok(());
    };
    let result = serve(ws, &home, pipe);
    if let Err(e) = &result {
        append_log(&log, &format!("fatal: {e:#}"));
    }
    result
}

fn serve<W: WinSys + Send + Sync + 'static>(ws: W, home: &Path, pipe: String) -> Result<()> {
    let state_path = state_path_in(home);
    let log = log_path_in(home);
    let existed = state_path.exists();
    let mut state = state::load(&state_path)?;
    if existed && !state_path.exists() {
        append_log(&log, "state.json was unreadable; moved it to state.json.bad and started empty");
    }
    if let Err(e) = reconcile(&mut state, &ws) {
        append_log(&log, &format!("startup reconcile failed: {e:#}"));
    }
    state::save(&state_path, &state)?;

    let listener = ListenerOptions::new()
        .name(pipe.as_str().to_fs_name::<GenericFilePath>()?)
        .create_sync()?;
    let d = Arc::new(Daemon {
        ws,
        state: Mutex::new(state),
        state_path,
        log,
        pipe,
        stopping: AtomicBool::new(false),
    });
    d.log(&format!("started on {}", d.pipe));

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let watcher = thread::spawn({
        let d = d.clone();
        move || d.watch(stop_rx)
    });
    for conn in listener.incoming() {
        if d.stopping.load(Ordering::SeqCst) {
            break;
        }
        match conn {
            Ok(c) => {
                let d = d.clone();
                // A thread per connection, so a client that never sends cannot wedge the daemon.
                thread::spawn(move || d.serve_conn(c));
            }
            Err(e) => {
                d.log(&format!("accept failed: {e}"));
                // Keeps a persistent accept failure from spinning and flooding the log.
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    drop(stop_tx);
    let _ = watcher.join();
    d.log("stopped");
    Ok(())
}

struct Daemon<W> {
    ws: W,
    state: Mutex<State>,
    state_path: PathBuf,
    log: PathBuf,
    pipe: String,
    stopping: AtomicBool,
}

impl<W: WinSys> Daemon<W> {
    fn log(&self, msg: &str) {
        append_log(&self.log, msg);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, state: &State) {
        if let Err(e) = state::save(&self.state_path, state) {
            self.log(&format!("saving state failed: {e:#}"));
        }
    }

    fn serve_conn(&self, conn: Stream) {
        let req: Request = match ipc::read_line(&mut BufReader::new(&conn)) {
            Ok(r) => r,
            Err(e) => return self.log(&format!("bad request: {e:#}")),
        };
        let label = describe(&req);
        let shutdown = matches!(req, Request::Shutdown);
        let resp = {
            let mut st = self.lock();
            let before = st.clone();
            let resp = handle(&mut st, &self.ws, req);
            if shutdown || *st != before {
                self.save(&st);
            }
            resp
        };
        let outcome = if resp.ok { "ok" } else { "error" };
        match resp.message.as_str() {
            "" => self.log(&format!("{label} -> {outcome}")),
            m => self.log(&format!("{label} -> {outcome}: {m}")),
        }
        if let Err(e) = ipc::write_line(&mut &conn, &resp) {
            self.log(&format!("writing response failed: {e:#}"));
        }
        if shutdown {
            self.stopping.store(true, Ordering::SeqCst);
            // Wakes the accept loop so it sees `stopping`.
            if let Ok(name) = self.pipe.as_str().to_fs_name::<GenericFilePath>() {
                let _ = Stream::connect(name);
            }
        }
    }

    /// Every `WATCH_INTERVAL` until `stop` disconnects: closes workspaces
    /// whose terminal has gone and saves if that changed anything.
    fn watch(&self, stop: Receiver<()>) {
        let mut last_err = None;
        while let Err(RecvTimeoutError::Timeout) = stop.recv_timeout(WATCH_INTERVAL) {
            let mut st = self.lock();
            let before = st.clone();
            match close_dead_terminals(&mut st, &self.ws) {
                Ok(closed) => {
                    last_err = None;
                    for id in closed {
                        self.log(&format!("terminal gone; closed workspace {id}"));
                    }
                }
                Err(e) => {
                    // Logged once per distinct error so a persistent failure does not flood the log.
                    let msg = format!("{e:#}");
                    if last_err.as_ref() != Some(&msg) {
                        self.log(&format!("watcher: {msg}"));
                    }
                    last_err = Some(msg);
                }
            }
            if *st != before {
                self.save(&st);
            }
        }
    }
}

fn describe(req: &Request) -> String {
    match req {
        Request::Ping => "ping".into(),
        Request::Attach(a) => format!("attach hwnd={} project={:?}", a.hwnd, a.project),
        Request::List => "list".into(),
        Request::Shutdown => "shutdown".into(),
    }
}

fn append_log(path: &Path, msg: &str) {
    use std::io::Write;
    let line = format!("{} {msg}\n", Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 64-bit FNV-1a: stable across Rust versions, unlike `DefaultHasher`.
fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// Named mutex `Local\linch-daemon-<hash of pipe>`; held while the daemon runs.
struct InstanceLock(HANDLE);

impl InstanceLock {
    /// `None` if another process or thread already holds it.
    fn acquire(pipe: &str) -> Result<Option<Self>> {
        let name = HSTRING::from(format!(r"Local\linch-daemon-{:016x}", fnv1a(pipe)));
        let h = unsafe { CreateMutexW(None, false, &name) }?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(h);
            }
            return Ok(None);
        }
        Ok(Some(InstanceLock(h)))
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Status;
    use crate::winsys::FakeWinSys;
    use crate::workspace::{AttachRequest, TERMINAL_CLASS};

    fn req(hwnd: i64) -> AttachRequest {
        AttachRequest {
            hwnd,
            project: "xyz".into(),
            session_name: Some("a".into()),
            cwd: "/c/xyz".into(),
            distro: "Debian".into(),
            git: None,
            claude_session_id: None,
            wt_session: None,
        }
    }

    #[test]
    fn handle_attach_then_list_returns_workspace() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        f.add_window(200, "Notepad", &main);
        let mut s = State::default();

        let r = handle(&mut s, &f, Request::Attach(req(100)));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, r#"Workspace "xyz: a""#);

        let bad = handle(&mut s, &f, Request::Attach(req(200)));
        assert!(!bad.ok);
        assert!(bad.message.contains("Notepad"), "{}", bad.message);

        let r = handle(&mut s, &f, Request::List);
        assert!(r.ok);
        let listed = r.state.unwrap();
        assert_eq!(listed.workspaces.len(), 1);
        assert_eq!(listed.workspaces[0].name, "xyz: a");
        assert_eq!(listed.workspaces[0].status, Status::Live);

        assert_eq!(handle(&mut s, &f, Request::Ping), Response::ok("pong"));
    }

    #[test]
    fn handle_list_removes_desktop_of_closed_terminal() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        assert!(handle(&mut s, &f, Request::Attach(req(100))).ok);
        assert_eq!(f.desktop_count(), 2);

        f.close_window(100);
        let r = handle(&mut s, &f, Request::List);
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.state.unwrap().workspaces[0].status, Status::Closed);
        assert_eq!(f.desktop_count(), 1);
    }
}
