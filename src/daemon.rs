//! The linch daemon: single writer of `state.json`. One worker thread owns
//! the `WinSys` and the state: it serves requests and, every second, closes
//! workspaces whose terminal window has gone. Pipe connections only do I/O.
use std::io::BufReader;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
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

/// Sends a request to the worker and waits for its reply. Cheap to clone and
/// callable from any thread.
pub type Dispatch = Arc<dyn Fn(Request) -> Response + Send + Sync>;

type Job = (Request, Sender<Response>);

/// Applies one request to `state`. Errors become `ok: false` responses.
/// List and Attach first close dead terminals; a failure there concerns other
/// workspaces, so it goes to `warn` and the request carries on (the worker's
/// tick retries it).
pub fn handle<W: WinSys>(
    state: &mut State,
    ws: &W,
    req: Request,
    warn: &mut dyn FnMut(String),
) -> Response {
    if matches!(req, Request::List | Request::Attach(_)) {
        if let Err(e) = close_dead_terminals(state, ws) {
            warn(format!("closing dead terminals: {e:#}"));
        }
    }
    let result = match req {
        Request::Ping => Ok(Response::ok("pong")),
        Request::Attach(a) => attach(state, ws, a, Utc::now())
            .map(|w| Response::ok(format!("Workspace \"{}\"", w.name))),
        Request::List => Ok(Response { ok: true, message: String::new(), state: Some(state.clone()) }),
        Request::Shutdown => Ok(Response::ok("linch daemon stopped")),
    };
    result.unwrap_or_else(|e| Response::err(format!("{e:#}")))
}

/// Runs the daemon until a `Shutdown` request. Returns `Ok(())` at once if
/// another daemon already serves `pipe`.
pub fn run<W: WinSys + Send + 'static>(ws: W, home: PathBuf, pipe: String) -> Result<()> {
    let log = log_path_in(&home);
    let Some(_lock) = InstanceLock::acquire(&pipe)? else {
        append_log(&log, &format!("another daemon already serves {pipe}; exiting"));
        return Ok(());
    };
    let result = serve(ws, &home, &pipe);
    if let Err(e) = &result {
        append_log(&log, &format!("fatal: {e:#}"));
    }
    result
}

fn serve<W: WinSys + Send + 'static>(ws: W, home: &Path, pipe: &str) -> Result<()> {
    let log = log_path_in(home);
    let (dispatch, worker) = spawn_worker(ws, home)?;
    let result = accept_loop(&dispatch, &log, pipe);
    // The last sender gone stops the worker if `Shutdown` did not.
    drop(dispatch);
    let _ = worker.join();
    append_log(&log, "stopped");
    result
}

/// Accepts connections until a `Shutdown` request has been answered.
fn accept_loop(dispatch: &Dispatch, log: &Path, pipe: &str) -> Result<()> {
    let listener = ListenerOptions::new()
        .name(pipe.to_fs_name::<GenericFilePath>()?)
        .create_sync()?;
    append_log(log, &format!("started on {pipe}"));
    let stopping = Arc::new(AtomicBool::new(false));
    for conn in listener.incoming() {
        if stopping.load(Ordering::SeqCst) {
            break;
        }
        match conn {
            Ok(c) => {
                let (d, log, pipe, stopping) =
                    (dispatch.clone(), log.to_path_buf(), pipe.to_string(), stopping.clone());
                // A thread per connection, so a client that never sends cannot wedge the daemon.
                thread::spawn(move || serve_conn(c, &d, &log, &pipe, &stopping));
            }
            Err(e) => {
                append_log(log, &format!("accept failed: {e}"));
                // Keeps a persistent accept failure from spinning and flooding the log.
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Ok(())
}

fn serve_conn(conn: Stream, dispatch: &Dispatch, log: &Path, pipe: &str, stopping: &AtomicBool) {
    let req: Request = match ipc::read_line(&mut BufReader::new(&conn)) {
        Ok(r) => r,
        Err(e) => return append_log(log, &format!("bad request: {e:#}")),
    };
    let shutdown = matches!(req, Request::Shutdown);
    let resp = dispatch(req);
    if let Err(e) = ipc::write_line(&mut &conn, &resp) {
        append_log(log, &format!("writing response failed: {e:#}"));
    }
    if shutdown {
        stopping.store(true, Ordering::SeqCst);
        // Wakes the accept loop so it sees `stopping`.
        if let Ok(name) = pipe.to_fs_name::<GenericFilePath>() {
            let _ = Stream::connect(name);
        }
    }
}

/// Starts the worker thread and waits for its startup (load, reconcile,
/// save). Startup errors are returned here.
fn spawn_worker<W: WinSys + Send + 'static>(
    ws: W,
    home: &Path,
) -> Result<(Dispatch, JoinHandle<()>)> {
    let (state_path, log) = (state_path_in(home), log_path_in(home));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let worker = thread::spawn(move || match Worker::start(ws, state_path, log) {
        Ok(w) => {
            let _ = ready_tx.send(Ok(()));
            w.run(job_rx);
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
        }
    });
    ready_rx.recv().map_err(|_| anyhow!("daemon worker died during startup"))??;
    let dispatch: Dispatch = Arc::new(move |req| {
        let stopping = || Response::err("linch daemon is stopping");
        let (tx, rx) = mpsc::channel();
        if job_tx.send((req, tx)).is_err() {
            return stopping();
        }
        rx.recv().unwrap_or_else(|_| stopping())
    });
    Ok((dispatch, worker))
}

/// Owns the `WinSys` and the state; every call into either happens on its thread.
struct Worker<W> {
    ws: W,
    state: State,
    state_path: PathBuf,
    log: PathBuf,
    /// Last watcher error, so a persistent failure is logged once.
    last_tick_err: Option<String>,
}

impl<W: WinSys> Worker<W> {
    fn start(ws: W, state_path: PathBuf, log: PathBuf) -> Result<Self> {
        let existed = state_path.exists();
        let mut state = state::load(&state_path)?;
        if existed && !state_path.exists() {
            append_log(&log, "state.json was unreadable; moved it to state.json.bad and started empty");
        }
        if let Err(e) = catch(|| reconcile(&mut state, &ws)).and_then(|r| r) {
            append_log(&log, &format!("startup reconcile failed: {e:#}"));
        }
        state::save(&state_path, &state)?;
        Ok(Worker { ws, state, state_path, log, last_tick_err: None })
    }

    /// Serves jobs until `Shutdown` or until every `Dispatch` is dropped,
    /// running `tick` every `WATCH_INTERVAL` even under a steady stream of jobs.
    fn run(mut self, jobs: Receiver<Job>) {
        let mut next_tick = Instant::now() + WATCH_INTERVAL;
        loop {
            let now = Instant::now();
            if now >= next_tick {
                self.tick();
                next_tick = now + WATCH_INTERVAL;
            }
            match jobs.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Ok((req, reply)) => {
                    let shutdown = matches!(req, Request::Shutdown);
                    let _ = reply.send(self.serve(req));
                    if shutdown {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn log(&self, msg: &str) {
        append_log(&self.log, msg);
    }

    fn save(&self) {
        if let Err(e) = state::save(&self.state_path, &self.state) {
            self.log(&format!("saving state failed: {e:#}"));
        }
    }

    /// Handles one request, saving if it changed the state (always on `Shutdown`).
    fn serve(&mut self, req: Request) -> Response {
        let label = describe(&req);
        let shutdown = matches!(req, Request::Shutdown);
        let before = self.state.clone();
        let mut warnings = Vec::new();
        let resp = catch(|| handle(&mut self.state, &self.ws, req, &mut |w| warnings.push(w)))
            .unwrap_or_else(|e| Response::err(format!("{e:#}")));
        for w in warnings {
            self.log(&format!("{label}: {w}"));
        }
        if shutdown || self.state != before {
            self.save();
        }
        let outcome = if resp.ok { "ok" } else { "error" };
        match resp.message.as_str() {
            "" => self.log(&format!("{label} -> {outcome}")),
            m => self.log(&format!("{label} -> {outcome}: {m}")),
        }
        resp
    }

    /// Closes workspaces whose terminal has gone and saves if that changed anything.
    fn tick(&mut self) {
        let before = self.state.clone();
        match catch(|| close_dead_terminals(&mut self.state, &self.ws)).and_then(|r| r) {
            Ok(closed) => {
                self.last_tick_err = None;
                for id in closed {
                    self.log(&format!("terminal gone; closed workspace {id}"));
                }
            }
            Err(e) => {
                let msg = format!("{e:#}");
                if self.last_tick_err.as_ref() != Some(&msg) {
                    self.log(&format!("watcher: {msg}"));
                }
                self.last_tick_err = Some(msg);
            }
        }
        if self.state != before {
            self.save();
        }
    }
}

/// Runs `f`, turning a panic into an error so one bad call cannot kill the worker.
fn catch<T>(f: impl FnOnce() -> T) -> Result<T> {
    panic::catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        let msg = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string payload".into());
        anyhow!("panicked: {msg}")
    })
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

        let r = handle(&mut s, &f, Request::Attach(req(100)), &mut |_| {});
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, r#"Workspace "xyz: a""#);

        let bad = handle(&mut s, &f, Request::Attach(req(200)), &mut |_| {});
        assert!(!bad.ok);
        assert!(bad.message.contains("Notepad"), "{}", bad.message);

        let r = handle(&mut s, &f, Request::List, &mut |_| {});
        assert!(r.ok);
        let listed = r.state.unwrap();
        assert_eq!(listed.workspaces.len(), 1);
        assert_eq!(listed.workspaces[0].name, "xyz: a");
        assert_eq!(listed.workspaces[0].status, Status::Live);

        assert_eq!(handle(&mut s, &f, Request::Ping, &mut |_| {}), Response::ok("pong"));
    }

    #[test]
    fn handle_list_removes_desktop_of_closed_terminal() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        assert!(handle(&mut s, &f, Request::Attach(req(100)), &mut |_| {}).ok);
        assert_eq!(f.desktop_count(), 2);

        f.close_window(100);
        let r = handle(&mut s, &f, Request::List, &mut |_| {});
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.state.unwrap().workspaces[0].status, Status::Closed);
        assert_eq!(f.desktop_count(), 1);
    }

    #[test]
    fn cleanup_failure_does_not_fail_list_or_attach() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        assert!(handle(&mut s, &f, Request::Attach(req(100)), &mut |_| {}).ok);
        let guid = s.workspaces[0].desktop_guid.clone().unwrap();
        f.close_window(100);
        f.fail_lookup(Some(&guid));

        let mut warnings = Vec::new();
        let r = handle(&mut s, &f, Request::List, &mut |w| warnings.push(w));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.state.unwrap().workspaces.len(), 1);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("injected lookup failure"), "{}", warnings[0]);

        f.add_window(101, TERMINAL_CLASS, &main);
        let mut other = req(101);
        other.project = "other".into();
        other.cwd = "/c/other".into();
        let r = handle(&mut s, &f, Request::Attach(other), &mut |w| warnings.push(w));
        assert!(r.ok, "{}", r.message);
        assert_eq!(warnings.len(), 2);
        assert_eq!(f.desktop_of_window(101), s.workspaces[1].desktop_guid);
        // Left for the tick to retry.
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert!(f.desktop_name_of(&guid).is_some());
    }

    #[test]
    fn handle_attach_removes_empty_desktop_of_dead_terminal() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        assert!(handle(&mut s, &f, Request::Attach(req(100)), &mut |_| {}).ok);
        let old = s.workspaces[0].desktop_guid.clone().unwrap();
        f.close_window(100);
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut other = req(101);
        other.cwd = "/c/other".into();
        assert!(handle(&mut s, &f, Request::Attach(other), &mut |_| {}).ok);
        assert_eq!(f.desktop_name_of(&old), None);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].desktop_guid, None);
    }
}
