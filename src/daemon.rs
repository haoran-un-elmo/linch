//! The linch daemon: single writer of `state.json`. One worker thread owns
//! the `WinSys` and the state: it serves requests and, every second, syncs
//! with the windows (see `sync`), closing workspaces whose terminal has gone.
//! After each, it marks the current desktop's colour (see `Worker::mark`).
//! Pipe connections and the optional UI thread reach it only through `Dispatch`.
use std::collections::HashSet;
use std::io::BufReader;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Local, Utc};
use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions, Stream};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

use crate::accent;
use crate::browser::{browser, open_link};
use crate::close::close;
use crate::colour;
use crate::config::{self, Config, Marking, NamingMode};
use crate::ipc::{self, Request, Response};
use crate::palette::{self, Target};
use crate::paths::{log_path, log_path_in, state_path_in};
use crate::move_window::{move_to_first_desktop, move_window};
use crate::new_workspace::new_workspace;
use crate::restore::{restore_with, Launched, RestoreTimeouts};
use crate::state::{self, Accent, State, Status};
use crate::wallpaper;
use crate::winsys::WinSys;
use crate::workspace::{
    attach, close_dead_terminals, reconcile, rename_session, rename_workspace,
};

const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// Reply to a hook attach from a terminal left behind by `linch close`.
const DETACHED_IGNORED: &str = "ignored: terminal was closed with linch close";

/// Sends a request to the worker and waits for its reply. Cheap to clone and
/// callable from any thread except the worker's own (it would deadlock). The
/// caller blocks without pumping messages, so the worker must never send
/// messages to this process's windows (`RealWinSys` skips them).
pub type Dispatch = Arc<dyn Fn(Request) -> Response + Send + Sync>;

/// The UI thread body, given its own `Dispatch`.
pub type Ui = Box<dyn FnOnce(Dispatch) + Send>;

type Job = (Request, Sender<Response>);

static HOTKEY_STATUS: Mutex<Option<String>> = Mutex::new(None);

/// Records the hotkey registration outcome for `status`.
pub fn set_hotkey_status(s: String) {
    *HOTKEY_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
}

/// The last `set_hotkey_status` value, or `not started`.
pub fn hotkey_status() -> String {
    let s = HOTKEY_STATUS.lock().unwrap_or_else(|e| e.into_inner());
    s.clone().unwrap_or_else(|| "not started".into())
}

/// Appends a timestamped line to the daemon log (`daemon.log` in the linch home).
pub fn log(msg: &str) {
    append_log(&log_path(), msg);
}

/// Brings `state` in line with the live windows. Until a `reconcile` has
/// succeeded (`synced`), only `reconcile` runs, retried until the desktops can
/// be read. It is the one-time startup pass that also removes the empty
/// desktops of closed workspaces; its log lines go to `warn`. Returns the ids
/// closed.
fn sync<W: WinSys>(
    state: &mut State,
    ws: &W,
    synced: &mut bool,
    warn: &mut dyn FnMut(String),
) -> Result<Vec<String>> {
    if *synced {
        return close_dead_terminals(state, ws).context("closing dead terminals");
    }
    for w in reconcile(state, ws).context("reconcile")? {
        warn(w);
    }
    *synced = true;
    Ok(Vec::new())
}

/// Applies one request to `state`; errors become `ok: false` responses.
/// Requests that touch workspaces first `sync` (`synced` as there); a failure
/// there goes to `warn` and the request carries on. Requests that open windows
/// wait per `timeouts`. `naming` limits hook renames. A hook `Attach` from a
/// detached terminal is a no-op. `Color` (polled by status lines) is read-only
/// and skips the sync. The worker answers `Status` itself.
pub fn handle<W: WinSys>(
    state: &mut State,
    ws: &W,
    req: Request,
    timeouts: RestoreTimeouts,
    naming: NamingMode,
    synced: &mut bool,
    warn: &mut dyn FnMut(String),
) -> Response {
    if !matches!(req, Request::Ping | Request::Shutdown | Request::Status | Request::Color { .. }) {
        if let Err(e) = sync(state, ws, synced, warn) {
            warn(format!("{e:#}"));
        }
    }
    let result = match req {
        Request::Ping => Ok(Response::ok("pong")),
        Request::Attach(a) if a.from_hook && state.detached_hwnds.contains(&a.hwnd) => {
            Ok(Response::ok(DETACHED_IGNORED))
        }
        Request::Attach(a) => {
            let before = ws.current_desktop().ok();
            attach(state, ws, a, Utc::now(), naming).map(|w| Response {
                switched_to: (w.desktop_guid != before).then(|| w.name.clone()),
                ..Response::ok(format!("Workspace \"{}\"", w.name))
            })
        }
        Request::List => Ok(Response { state: Some(state.clone()), ..Response::ok("") }),
        Request::Shutdown => Ok(Response::ok("linch daemon stopped")),
        Request::Entries => ws.desktops().map(|d| {
            let mut entries = palette::entries(state, &d);
            let started = std::time::Instant::now();
            // The worker logs this message, so never put titles in it.
            let message = match ws.window_list() {
                Ok(windows) => {
                    palette::add_windows(&mut entries, state, &windows);
                    format!("{} windows in {:?}", windows.len(), started.elapsed())
                }
                Err(e) => {
                    warn(format!("window list: {e:#}"));
                    String::new()
                }
            };
            if let Ok(guid) = ws.current_desktop() {
                palette::mark_current(&mut entries, state, &guid);
            }
            if let Some(prev) = state.previous_desktop(&d).map(str::to_string) {
                palette::mark_previous(&mut entries, state, &prev);
            }
            Response { entries: Some(entries), ..Response::ok(message) }
        }),
        Request::Activate(t) => activate(state, ws, &t, Utc::now(), timeouts, warn),
        Request::Go { query } => go(state, ws, &query, Utc::now(), timeouts, warn),
        Request::Restore { id } => restore(state, ws, &id, Utc::now(), timeouts, warn),
        Request::NewWorkspace { hwnd } => {
            new_workspace(state, ws, hwnd, Utc::now(), timeouts).map(|w| {
                if let Some(h) = w.terminal_hwnd {
                    focus_terminal(ws, h, &w.id, warn);
                }
                // The name comes from a window title; the worker logs the message.
                Response { message: format!("workspace {}", w.id), ..switched(w.name, w.terminal_hwnd) }
            })
        }
        Request::Browser { hwnd, urls } => browser(state, ws, hwnd, &urls, timeouts, warn)
            .map(|w| Response::ok(format!("Opened in \"{}\"", w.name))),
        Request::Close { hwnd, query, all, id } => {
            close(state, ws, hwnd, query.as_deref(), id.as_deref(), all)
                .map(|w| Response::ok(format!("Closed \"{}\"", w.name)))
        }
        Request::MoveWindow { hwnd, id } => move_window(state, ws, hwnd, &id).map(|w| {
            if let Err(e) = ws.focus_window(hwnd) {
                warn(format!("focusing moved window {hwnd}: {e:#}"));
            }
            switched(w.name, Some(hwnd))
        }),
        Request::MoveToFirstDesktop { hwnd } => move_to_first_desktop(state, ws, hwnd).map(|label| {
            if let Err(e) = ws.focus_window(hwnd) {
                warn(format!("focusing moved window {hwnd}: {e:#}"));
            }
            switched(label, Some(hwnd))
        }),
        Request::Open { url } => match open_link(state, ws, &url, timeouts, warn) {
            Ok(Some(w)) => Ok(Response::ok(format!("Opened in \"{}\"", w.name))),
            Ok(None) => Ok(Response::ok("Opened in Chrome")),
            // Chrome has the link; a not-ok reply would make the client open it again.
            Err(e) if e.is::<Launched>() => {
                warn(format!("Chrome window not tracked: {e:#}"));
                Ok(Response::ok(format!("Opened in Chrome (window not tracked: {e:#})")))
            }
            Err(e) => Err(e),
        },
        Request::Rename { claude_session_id, session_name } => {
            rename_session(state, ws, &claude_session_id, &session_name, naming)
                .map(|w| Response::ok(w.map(|w| w.name).unwrap_or_default()))
        }
        Request::Color { claude_session_id } => {
            color_of(state, ws, claude_session_id.as_deref()).map(Response::ok)
        }
        Request::RenameWorkspace { id, name } => {
            rename_workspace(state, ws, &id, &name).map(|w| Response::ok(w.name))
        }
        Request::Status => Err(anyhow!("status is answered by the daemon worker")),
    };
    result.unwrap_or_else(|e| Response::err(format!("{e:#}")))
}

/// `#RRGGBB <family> <name>` (dark value) for the workspace running Claude session
/// `session`; with no session, for the workspace on the current desktop.
fn color_of<W: WinSys>(state: &State, ws: &W, session: Option<&str>) -> Result<String> {
    let found = match session {
        // A session outside every workspace must not show whatever desktop is on screen.
        Some(id) => state
            .workspaces
            .iter()
            .find(|w| w.status == Status::Live && w.claude_session_id.as_deref() == Some(id))
            .and_then(colour::of),
        None => ws.current_desktop().ok().and_then(|guid| colour::on_desktop(state, &guid)),
    };
    let c = found.ok_or_else(|| anyhow!("no workspace"))?;
    Ok(format!("#{:06X} {} {}", c.dark, c.family, c.name))
}

/// Switches to the target's desktop. A live workspace also gets its terminal
/// focused (a refusal is only a warning) and `last_active` bumped. A closed
/// workspace is restored: its terminal is gone, even if its desktop survived.
/// The response names the desktop and the window to focus there (see `switched`).
fn activate<W: WinSys>(
    state: &mut State,
    ws: &W,
    target: &Target,
    now: DateTime<Utc>,
    timeouts: RestoreTimeouts,
    warn: &mut dyn FnMut(String),
) -> Result<Response> {
    let id = match target {
        Target::Window { hwnd } => {
            return Ok(Response { focus_hwnd: Some(*hwnd), ..Response::ok("window") });
        }
        Target::Desktop { guid } => return activate_desktop(ws, guid, warn),
        Target::Workspace { id } => id,
    };
    let Some(w) = state.workspaces.iter_mut().find(|w| &w.id == id) else {
        bail!("no such workspace");
    };
    if w.status == Status::Closed {
        return restore(state, ws, id, now, timeouts, warn);
    }
    let Some(guid) = w.desktop_guid.clone() else {
        bail!("workspace {:?} has no desktop", w.name);
    };
    ws.switch_to(&guid)?;
    if let Some(h) = w.terminal_hwnd {
        focus_terminal(ws, h, &w.name, warn);
    }
    w.last_active = now;
    Ok(switched(w.name.clone(), w.terminal_hwnd))
}

/// Switches to unmanaged desktop `guid`. Focus goes to its topmost window
/// that is not minimised, as Windows itself would pick; none (or a failed
/// lookup, only a warning) leaves the desktop itself to focus.
fn activate_desktop<W: WinSys>(
    ws: &W,
    guid: &str,
    warn: &mut dyn FnMut(String),
) -> Result<Response> {
    let desktops = ws.desktops()?;
    let Some(i) = desktops.iter().position(|d| d.guid == guid) else {
        bail!("no such desktop");
    };
    ws.switch_to(guid)?;
    let focus = match ws.windows_on_desktop(guid) {
        Ok(hs) => hs.into_iter().find(|&h| !ws.is_minimized(h)),
        Err(e) => {
            warn(format!("listing windows to focus: {e:#}"));
            None
        }
    };
    Ok(switched(palette::desktop_label(i, &desktops[i]), focus))
}

/// A successful switch to desktop `name`, `focus` to be focused there; the
/// name is also the message.
fn switched(name: String, focus: Option<i64>) -> Response {
    Response { switched_to: Some(name.clone()), focus_hwnd: focus, ..Response::ok(name) }
}

/// Restores closed workspace `id` and focuses its new terminal.
fn restore<W: WinSys>(
    state: &mut State,
    ws: &W,
    id: &str,
    now: DateTime<Utc>,
    timeouts: RestoreTimeouts,
    warn: &mut dyn FnMut(String),
) -> Result<Response> {
    let w = restore_with(state, ws, id, now, timeouts, warn)?;
    if let Some(h) = w.terminal_hwnd {
        focus_terminal(ws, h, &w.name, warn);
    }
    Ok(switched(w.name, w.terminal_hwnd))
}

/// Focuses terminal `hwnd` of workspace `name`; a refusal is only a warning.
fn focus_terminal<W: WinSys>(ws: &W, hwnd: i64, name: &str, warn: &mut dyn FnMut(String)) {
    if let Err(e) = ws.focus_window(hwnd) {
        warn(format!("focusing terminal of {name:?}: {e:#}"));
    }
}

/// Activates the first palette entry matching `query`; its title is the message.
fn go<W: WinSys>(
    state: &mut State,
    ws: &W,
    query: &str,
    now: DateTime<Utc>,
    timeouts: RestoreTimeouts,
    warn: &mut dyn FnMut(String),
) -> Result<Response> {
    let entries = palette::entries(state, &ws.desktops()?);
    let Some(first) = palette::rank(&entries, query).into_iter().next() else {
        bail!("no workspace matches \"{query}\"");
    };
    let resp = activate(state, ws, &first.target, now, timeouts, warn)?;
    Ok(Response { message: first.title, ..resp })
}

fn status_message(state_path: &Path) -> String {
    format!(
        "daemon pid {}, hotkey: {}, state: {}",
        std::process::id(),
        hotkey_status(),
        state_path.display()
    )
}

/// Runs the daemon until a `Shutdown` request. Returns `Ok(())` at once if
/// another daemon already serves `pipe`.
pub fn run<W: WinSys + Send + 'static>(ws: W, home: PathBuf, pipe: String) -> Result<()> {
    run_with(ws, home, pipe, None)
}

/// `run`, plus `ui` (if any) started on its own thread once the worker is up,
/// with a `Dispatch` to it. The UI thread is not joined: it ends with the process.
pub fn run_with<W: WinSys + Send + 'static>(
    ws: W,
    home: PathBuf,
    pipe: String,
    ui: Option<Ui>,
) -> Result<()> {
    let log = log_path_in(&home);
    log_panics(&log);
    let Some(_lock) = InstanceLock::acquire(&pipe)? else {
        append_log(&log, &format!("another daemon already serves {pipe}; exiting"));
        return Ok(());
    };
    let result = serve(ws, &home, &pipe, ui);
    if let Err(e) = &result {
        append_log(&log, &format!("fatal: {e:#}"));
    }
    result
}

/// Logs every panic in the process to `log` (the first daemon's, if several
/// run in one process), then runs the previous hook. Skips logging once the
/// log's directory is gone, rather than recreate it.
fn log_panics(log: &Path) {
    static ONCE: Once = Once::new();
    let log = log.to_path_buf();
    ONCE.call_once(move || {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if log.parent().is_some_and(Path::exists) {
                let name = thread::current().name().unwrap_or("?").to_string();
                append_log(&log, &format!("panic in thread {name:?}: {info}"));
            }
            previous(info);
        }));
    });
}

fn serve<W: WinSys + Send + 'static>(ws: W, home: &Path, pipe: &str, ui: Option<Ui>) -> Result<()> {
    let log = log_path_in(home);
    let (dispatch, worker) = spawn_worker(ws, home)?;
    if let Some(ui) = ui {
        let d = dispatch.clone();
        thread::Builder::new().name("ui".into()).spawn(move || ui(d))?;
    }
    let result = accept_loop(&dispatch, &log, pipe);
    if result.is_err() {
        // The UI thread's `Dispatch` would otherwise keep the worker alive.
        let _ = dispatch(Request::Shutdown);
    }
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
    /// Whether a `reconcile` has succeeded; see `sync`.
    synced: bool,
    timeouts: RestoreTimeouts,
    /// Last watcher error, so a persistent failure is logged once.
    last_tick_err: Option<String>,
    /// Last `config.json` warning logged, so a persistent one is logged once.
    last_config_warning: Option<String>,
    /// Desktop and light mode the accent was last set for; see `accent::follow`.
    applied: Option<(String, bool)>,
    /// Marking handled by the last successful `mark`; `None` until then.
    last_marking: Option<Marking>,
    /// Last marking error, so a persistent one is logged once.
    last_mark_err: Option<String>,
    /// `(desktop guid, light mode)` pairs whose wallpaper `wallpaper::ensure` has set.
    wallpapers_done: HashSet<(String, bool)>,
}

impl<W: WinSys> Worker<W> {
    fn start(ws: W, state_path: PathBuf, log: PathBuf) -> Result<Self> {
        let existed = state_path.exists();
        let mut state = state::load(&state_path)?;
        if existed && !state_path.exists() {
            append_log(&log, "state.json was unreadable; moved it to state.json.bad and started empty");
        }
        // Explorer's virtual-desktop service may not be up yet at logon; `sync` retries.
        let synced = match catch(|| reconcile(&mut state, &ws)).and_then(|r| r) {
            Ok(lines) => {
                for l in lines {
                    append_log(&log, &format!("startup reconcile: {l}"));
                }
                true
            }
            Err(e) => {
                append_log(&log, &format!("startup reconcile failed: {e:#}"));
                false
            }
        };
        colour::assign_missing(&mut state);
        // Records the user's accent before anything sets it; a failure shows up in `mark`.
        let own = state.own_accent;
        let _ = catch(|| accent::capture_own(&mut state, &ws));
        if let Some(l) = own_accent_change(own, state.own_accent) {
            append_log(&log, &l);
        }
        state::save(&state_path, &state)?;
        let timeouts = RestoreTimeouts::default();
        Ok(Worker {
            ws,
            state,
            state_path,
            log,
            synced,
            timeouts,
            last_tick_err: None,
            last_config_warning: None,
            applied: None,
            last_marking: None,
            last_mark_err: None,
            wallpapers_done: HashSet::new(),
        })
    }

    /// Serves jobs until `Shutdown` or until every `Dispatch` is dropped
    /// (then puts the user's accent back and saves, as `Shutdown` does),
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
                Err(RecvTimeoutError::Disconnected) => {
                    self.unmark();
                    self.save();
                    return;
                }
            }
        }
    }

    fn log(&self, msg: &str) {
        append_log(&self.log, msg);
    }

    fn log_if_newly_synced(&self, was: bool) {
        if !was && self.synced {
            self.log("reconciled with the desktops");
        }
    }

    fn save(&self) {
        if let Err(e) = state::save(&self.state_path, &self.state) {
            self.log(&format!("saving state failed: {e:#}"));
        }
    }

    /// Loads `config.json`, logging a warning about it once while it persists.
    fn config(&mut self) -> Config {
        let (config, warning) = config::load_checked(self.state_path.parent().unwrap_or(Path::new(".")));
        if warning != self.last_config_warning {
            if let Some(w) = &warning {
                self.log(w);
            }
            self.last_config_warning = warning;
        }
        config
    }

    /// Shows the current desktop's workspace colour per `marking`. `Accent`
    /// follows the desktop; `Wallpaper` sets solid-colour wallpapers; any
    /// non-`Accent` marking first puts the user's accent back if `Accent` was
    /// (or may have been, at startup) in effect.
    fn mark(&mut self, marking: Marking) {
        let own = self.state.own_accent;
        let result = match marking {
            Marking::Accent => {
                let (st, ws, applied, path) = (&mut self.state, &self.ws, &mut self.applied, &self.state_path);
                catch(|| accent::follow(st, ws, applied, &mut |s| state::save(path, s))).and_then(|r| r)
            }
            Marking::Wallpaper => self.restore_accent_if_leaving().and_then(|()| {
                let dir = self.state_path.parent().unwrap_or(Path::new("")).join("wallpapers");
                let (state, ws, done) = (&self.state, &self.ws, &mut self.wallpapers_done);
                catch(|| wallpaper::ensure(state, ws, &dir, done)).and_then(|r| r)
            }),
            Marking::None => self.restore_accent_if_leaving(),
        };
        match result {
            Ok(()) => {
                self.last_marking = Some(marking);
                self.last_mark_err = None;
            }
            Err(e) => self.mark_failed(e),
        }
        self.log_own_accent_change(own);
    }

    fn log_own_accent_change(&self, before: Option<Accent>) {
        if let Some(l) = own_accent_change(before, self.state.own_accent) {
            self.log(&l);
        }
    }

    /// Puts the user's accent back if `Accent` was (or may have been, at
    /// startup) the last marking.
    fn restore_accent_if_leaving(&mut self) -> Result<()> {
        if matches!(self.last_marking, None | Some(Marking::Accent)) {
            self.restore_accent()
        } else {
            Ok(())
        }
    }

    /// `accent::restore_own`; the next `follow` sets the accent afresh.
    fn restore_accent(&mut self) -> Result<()> {
        self.applied = None;
        let (st, ws, path) = (&mut self.state, &self.ws, &self.state_path);
        catch(|| accent::restore_own(st, ws, &mut |s| state::save(path, s))).and_then(|r| r)
    }

    /// Puts the user's accent back as the worker stops, whatever the marking:
    /// it may have left `Accent` since the last tick.
    fn unmark(&mut self) {
        let own = self.state.own_accent;
        if let Err(e) = self.restore_accent() {
            self.mark_failed(e);
        }
        self.log_own_accent_change(own);
    }

    /// Notes the current desktop in the state, so the desktop history follows every switch.
    fn see_current_desktop(&mut self) {
        if let Ok(guid) = self.ws.current_desktop() {
            self.state.see_desktop(&guid);
        }
    }

    fn mark_failed(&mut self, e: anyhow::Error) {
        let msg = format!("{e:#}");
        if self.last_mark_err.as_ref() != Some(&msg) {
            self.log(&format!("marking: {msg}"));
        }
        self.last_mark_err = Some(msg);
    }

    /// Handles one request, then marks the desktop (on `Shutdown`, puts the
    /// user's accent back instead). Saves if the state changed (always on
    /// `Shutdown`), toasts a desktop switch, and logs the outcome (for
    /// `Color`, only a failure).
    fn serve(&mut self, req: Request) -> Response {
        let label = describe(&req);
        let shutdown = matches!(req, Request::Shutdown);
        // Status lines poll `linch color` on every update; logging each success floods the log.
        let quiet = matches!(req, Request::Color { .. });
        let before = self.state.clone();
        let mut warnings = Vec::new();
        let was_synced = self.synced;
        let config = self.config();
        self.see_current_desktop();
        let resp = match req {
            Request::Status => Response::ok(status_message(&self.state_path)),
            req => catch(|| {
                let (state, ws, t) = (&mut self.state, &self.ws, self.timeouts);
                let naming = config.naming;
                handle(state, ws, req, t, naming, &mut self.synced, &mut |w| warnings.push(w))
            })
            .unwrap_or_else(|e| Response::err(format!("{e:#}"))),
        };
        for w in warnings {
            self.log(&format!("{label}: {w}"));
        }
        self.log_if_newly_synced(was_synced);
        self.see_current_desktop();
        if !shutdown {
            self.mark(config.marking);
        } else {
            self.unmark();
        }
        if shutdown || self.state != before {
            self.save();
        }
        if let Some(name) = &resp.switched_to {
            let guid = self.ws.current_desktop().ok();
            let (colour, path) = guid.map_or((None, None), |g| palette::toast_info(&self.state, &g));
            palette::toast::notify(name, colour, path.as_deref());
        }
        let outcome = if resp.ok { "ok" } else { "error" };
        match resp.message.as_str() {
            _ if quiet && resp.ok => {}
            "" => self.log(&format!("{label} -> {outcome}")),
            m => self.log(&format!("{label} -> {outcome}: {m}")),
        }
        resp
    }

    /// `sync`s (closing workspaces whose terminal has gone), marks the
    /// desktop, and saves if either changed anything.
    fn tick(&mut self) {
        let config = self.config();
        let before = self.state.clone();
        let was_synced = self.synced;
        let mut warnings = Vec::new();
        let outcome = catch(|| sync(&mut self.state, &self.ws, &mut self.synced, &mut |w| warnings.push(w)))
            .and_then(|r| r);
        for w in warnings {
            self.log(&format!("watcher: {w}"));
        }
        match outcome {
            Ok(closed) => {
                self.last_tick_err = None;
                self.log_if_newly_synced(was_synced);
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
        for name in state::expire_closed(&mut self.state, Utc::now(), config.closed_ttl_days) {
            self.log(&format!("expired closed workspace {name:?}"));
        }
        self.see_current_desktop();
        self.mark(config.marking);
        if self.state != before {
            self.save();
        }
    }
}

/// The log line for a change of `State.own_accent`, if it changed. Only the
/// `accent` field counts: Windows may reshade the start colour on its own.
fn own_accent_change(before: Option<Accent>, after: Option<Accent>) -> Option<String> {
    match after {
        Some(a) if before.map(|b| b.accent) != Some(a.accent) => {
            Some(format!("accent: user's accent is now #{:06X}", a.accent))
        }
        _ => None,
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
        Request::Attach(a) => format!(
            "attach hwnd={} project={:?}{}",
            a.hwnd,
            a.project,
            if a.from_hook { " (hook)" } else { "" }
        ),
        Request::List => "list".into(),
        Request::Shutdown => "shutdown".into(),
        Request::Entries => "entries".into(),
        Request::Activate(Target::Workspace { id }) => format!("activate workspace {id}"),
        Request::Activate(Target::Desktop { guid }) => format!("activate desktop {guid}"),
        Request::Activate(Target::Window { hwnd }) => format!("activate window {hwnd}"),
        Request::Go { query } => format!("go {query:?}"),
        Request::Status => "status".into(),
        Request::Rename { claude_session_id, .. } => format!("rename {claude_session_id}"),
        Request::RenameWorkspace { id, .. } => format!("rename workspace {id}"),
        Request::Color { claude_session_id } => format!("color session={claude_session_id:?}"),
        Request::Restore { id } => format!("restore workspace {id}"),
        Request::Browser { hwnd, urls } => format!("browser hwnd={hwnd} {urls:?}"),
        Request::Close { hwnd, query, all, id } => {
            format!("close hwnd={hwnd:?} query={query:?} id={id:?}{}", if *all { " --all" } else { "" })
        }
        Request::MoveWindow { hwnd, id } => format!("move window {hwnd} to {id}"),
        Request::MoveToFirstDesktop { hwnd } => format!("move window {hwnd} to the first desktop"),
        Request::Open { url } => format!("open {url:?}"),
        Request::NewWorkspace { hwnd } => format!("new workspace from window {hwnd}"),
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
    use crate::palette::EntryKind;
    use crate::state::Accent;
    use crate::winsys::FakeWinSys;
    use crate::workspace::{AttachRequest, TERMINAL_CLASS};

    const FAST: RestoreTimeouts = RestoreTimeouts {
        terminal: Duration::from_millis(20),
        chrome: Duration::from_millis(20),
        poll: Duration::from_millis(1),
    };

    fn req(hwnd: i64) -> AttachRequest {
        AttachRequest {
            hwnd,
            project: "xyz".into(),
            session_name: Some("a".into()),
            cwd: "/c/xyz".into(),
            distro: "Debian".into(),
            shell: Default::default(),
            git: None,
            claude_session_id: None,
            wt_session: None,
            from_hook: false,
            named: false,
        }
    }

    #[test]
    fn handle_attach_then_list_returns_workspace() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        f.add_window(200, "Notepad", &main);
        let mut s = State::default();

        let r = handle(&mut s, &f, Request::Attach(req(100)), FAST, NamingMode::Manual, &mut true, &mut |_| {});
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, r#"Workspace "xyz: a""#);

        let bad = handle(&mut s, &f, Request::Attach(req(200)), FAST, NamingMode::Manual, &mut true, &mut |_| {});
        assert!(!bad.ok);
        assert!(bad.message.contains("Notepad"), "{}", bad.message);

        let r = handle(&mut s, &f, Request::List, FAST, NamingMode::Manual, &mut true, &mut |_| {});
        assert!(r.ok);
        let listed = r.state.unwrap();
        assert_eq!(listed.workspaces.len(), 1);
        assert_eq!(listed.workspaces[0].name, "xyz: a");
        assert_eq!(listed.workspaces[0].status, Status::Live);

        assert_eq!(h(&mut s, &f, Request::Ping), Response::ok("pong"));
    }

    #[test]
    fn handle_list_removes_desktop_of_closed_terminal() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        assert!(handle(&mut s, &f, Request::Attach(req(100)), FAST, NamingMode::Manual, &mut true, &mut |_| {}).ok);
        assert_eq!(f.desktop_count(), 2);

        f.remove_window(100);
        let r = handle(&mut s, &f, Request::List, FAST, NamingMode::Manual, &mut true, &mut |_| {});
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
        assert!(handle(&mut s, &f, Request::Attach(req(100)), FAST, NamingMode::Manual, &mut true, &mut |_| {}).ok);
        let guid = s.workspaces[0].desktop_guid.clone().unwrap();
        f.remove_window(100);
        f.fail_lookup(Some(&guid));

        let mut warnings = Vec::new();
        let r = handle(&mut s, &f, Request::List, FAST, NamingMode::Manual, &mut true, &mut |w| warnings.push(w));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.state.unwrap().workspaces.len(), 1);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("injected lookup failure"), "{}", warnings[0]);

        f.add_window(101, TERMINAL_CLASS, &main);
        let mut other = req(101);
        other.project = "other".into();
        other.cwd = "/c/other".into();
        let r =
            handle(&mut s, &f, Request::Attach(other), FAST, NamingMode::Manual, &mut true, &mut |w| warnings.push(w));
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
        assert!(handle(&mut s, &f, Request::Attach(req(100)), FAST, NamingMode::Manual, &mut true, &mut |_| {}).ok);
        let old = s.workspaces[0].desktop_guid.clone().unwrap();
        f.remove_window(100);
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut other = req(101);
        other.cwd = "/c/other".into();
        assert!(handle(&mut s, &f, Request::Attach(other), FAST, NamingMode::Manual, &mut true, &mut |_| {}).ok);
        assert_eq!(f.desktop_name_of(&old), None);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.workspaces[0].desktop_guid, None);
    }

    fn h(s: &mut State, f: &FakeWinSys, r: Request) -> Response {
        handle(s, f, r, FAST, NamingMode::Manual, &mut true, &mut |_| {})
    }

    fn activate_ws(id: &str) -> Request {
        Request::Activate(Target::Workspace { id: id.into() })
    }

    /// Desktops Main (current) and CF, plus workspace "xyz: a" (terminal 100)
    /// on its own desktop, last active an hour ago. Returns (state, main, cf, workspace desktop).
    fn setup(f: &FakeWinSys) -> (State, String, String, String) {
        let main = f.add_desktop("Main");
        let cf = f.add_desktop("CF");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        assert!(h(&mut s, f, Request::Attach(req(100))).ok);
        s.workspaces[0].last_active = Utc::now() - chrono::Duration::hours(1);
        let desk = s.workspaces[0].desktop_guid.clone().unwrap();
        f.switch_to(&main).unwrap();
        (s, main, cf, desk)
    }

    #[test]
    fn entries_lists_workspaces_and_desktops() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        let r = h(&mut s, &f, Request::Entries);
        assert!(r.ok, "{}", r.message);
        let got: Vec<(String, EntryKind)> =
            r.entries.unwrap().into_iter().map(|e| (e.title, e.kind)).collect();
        assert_eq!(
            got,
            vec![
                ("Main".to_string(), EntryKind::Unmanaged),
                ("CF".to_string(), EntryKind::Unmanaged),
                ("xyz: a".to_string(), EntryKind::Live),
            ]
        );
    }

    #[test]
    fn entries_carry_windows() {
        let f = FakeWinSys::new();
        let (mut s, _, cf, _) = setup(&f);
        f.add_window(200, "SomeClass", &cf);
        f.set_title(200, "Meet - x");
        f.set_process(200, "chrome.exe");
        let r = h(&mut s, &f, Request::Entries);
        let entries = r.entries.unwrap();
        let cf_entry = entries.iter().find(|e| e.title == "CF").unwrap();
        assert_eq!(
            cf_entry.windows,
            vec![palette::WindowHit {
                hwnd: 200,
                label: "Meet - x  ·  chrome".into(),
                title: "Meet - x".into(),
                app: "Chrome".into()
            }]
        );
    }

    #[test]
    fn entries_survive_window_list_failure() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        f.fail_window_list(true);
        let r = h(&mut s, &f, Request::Entries);
        assert!(r.ok, "{}", r.message);
        let entries = r.entries.unwrap();
        let titles: Vec<&str> = entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["Main", "CF", "xyz: a"]);
        assert!(entries.iter().all(|e| e.windows.is_empty()));
        assert_eq!(r.message, "");
    }

    #[test]
    fn entries_message_counts_windows_without_titles() {
        let f = FakeWinSys::new();
        let (mut s, _, cf, _) = setup(&f);
        f.add_window(200, "SomeClass", &cf);
        f.set_title(200, "Secret title");
        let r = h(&mut s, &f, Request::Entries);
        assert!(r.message.contains(" windows in "), "{}", r.message);
        assert!(!r.message.contains("Secret"));
    }

    #[test]
    fn entries_marks_current_desktop() {
        let f = FakeWinSys::new();
        let (mut s, main, _, desk) = setup(&f);
        let current = |s: &mut State| -> Vec<String> {
            let r = h(s, &f, Request::Entries);
            r.entries.unwrap().into_iter().filter(|e| e.current).map(|e| e.title).collect()
        };
        assert_eq!(f.current(), Some(main));
        assert_eq!(current(&mut s), ["Main"]);
        f.switch_to(&desk).unwrap();
        assert_eq!(current(&mut s), ["xyz: a"]);
    }

    #[test]
    fn entries_mark_previous_desktop() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        let previous = |w: &mut Worker<FakeWinSys>| -> Vec<String> {
            let r = w.serve(Request::Entries);
            r.entries.unwrap().into_iter().filter(|e| e.previous).map(|e| e.title).collect()
        };
        assert!(previous(&mut w).is_empty());
        w.ws.switch_to(&desk).unwrap();
        assert_eq!(previous(&mut w), ["Main"]);
    }

    #[test]
    fn entries_fall_back_when_previous_desktop_is_gone_or_closed() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, _) = accent_worker(home.path(), None, |_, _| {});
        let select = |es: &[crate::palette::Entry]| {
            let rows = palette::rows(es, "", None, &palette::Expansion::default());
            (rows.iter().any(|e| e.previous), palette::initial_selection(&rows, ""), rows)
        };
        let current = w.ws.current_desktop().unwrap();
        w.state.desktop_history = vec![current.clone(), "no-such-desktop".into()];
        let es = w.serve(Request::Entries).entries.unwrap();
        let (any_prev, sel, rows) = select(&es);
        assert!(!any_prev, "no entry is marked previous for a desktop that does not exist");
        assert_eq!(rows[sel].title, "Main", "selection falls back to the current entry");
        // A closed workspace's desktop is never previous.
        let id = w.state.workspaces[0].id.clone();
        let guid = w.state.workspaces[0].desktop_guid.clone().unwrap();
        w.state.workspaces[0].status = crate::state::Status::Closed;
        w.state.desktop_history = vec![current, guid];
        let es = w.serve(Request::Entries).entries.unwrap();
        let (any_prev, sel, rows) = select(&es);
        assert!(!any_prev, "closed workspace {id} is not marked previous");
        assert_eq!(rows[sel].title, "Main", "selection falls back to the current entry");
    }

    #[test]
    fn closing_the_previous_workspace_falls_back_to_the_one_before() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        let a = w.ws.current_desktop().unwrap();
        let id = w.state.workspaces[0].id.clone();
        let c = w.ws.create_desktop("C").unwrap();
        // Visit A (Main), B (the workspace), C.
        w.tick();
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        w.ws.switch_to(&c).unwrap();
        w.tick();
        assert_eq!(w.state.desktop_history, [c.clone(), desk.clone(), a.clone()]);
        assert!(w.serve(close_req(100)).ok);
        let es = w.serve(Request::Entries).entries.unwrap();
        let previous: Vec<_> = es.iter().filter(|e| e.previous).map(|e| e.title.as_str()).collect();
        assert_eq!(previous, ["Main"], "workspace {id} was closed");
    }

    #[test]
    fn a_request_that_switches_desktop_sets_previous_without_a_tick() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        let first = w.ws.current_desktop().unwrap();
        let id = w.state.workspaces[0].id.clone();
        assert!(w.serve(activate_ws(&id)).ok);
        assert_eq!(w.ws.current_desktop().unwrap(), desk);
        assert_eq!(w.state.desktop_history, [desk, first]);
    }

    #[test]
    fn tick_tracks_a_manual_switch_as_previous() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        w.tick();
        let first = w.ws.current_desktop().unwrap();
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        let want = [desk, first];
        assert_eq!(w.state.desktop_history, want);
        let saved = state::load(&state_path_in(home.path())).unwrap();
        assert_eq!(saved.desktop_history, want);
    }

    #[test]
    fn activate_live_switches_and_focuses_terminal() {
        let f = FakeWinSys::new();
        let (mut s, main, _, desk) = setup(&f);
        assert_eq!(f.current(), Some(main));
        let before = s.workspaces[0].last_active;
        let id = s.workspaces[0].id.clone();

        let r = h(&mut s, &f, activate_ws(&id));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz: a");
        assert_eq!(f.current(), Some(desk));
        assert_eq!(f.focused(), Some(100));
        assert!(s.workspaces[0].last_active > before);
    }

    #[test]
    fn activate_unmanaged_desktop_switches() {
        let f = FakeWinSys::new();
        let (mut s, _, cf, _) = setup(&f);
        let r = h(&mut s, &f, Request::Activate(Target::Desktop { guid: cf.clone() }));
        assert!(r.ok, "{}", r.message);
        assert_eq!(f.current(), Some(cf));
    }

    #[test]
    fn activate_window_target_focuses_without_switch() {
        let f = FakeWinSys::new();
        let (mut s, main, _, _) = setup(&f);
        let r = h(&mut s, &f, Request::Activate(Target::Window { hwnd: 77 }));
        assert!(r.ok, "{}", r.message);
        assert_eq!((r.focus_hwnd, r.switched_to), (Some(77), None));
        assert_eq!(f.current(), Some(main));
    }

    /// Makes wt.exe open terminal `hwnd`.
    fn script_terminal(f: &FakeWinSys, hwnd: i64) {
        f.on_launch(move |program, _| (program == "wt.exe").then_some((hwnd, TERMINAL_CLASS)));
    }

    #[test]
    fn activate_closed_restores() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        f.remove_window(100);
        assert!(h(&mut s, &f, Request::List).ok);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        let id = s.workspaces[0].id.clone();
        script_terminal(&f, 500);

        let r = h(&mut s, &f, activate_ws(&id));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz: a");
        let w = &s.workspaces[0];
        assert_eq!(w.status, Status::Live);
        assert_eq!(w.terminal_hwnd, Some(500));
        assert_eq!(f.current(), w.desktop_guid);
        assert_eq!(f.focused(), Some(500));

        let r = h(&mut s, &f, activate_ws("nope"));
        assert!(!r.ok);
        assert_eq!(r.message, "no such workspace");
    }

    #[test]
    fn activate_closed_reports_failed_restore() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        f.remove_window(100);
        let id = s.workspaces[0].id.clone();
        let count = f.desktop_count() - 1;

        let r = h(&mut s, &f, activate_ws(&id));
        assert!(!r.ok);
        assert!(r.message.contains("launched wt.exe"), "{}", r.message);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(f.desktop_count(), count);
    }

    #[test]
    fn activate_live_with_dead_terminal_reconciles_then_restores() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        let id = s.workspaces[0].id.clone();
        f.remove_window(100);
        script_terminal(&f, 500);

        let r = h(&mut s, &f, activate_ws(&id));
        assert!(r.ok, "{}", r.message);
        assert_eq!(f.desktop_name_of(&desk), None);
        let w = &s.workspaces[0];
        assert_eq!(w.status, Status::Live);
        assert_ne!(w.desktop_guid, Some(desk));
        assert_eq!(f.desktop_of_window(500), w.desktop_guid);
    }

    // A closed workspace's desktop is not listed as unmanaged, so activating
    // the workspace is the only way to reach it.
    #[test]
    fn activate_closed_workspace_with_desktop_restores_there() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        let id = s.workspaces[0].id.clone();
        f.add_window(200, "Notepad", &desk);
        f.remove_window(100);
        script_terminal(&f, 500);

        let r = h(&mut s, &f, activate_ws(&id));
        assert!(r.ok, "{}", r.message);
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert_eq!(s.workspaces[0].desktop_guid, Some(desk.clone()));
        assert_eq!(f.desktop_of_window(500), Some(desk.clone()));
        assert_eq!(f.current(), Some(desk));
    }

    #[test]
    fn go_restores_closed() {
        let f = FakeWinSys::new();
        let (mut s, main, _, _) = setup(&f);
        f.remove_window(100);
        assert!(h(&mut s, &f, Request::List).ok);
        script_terminal(&f, 500);
        assert_eq!(f.current(), Some(main));

        let r = h(&mut s, &f, Request::Go { query: "xyz".into() });
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz: a");
        assert_eq!(s.workspaces[0].status, Status::Live);
        assert_eq!(s.workspaces[0].terminal_hwnd, Some(500));
        assert_eq!(f.desktop_of_window(500), s.workspaces[0].desktop_guid);
    }

    #[test]
    fn handle_restore_request() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        let id = s.workspaces[0].id.clone();
        let restore = || Request::Restore { id: id.clone() };

        let r = h(&mut s, &f, restore());
        assert!(!r.ok);
        assert_eq!(r.message, r#"workspace "xyz: a" is not closed"#);

        f.remove_window(100);
        script_terminal(&f, 500);
        let r = h(&mut s, &f, restore());
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz: a");
        assert_eq!(s.workspaces[0].terminal_hwnd, Some(500));
        assert_eq!(f.focused(), Some(500));
    }

    #[test]
    fn handle_browser_request() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        f.on_launch(|_, _| Some((600, crate::workspace::CHROME_CLASS)));
        let browser = |hwnd| Request::Browser { hwnd, urls: vec!["http://a".into()] };

        let r = h(&mut s, &f, browser(100));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, r#"Opened in "xyz: a""#);
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(600));
        assert_eq!(f.desktop_of_window(600), Some(desk));

        let r = h(&mut s, &f, browser(999));
        assert!(!r.ok);
        assert_eq!(r.message, "this terminal is not a linch workspace (run linch attach first)");
    }

    #[test]
    fn handle_open_request() {
        let f = FakeWinSys::new();
        let (mut s, main, _, desk) = setup(&f);
        let chrome = crate::workspace::CHROME_CLASS;
        f.on_launch(move |_, args| (args[0] == "--new-window").then_some((600, chrome)));
        let open = |url: &str| Request::Open { url: url.into() };

        let r = h(&mut s, &f, open("http://a"));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "Opened in Chrome");
        assert_eq!(s.workspaces[0].urls, Vec::<String>::new());

        f.switch_to(&desk).unwrap();
        let r = h(&mut s, &f, open("http://b"));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, r#"Opened in "xyz: a""#);
        assert_eq!(s.workspaces[0].chrome_hwnd, Some(600));
        assert_eq!(f.desktop_of_window(600), Some(desk.clone()));
        assert_eq!(f.current_desktop().unwrap(), desk);
        assert_ne!(desk, main);

        let r = h(&mut s, &f, open("-x"));
        assert!(!r.ok);
        assert!(r.message.starts_with("refusing URL"), "{}", r.message);
        assert_eq!(f.launches().len(), 2);
    }

    // Chrome started but its window was not seen in time: the link is open, so
    // the reply is ok (a not-ok reply makes the client open it a second time).
    #[test]
    fn open_with_untracked_chrome_window_is_ok() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        f.on_launch(|_, _| None);
        f.switch_to(&desk).unwrap();
        let mut warnings = Vec::new();

        let open = Request::Open { url: "http://a".into() };
        let r = handle(&mut s, &f, open, FAST, NamingMode::Manual, &mut true, &mut |w| warnings.push(w));
        assert!(r.ok, "{}", r.message);
        assert!(r.message.starts_with("Opened in Chrome (window not tracked: "), "{}", r.message);
        assert_eq!(f.launches().len(), 1);
        assert_eq!(s.workspaces[0].chrome_hwnd, None);
        assert!(s.workspaces[0].urls.is_empty());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    fn close_req(hwnd: i64) -> Request {
        Request::Close { hwnd: Some(hwnd), query: None, all: false, id: None }
    }

    #[test]
    fn handle_close_request() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        let r = h(&mut s, &f, close_req(100));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, r#"Closed "xyz: a""#);
        assert_eq!(f.desktop_name_of(&desk), None);
        assert_eq!(s.workspaces[0].status, Status::Closed);
        assert_eq!(s.detached_hwnds, vec![100]);

        let r = h(&mut s, &f, Request::Close { hwnd: None, query: Some("xyz".into()), all: false, id: None });
        assert!(!r.ok);
        assert_eq!(r.message, r#"no live workspace matches "xyz""#);
    }

    #[test]
    fn move_window_request_replies_switched_and_focus() {
        let f = FakeWinSys::new();
        let (mut s, main, _, desk) = setup(&f);
        f.add_window(700, "Notepad", &main);
        let id = s.workspaces[0].id.clone();
        let r = h(&mut s, &f, Request::MoveWindow { hwnd: 700, id });
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.focus_hwnd, Some(700));
        assert_eq!(r.switched_to.as_deref(), Some("xyz: a"));
        assert_eq!(f.desktop_of_window(700), Some(desk));
    }

    #[test]
    fn move_to_first_desktop_request_replies_switched_and_focus() {
        let f = FakeWinSys::new();
        let (mut s, main, _, desk) = setup(&f);
        f.add_window(701, "Notepad", &desk);
        let r = h(&mut s, &f, Request::MoveToFirstDesktop { hwnd: 701 });
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.focus_hwnd, Some(701));
        assert_eq!(f.desktop_of_window(701), Some(main.clone()));
        assert_eq!(r.switched_to.as_deref(), Some("Main"));
    }

    #[test]
    fn hook_attach_ignores_detached_window() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        assert!(h(&mut s, &f, close_req(100)).ok);
        let (before, count) = (s.clone(), f.desktop_count());
        let mut hook = req(100);
        hook.from_hook = true;
        hook.claude_session_id = Some("sid".into());

        let r = h(&mut s, &f, Request::Attach(hook));
        assert_eq!(r, Response::ok("ignored: terminal was closed with linch close"));
        assert_eq!(s, before);
        assert_eq!(f.desktop_count(), count);
    }

    #[test]
    fn manual_attach_reattaches_detached_window() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        let id = s.workspaces[0].id.clone();
        assert!(h(&mut s, &f, close_req(100)).ok);

        // A failed attach leaves the window detached.
        let mut blank = req(100);
        blank.project = " ".into();
        assert!(!h(&mut s, &f, Request::Attach(blank)).ok);
        assert_eq!(s.detached_hwnds, vec![100]);

        let mut manual = req(100);
        manual.named = true;
        let r = h(&mut s, &f, Request::Attach(manual));
        assert!(r.ok, "{}", r.message);
        assert!(s.detached_hwnds.is_empty());
        let w = &s.workspaces[0];
        assert_eq!(w.id, id);
        assert_eq!((w.status, w.terminal_hwnd), (Status::Live, Some(100)));
        assert_eq!(f.desktop_of_window(100), w.desktop_guid);

        // The hook is no longer ignored.
        let mut hook = req(100);
        hook.from_hook = true;
        hook.session_name = Some("b".into());
        let r = h(&mut s, &f, Request::Attach(hook));
        assert_eq!(r.message, r#"Workspace "xyz: a""#);
    }

    #[test]
    fn tick_expires_old_closed_workspaces() {
        let home = tempfile::tempdir().unwrap();
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        s.workspaces[0].name = "stale".into();
        s.workspaces[0].set_closed();
        s.workspaces[0].desktop_guid = None;
        s.workspaces[0].closed_at = Some(Utc::now() - chrono::Duration::days(8));
        state::save(&state_path_in(home.path()), &s).unwrap();
        let mut w = Worker::start(f, state_path_in(home.path()), log_path_in(home.path())).unwrap();
        w.tick();
        assert!(w.state.workspaces.is_empty());
        assert!(state::load(&state_path_in(home.path())).unwrap().workspaces.is_empty());
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert!(log.contains(r#"expired closed workspace "stale""#), "{log}");
    }

    #[test]
    fn tick_prunes_dead_detached_hwnds() {
        let home = tempfile::tempdir().unwrap();
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        f.add_window(101, TERMINAL_CLASS, &main);
        let s = State { detached_hwnds: vec![100, 101], ..State::default() };
        state::save(&state_path_in(home.path()), &s).unwrap();
        let mut w = Worker::start(f, state_path_in(home.path()), log_path_in(home.path())).unwrap();
        assert_eq!(w.state.detached_hwnds, vec![100, 101]);

        w.ws.remove_window(100);
        w.tick();
        assert_eq!(w.state.detached_hwnds, vec![101]);
        // A handle reused by a non-terminal window is dropped too.
        w.ws.add_window(101, "Notepad", &main);
        w.tick();
        assert!(w.state.detached_hwnds.is_empty());
        assert!(state::load(&state_path_in(home.path())).unwrap().detached_hwnds.is_empty());
    }

    #[test]
    fn go_picks_first_match() {
        let f = FakeWinSys::new();
        let (mut s, main, _, _) = setup(&f);
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut other = req(101);
        other.project = "xyz-two".into();
        other.cwd = "/c/xyz-two".into();
        assert!(h(&mut s, &f, Request::Attach(other)).ok);
        let two = s.workspaces[1].desktop_guid.clone();
        f.switch_to(&main).unwrap();

        // Both match equally well; live workspaces tie-break A–Z.
        let r = h(&mut s, &f, Request::Go { query: "XYZ a".into() });
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz-two: a");
        assert_eq!(f.current(), two);
        assert_eq!(f.focused(), Some(101));

        // A title prefix outranks a later word-start match.
        let r = h(&mut s, &f, Request::Go { query: "xyz:".into() });
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz: a");
        assert_eq!(f.focused(), Some(100));

        let r = h(&mut s, &f, Request::Go { query: "cf".into() });
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "CF");
    }

    #[test]
    fn switches_report_name_and_focus_window() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        let id = s.workspaces[0].id.clone();

        let r = h(&mut s, &f, activate_ws(&id));
        assert_eq!((r.switched_to.as_deref(), r.focus_hwnd), (Some("xyz: a"), Some(100)));
        let r = h(&mut s, &f, Request::Go { query: "xyz".into() });
        assert_eq!((r.switched_to.as_deref(), r.focus_hwnd), (Some("xyz: a"), Some(100)));

        f.remove_window(100);
        script_terminal(&f, 500);
        let r = h(&mut s, &f, activate_ws(&id));
        assert_eq!((r.switched_to.as_deref(), r.focus_hwnd), (Some("xyz: a"), Some(500)));

        f.remove_window(500);
        assert!(h(&mut s, &f, Request::List).ok);
        script_terminal(&f, 501);
        let r = h(&mut s, &f, Request::Restore { id: id.clone() });
        assert_eq!((r.switched_to.as_deref(), r.focus_hwnd), (Some("xyz: a"), Some(501)));
    }

    // Windows lists a desktop's windows top first; a minimised one is not
    // what Windows would focus there.
    #[test]
    fn unmanaged_desktop_focuses_its_top_restored_window() {
        let f = FakeWinSys::new();
        let (mut s, _, cf, _) = setup(&f);
        let activate_cf = || Request::Activate(Target::Desktop { guid: cf.clone() });

        let r = h(&mut s, &f, activate_cf());
        assert!(r.ok, "{}", r.message);
        assert_eq!((r.message.as_str(), r.switched_to.as_deref()), ("CF", Some("CF")));
        assert_eq!(r.focus_hwnd, None);

        f.add_window(300, "Notepad", &cf);
        f.add_window(301, "Notepad", &cf);
        f.add_window(302, "Notepad", &cf);
        f.minimize(300);
        let r = h(&mut s, &f, activate_cf());
        assert_eq!(r.focus_hwnd, Some(301));

        f.fail_lookup(Some(&cf));
        let mut warnings = Vec::new();
        let r = handle(&mut s, &f, activate_cf(), FAST, NamingMode::Manual, &mut true, &mut |w| warnings.push(w));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.focus_hwnd, None);
        assert!(warnings.iter().any(|w| w.contains("injected lookup failure")), "{warnings:?}");
    }

    #[test]
    fn unnamed_desktop_switch_uses_its_palette_label() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        let blank = f.add_desktop("");
        let r = h(&mut s, &f, Request::Activate(Target::Desktop { guid: blank }));
        assert_eq!(r.switched_to.as_deref(), Some("Desktop 4"));
        let r = h(&mut s, &f, Request::Activate(Target::Desktop { guid: "nope".into() }));
        assert!(!r.ok);
        assert_eq!(r.switched_to, None);
    }

    #[test]
    fn attach_reports_switch_only_when_desktop_changes() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        let r = h(&mut s, &f, Request::Attach(req(100)));
        assert_eq!(r.switched_to.as_deref(), Some("xyz: a"));
        assert_eq!(r.focus_hwnd, None);
        let r = h(&mut s, &f, Request::Attach(req(100)));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.switched_to, None);
    }

    #[test]
    fn other_requests_report_no_switch() {
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        f.on_launch(|_, _| Some((600, crate::workspace::CHROME_CLASS)));
        let requests = [
            Request::Ping,
            Request::List,
            Request::Entries,
            Request::Browser { hwnd: 100, urls: vec!["http://a".into()] },
            Request::Open { url: "http://a".into() },
            Request::Rename { claude_session_id: "sid".into(), session_name: "n".into() },
            Request::Go { query: "nomatch".into() },
            close_req(100),
        ];
        for r in requests {
            let label = describe(&r);
            let resp = h(&mut s, &f, r);
            assert_eq!(resp.switched_to, None, "{label}");
        }
    }

    #[test]
    fn handle_rename_returns_new_name_or_empty() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        let mut s = State::default();
        let mut a = req(100);
        a.claude_session_id = Some("sid".into());
        a.from_hook = true;
        assert!(handle(&mut s, &f, Request::Attach(a), FAST, NamingMode::Manual, &mut true, &mut |_| {}).ok);
        let rename = |id: &str| Request::Rename { claude_session_id: id.into(), session_name: "b".into() };
        let r = handle(&mut s, &f, rename("sid"), FAST, NamingMode::Manual, &mut true, &mut |_| {});
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, "xyz: b");
        let r = handle(&mut s, &f, rename("other"), FAST, NamingMode::Manual, &mut true, &mut |_| {});
        assert!(r.ok);
        assert_eq!(r.message, "");
    }

    fn color_req(id: Option<&str>) -> Request {
        Request::Color { claude_session_id: id.map(Into::into) }
    }

    fn color_text(name: &str) -> String {
        let c = colour::by_name(name).unwrap();
        format!("#{:06X} {} {}", c.dark, c.family, c.name)
    }

    #[test]
    fn color_by_claude_session() {
        let f = FakeWinSys::new();
        let main = f.add_desktop("Main");
        f.add_window(100, TERMINAL_CLASS, &main);
        f.add_window(101, TERMINAL_CLASS, &main);
        let mut s = State::default();
        for (hwnd, sid) in [(100, "sid-a"), (101, "sid-b")] {
            let mut a = req(hwnd);
            a.claude_session_id = Some(sid.into());
            assert!(h(&mut s, &f, Request::Attach(a)).ok);
        }
        for w in &mut s.workspaces {
            w.color = Some(if w.claude_session_id.as_deref() == Some("sid-b") { "teal" } else { "red" }.into());
        }
        let r = h(&mut s, &f, color_req(Some("sid-b")));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, color_text("teal"));
    }

    #[test]
    fn color_falls_back_to_current_desktop() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        f.switch_to(&desk).unwrap();
        s.workspaces[0].color = Some("teal".into());
        let r = h(&mut s, &f, color_req(None));
        assert!(r.ok, "{}", r.message);
        assert_eq!(r.message, color_text("teal"));
    }

    #[test]
    fn color_for_an_unknown_session_is_an_error() {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        f.switch_to(&desk).unwrap();
        s.workspaces[0].color = Some("teal".into());
        let r = h(&mut s, &f, color_req(Some("unknown-session")));
        assert!(!r.ok);
        assert_eq!(r.message, "no workspace");
    }

    #[test]
    fn color_without_a_workspace_is_an_error() {
        let f = FakeWinSys::new();
        f.add_desktop("Main");
        let mut s = State::default();
        let r = h(&mut s, &f, color_req(Some("sid")));
        assert!(!r.ok);
        assert_eq!(r.message, "no workspace");
    }

    // Status lines poll `linch color` on every update; logging each would flood daemon.log.
    #[test]
    fn serve_logs_only_failed_color_requests() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), Some(r#"{"marking":"none"}"#), |_, _| {});
        w.ws.switch_to(&desk).unwrap();
        assert!(w.serve(color_req(None)).ok);
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap_or_default();
        assert_eq!(log.matches("color session").count(), 0, "{log}");
        assert!(!w.serve(color_req(Some("unknown-session"))).ok);
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert_eq!(log.matches("color session").count(), 1, "{log}");
    }

    #[test]
    fn go_with_no_match_errors() {
        let f = FakeWinSys::new();
        let (mut s, main, _, _) = setup(&f);
        let r = h(&mut s, &f, Request::Go { query: "nomatch here".into() });
        assert!(!r.ok);
        assert_eq!(r.message, r#"no workspace matches "nomatch here""#);
        assert_eq!(f.current(), Some(main));
    }

    /// As after a reboot: workspace "xyz: a" is still `Live` in the saved
    /// state but its terminal is gone and its desktop empty, and listing
    /// desktops fails (Explorer not ready). Returns the worker and that desktop.
    fn rebooted(home: &Path) -> (Worker<FakeWinSys>, String) {
        let f = FakeWinSys::new();
        let (s, _, _, desk) = setup(&f);
        f.remove_window(100);
        state::save(&state_path_in(home), &s).unwrap();
        f.fail_desktops(true);
        let mut w = Worker::start(f, state_path_in(home), log_path_in(home)).unwrap();
        w.timeouts = FAST;
        assert_eq!(w.state.workspaces[0].status, Status::Live);
        (w, desk)
    }

    #[test]
    fn tick_after_failed_startup_reconcile_cleans_up_once_synced() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = rebooted(home.path());
        w.tick();
        assert_eq!(w.state.workspaces[0].status, Status::Live);

        w.ws.fail_desktops(false);
        w.tick();
        w.tick();
        assert_eq!(w.state.workspaces[0].status, Status::Closed);
        assert_eq!(w.ws.desktop_name_of(&desk), None);
        assert_eq!(w.state.workspaces[0].desktop_guid, None);
    }

    #[test]
    fn serve_logs_a_bad_config_once() {
        let home = tempfile::tempdir().unwrap();
        let mut w =
            Worker::start(FakeWinSys::new(), state_path_in(home.path()), log_path_in(home.path())).unwrap();
        w.serve(Request::Ping);
        std::fs::write(crate::paths::config_path_in(home.path()), r#"{"naming": "Latest"}"#).unwrap();
        w.serve(Request::Ping);
        w.serve(Request::Ping);
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert_eq!(log.matches("config.json ignored").count(), 1, "{log}");
    }

    #[test]
    fn tick_logs_reconcile_warnings() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = rebooted(home.path());
        w.ws.fail_lookup(Some(&desk));
        w.ws.fail_desktops(false);
        w.tick();
        assert!(w.synced);
        assert_eq!(w.state.workspaces[0].status, Status::Closed);
        assert!(w.ws.desktop_name_of(&desk).is_some());
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert!(log.contains("watcher: "), "{log}");
        assert!(log.contains("kept desktop of closed workspace"), "{log}");
    }

    #[test]
    fn start_logs_reconcile_warnings() {
        let home = tempfile::tempdir().unwrap();
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        f.remove_window(100);
        s.workspaces[0].status = Status::Closed;
        s.workspaces[0].terminal_hwnd = None;
        f.fail_lookup(Some(&desk));
        state::save(&state_path_in(home.path()), &s).unwrap();
        let w = Worker::start(f, state_path_in(home.path()), log_path_in(home.path())).unwrap();
        assert!(w.synced);
        assert!(w.ws.desktop_name_of(&desk).is_some());
        assert_eq!(w.state.workspaces[0].desktop_guid, Some(desk));
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert!(log.contains("kept desktop of closed workspace"), "{log}");
    }

    #[test]
    fn start_assigns_missing_colours() {
        let home = tempfile::tempdir().unwrap();
        let f = FakeWinSys::new();
        let (mut s, _, _, _) = setup(&f);
        let mut second = s.workspaces[0].clone();
        second.id = "second".into();
        s.workspaces.push(second);
        for w in &mut s.workspaces {
            w.color = None;
        }
        state::save(&state_path_in(home.path()), &s).unwrap();
        Worker::start(f, state_path_in(home.path()), log_path_in(home.path())).unwrap();
        let saved = state::load(&state_path_in(home.path())).unwrap();
        assert_eq!(saved.workspaces.len(), 2);
        assert!(saved.workspaces.iter().all(|w| colour::of(w).is_some()));
    }

    #[test]
    fn start_logs_removed_desktops() {
        let home = tempfile::tempdir().unwrap();
        let f = FakeWinSys::new();
        let (s, _, _, desk) = setup(&f);
        f.remove_window(100);
        state::save(&state_path_in(home.path()), &s).unwrap();
        let w = Worker::start(f, state_path_in(home.path()), log_path_in(home.path())).unwrap();
        assert_eq!(w.ws.desktop_name_of(&desk), None);
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert!(log.contains(r#"startup reconcile: removed desktop of closed workspace "xyz: a""#), "{log}");
    }

    #[test]
    fn requests_after_failed_startup_reconcile_sync_first() {
        let attach_other = |_: &str| {
            let mut other = req(101);
            other.cwd = "/c/other".into();
            Request::Attach(other)
        };
        // Each takes the workspace's id.
        let requests: [&dyn Fn(&str) -> Request; 6] = [
            &|_| Request::List,
            &|_| Request::Rename { claude_session_id: "sid".into(), session_name: "n".into() },
            &|_| Request::Entries,
            &activate_ws,
            &|_| Request::Go { query: "xyz".into() },
            &attach_other,
        ];
        for make in requests {
            let home = tempfile::tempdir().unwrap();
            let (mut w, desk) = rebooted(home.path());
            w.ws.fail_desktops(false);
            let main = w.ws.desktops().unwrap()[0].guid.clone();
            w.ws.add_window(101, TERMINAL_CLASS, &main);
            script_terminal(&w.ws, 500);
            let r = make(&w.state.workspaces[0].id);
            let label = describe(&r);
            let restores = matches!(r, Request::Activate(_) | Request::Go { .. });
            let resp = w.serve(r);
            assert!(resp.ok, "{label}: {}", resp.message);
            let expected = if restores { Status::Live } else { Status::Closed };
            assert_eq!(w.state.workspaces[0].status, expected, "{label}");
            assert_eq!(w.ws.desktop_name_of(&desk), None, "{label}");
            let guid = &w.state.workspaces[0].desktop_guid;
            if restores {
                assert!(guid.is_some() && *guid != Some(desk), "{label}");
            } else {
                assert_eq!(*guid, None, "{label}");
            }
        }
    }

    const OWN: Accent = Accent { start: 0x74633B, accent: 0x847545 };
    const TEAL: Accent = Accent { start: 0x1C8A9C, accent: 0x1C8A9C };

    /// A worker over `setup`, the workspace coloured `teal`, `config` written
    /// first if given. `edit` adjusts the saved state. Returns it and the
    /// workspace's desktop.
    fn accent_worker(
        home: &Path,
        config: Option<&str>,
        edit: impl FnOnce(&mut State, &FakeWinSys),
    ) -> (Worker<FakeWinSys>, String) {
        let f = FakeWinSys::new();
        let (mut s, _, _, desk) = setup(&f);
        s.workspaces[0].color = Some("teal".into());
        edit(&mut s, &f);
        if let Some(c) = config {
            std::fs::write(crate::paths::config_path_in(home), c).unwrap();
        }
        state::save(&state_path_in(home), &s).unwrap();
        let mut w = Worker::start(f, state_path_in(home), log_path_in(home)).unwrap();
        w.timeouts = FAST;
        (w, desk)
    }

    // A wrong capture must leave a trace.
    #[test]
    fn own_accent_changes_are_logged_once_each() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        let count = || {
            let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
            (log.matches("accent: user's accent is now ").count(), log)
        };
        let (n, log) = count();
        assert_eq!(n, 1, "{log}");
        assert!(log.contains("accent: user's accent is now #847545"), "{log}");
        w.tick();
        assert_eq!(count().0, 1);
        w.ws.set_user_accent(Accent { start: 0x101010, accent: 0x202020 });
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        w.tick();
        let (n, log) = count();
        assert_eq!(n, 2, "{log}");
        assert!(log.contains("accent: user's accent is now #202020"), "{log}");
    }

    // What a restart after a kill at the moment of each set would load.
    #[test]
    fn the_state_file_names_each_accent_before_it_is_set() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (path, s2) = (state_path_in(home.path()), seen.clone());
        w.ws.on_set_accent(move |a| {
            let saved = state::load(&path).unwrap();
            s2.lock().unwrap().push((a, saved.own_accent, saved.set_accent));
        });
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        assert!(w.serve(Request::Shutdown).ok);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(TEAL, Some(OWN), Some(TEAL)), (OWN, Some(OWN), Some(OWN))]
        );
    }

    #[test]
    fn tick_follows_a_manual_switch() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![]);
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![TEAL]);
        let saved = state::load(&state_path_in(home.path())).unwrap();
        assert_eq!((saved.own_accent, saved.set_accent), (Some(OWN), Some(TEAL)));
    }

    #[test]
    fn requests_follow_the_desktop() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, _) = accent_worker(home.path(), None, |_, _| {});
        let id = w.state.workspaces[0].id.clone();
        assert!(w.serve(activate_ws(&id)).ok);
        assert_eq!(w.ws.accent_sets(), vec![TEAL]);
    }

    #[test]
    fn shutdown_restores_own_accent() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        assert!(w.serve(Request::Shutdown).ok);
        assert_eq!(w.ws.accent_sets(), vec![TEAL, OWN]);
        let saved = state::load(&state_path_in(home.path())).unwrap();
        assert_eq!(saved.set_accent, Some(OWN));
    }

    // Every `Dispatch` dropped without a `Shutdown` stops the worker too.
    #[test]
    fn worker_stopping_on_disconnect_restores_own_accent() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        let sets = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = sets.clone();
        w.ws.on_set_accent(move |a| s2.lock().unwrap().push(a));
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        let (tx, rx) = mpsc::channel::<Job>();
        drop(tx);
        w.run(rx);
        assert_eq!(*sets.lock().unwrap(), vec![TEAL, OWN]);
        let saved = state::load(&state_path_in(home.path())).unwrap();
        assert_eq!((saved.own_accent, saved.set_accent), (Some(OWN), Some(OWN)));
    }

    #[test]
    fn shutdown_restores_own_accent_after_switching_marking_away() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        std::fs::write(crate::paths::config_path_in(home.path()), r#"{"marking":"none"}"#).unwrap();
        assert!(w.serve(Request::Shutdown).ok);
        assert_eq!(w.ws.accent_sets(), vec![TEAL, OWN]);
    }

    // As after a crash with marking since set to none: linch's colour is
    // still on screen.
    #[test]
    fn marking_none_restores_a_leftover_linch_accent_on_first_tick() {
        let home = tempfile::tempdir().unwrap();
        let mine = Accent { start: 0x101010, accent: 0x202020 };
        let (mut w, _) = accent_worker(home.path(), Some(r#"{"marking":"none"}"#), |s, f| {
            s.own_accent = Some(mine);
            s.set_accent = Some(TEAL);
            f.set_user_accent(TEAL);
        });
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![mine]);
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![mine]);
    }

    #[test]
    fn switching_marking_to_none_at_runtime_restores_own_accent() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        std::fs::write(crate::paths::config_path_in(home.path()), r#"{"marking":"none"}"#).unwrap();
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![TEAL, OWN]);

        // Back to accent: the workspace colour is set again on the same desktop.
        std::fs::write(crate::paths::config_path_in(home.path()), r#"{"marking":"accent"}"#).unwrap();
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![TEAL, OWN, TEAL]);
    }

    #[test]
    fn marking_none_never_sets_the_accent() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), Some(r#"{"marking":"none"}"#), |_, _| {});
        let id = w.state.workspaces[0].id.clone();
        w.tick();
        assert!(w.serve(Request::List).ok);
        assert!(w.serve(activate_ws(&id)).ok);
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        assert!(w.serve(Request::Shutdown).ok);
        assert_eq!(w.ws.accent_sets(), vec![]);
    }

    #[test]
    fn wallpaper_mode_never_touches_the_accent() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), Some(r#"{"marking":"wallpaper"}"#), |_, _| {});
        let id = w.state.workspaces[0].id.clone();
        w.tick();
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        assert!(w.serve(activate_ws(&id)).ok);
        let sets = w.ws.wallpapers();
        assert_eq!(sets.len(), 1, "{sets:?}");
        assert_eq!(sets[0].0, desk);
        assert!(sets[0].1.ends_with("teal-dark.bmp"), "{sets:?}");
        assert!(std::path::Path::new(&sets[0].1).exists());
        assert_eq!(w.ws.accent_sets(), vec![]);
    }

    #[test]
    fn leaving_accent_for_wallpaper_restores_the_accent() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, desk) = accent_worker(home.path(), None, |_, _| {});
        w.ws.switch_to(&desk).unwrap();
        w.tick();
        std::fs::write(crate::paths::config_path_in(home.path()), r#"{"marking":"wallpaper"}"#).unwrap();
        w.tick();
        w.tick();
        assert_eq!(w.ws.accent_sets(), vec![TEAL, OWN]);
        assert_eq!(w.ws.wallpapers().len(), 1);
    }

    #[test]
    fn wallpaper_failure_is_logged_once() {
        let home = tempfile::tempdir().unwrap();
        // A file where the wallpapers directory belongs makes every write fail.
        std::fs::write(home.path().join("wallpapers"), b"x").unwrap();
        let (mut w, _) = accent_worker(home.path(), Some(r#"{"marking":"wallpaper"}"#), |_, _| {});
        w.tick();
        w.tick();
        assert!(w.serve(Request::List).ok);
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert_eq!(log.matches("marking: wallpaper").count(), 1, "{log}");
    }

    #[test]
    fn accent_failure_is_logged_once_and_requests_succeed() {
        let home = tempfile::tempdir().unwrap();
        let (mut w, _) = accent_worker(home.path(), None, |_, f| f.fail_accent(true));
        w.tick();
        w.tick();
        assert!(w.serve(Request::List).ok);
        let log = std::fs::read_to_string(log_path_in(home.path())).unwrap();
        assert_eq!(log.matches("injected accent failure").count(), 1, "{log}");
    }

    #[test]
    fn status_reports_hotkey_state() {
        let home = tempfile::tempdir().unwrap();
        let (dispatch, worker) = spawn_worker(FakeWinSys::new(), home.path()).unwrap();
        set_hotkey_status("registered Win+Alt+Space".into());
        let r = dispatch(Request::Status);
        assert!(r.ok, "{}", r.message);
        let expected = format!(
            "daemon pid {}, hotkey: registered Win+Alt+Space, state: {}",
            std::process::id(),
            state_path_in(home.path()).display()
        );
        assert_eq!(r.message, expected);
        drop(dispatch);
        worker.join().unwrap();
    }

    #[test]
    fn ui_dispatch_saves_state() {
        let home = tempfile::tempdir().unwrap();
        let pipe = format!(r"\\.\pipe\linch-test-{}", uuid::Uuid::new_v4());
        let f = FakeWinSys::new();
        let (s, _, _, _) = setup(&f);
        let (id, before) = (s.workspaces[0].id.clone(), s.workspaces[0].last_active);
        state::save(&state_path_in(home.path()), &s).unwrap();

        let (tx, rx) = mpsc::channel();
        let ui: Box<dyn FnOnce(Dispatch) + Send> = Box::new(move |d: Dispatch| {
            tx.send(d(activate_ws(&id))).unwrap();
        });
        let (h_, p) = (home.path().to_path_buf(), pipe.clone());
        let daemon = thread::spawn(move || run_with(f, h_, p, Some(ui)));

        let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(r.ok, "{}", r.message);
        let saved = state::load(&state_path_in(home.path())).unwrap();
        assert!(saved.workspaces[0].last_active > before);

        let r = crate::client::send_with(&Request::Shutdown, &pipe, &|| Ok(())).unwrap();
        assert!(r.ok, "{}", r.message);
        daemon.join().unwrap().unwrap();
    }
}
