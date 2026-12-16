//! End-to-end daemon tests over a real named pipe, with a fake WinSys.
#![cfg(windows)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use linch::client::{send_with, send_with_timeout};
use linch::daemon::run;
use linch::ipc::{Request, Response};
use linch::state::Status;
use linch::winsys::{DesktopInfo, FakeWinSys, WinSys};
use linch::workspace::{AttachRequest, TERMINAL_CLASS};

fn unique_pipe() -> String {
    format!(r"\\.\pipe\linch-test-{}", uuid::Uuid::new_v4())
}

fn start<W: WinSys + Send + 'static>(
    ws: W,
    home: &Path,
    pipe: &str,
) -> JoinHandle<anyhow::Result<()>> {
    let (home, pipe) = (home.to_path_buf(), pipe.to_string());
    thread::spawn(move || run(ws, home, pipe))
}

fn no_spawn() -> anyhow::Result<()> {
    Ok(())
}

fn shutdown(pipe: &str, daemon: JoinHandle<anyhow::Result<()>>) {
    let r = send_with(&Request::Shutdown, pipe, &no_spawn).unwrap();
    assert!(r.ok, "{}", r.message);
    daemon.join().unwrap().unwrap();
}

fn ping(pipe: &str) -> Response {
    send_with(&Request::Ping, pipe, &no_spawn).unwrap()
}

#[test]
fn ping_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let daemon = start(FakeWinSys::new(), home.path(), &pipe);
    assert_eq!(ping(&pipe), Response::ok("pong"));
    shutdown(&pipe, daemon);
}

fn attach_100() -> Request {
    Request::Attach(AttachRequest {
        hwnd: 100,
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
    })
}

/// A fake with terminal window 100 on desktop "Main".
fn fake_with_terminal() -> FakeWinSys {
    let f = FakeWinSys::new();
    let main = f.add_desktop("Main");
    f.add_window(100, TERMINAL_CLASS, &main);
    f
}

#[test]
fn attach_persists_to_state_file() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let daemon = start(fake_with_terminal(), home.path(), &pipe);

    let r = send_with(&attach_100(), &pipe, &no_spawn).unwrap();
    assert!(r.ok, "{}", r.message);
    assert_eq!(r.message, r#"Workspace "xyz: a""#);

    let saved = linch::state::load(&home.path().join("state.json")).unwrap();
    assert_eq!(saved.workspaces.len(), 1);
    assert_eq!(saved.workspaces[0].name, "xyz: a");
    assert_eq!(saved.workspaces[0].terminal_hwnd, Some(100));
    shutdown(&pipe, daemon);
}

#[test]
fn new_workspace_over_pipe() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let f = fake_with_terminal();
    let main = f.current().unwrap();
    f.add_window(200, "Notepad", &main);
    f.set_title(200, "notes.txt - Notepad");
    f.on_launch(|program, _| (program == "wt.exe").then_some((500, TERMINAL_CLASS)));
    let daemon = start(f, home.path(), &pipe);

    let r = send_with(&Request::NewWorkspace { hwnd: 200 }, &pipe, &no_spawn).unwrap();
    assert!(r.ok, "{}", r.message);
    assert_eq!((r.switched_to.as_deref(), r.focus_hwnd), (Some("notes.txt"), Some(500)));
    // The reply is logged by the daemon, so it must not carry the window title.
    assert!(!r.message.contains("notes.txt"), "{}", r.message);
    let bad = send_with(&Request::NewWorkspace { hwnd: 999 }, &pipe, &no_spawn).unwrap();
    assert!(!bad.ok);
    shutdown(&pipe, daemon);
}

#[test]
fn rename_workspace_over_pipe() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let daemon = start(fake_with_terminal(), home.path(), &pipe);
    assert!(send_with(&attach_100(), &pipe, &no_spawn).unwrap().ok);
    let id = linch::state::load(&home.path().join("state.json")).unwrap().workspaces[0].id.clone();

    let req = Request::RenameWorkspace { id, name: " secret-name ".into() };
    let r = send_with(&req, &pipe, &no_spawn).unwrap();
    assert!(r.ok, "{}", r.message);
    assert_eq!(r.message, "secret-name");
    let bad = Request::RenameWorkspace { id: "nope".into(), name: "x".into() };
    assert!(!send_with(&bad, &pipe, &no_spawn).unwrap().ok);
    shutdown(&pipe, daemon);

    let saved = linch::state::load(&home.path().join("state.json")).unwrap();
    assert_eq!(saved.workspaces[0].name, "secret-name");
    assert_eq!(saved.workspaces[0].name_source, linch::state::NameSource::Manual);
    let log = std::fs::read_to_string(home.path().join("daemon.log")).unwrap();
    assert!(log.contains("rename workspace"), "{log}");
}

#[test]
fn second_daemon_exits_when_one_is_running() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let daemon = start(FakeWinSys::new(), home.path(), &pipe);
    assert!(ping(&pipe).ok);

    let (tx, rx) = mpsc::channel();
    let (h, p): (PathBuf, String) = (home.path().to_path_buf(), pipe.clone());
    thread::spawn(move || tx.send(run(FakeWinSys::new(), h, p).is_ok()).unwrap());
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(true));

    assert!(ping(&pipe).ok);
    shutdown(&pipe, daemon);
}

#[test]
fn concurrent_clients_both_succeed() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let home_path = home.path().to_path_buf();

    let clients: Vec<_> = (0..2)
        .map(|_| {
            let (pipe, home) = (pipe.clone(), home_path.clone());
            thread::spawn(move || {
                let spawn = || {
                    let (h, p) = (home.clone(), pipe.clone());
                    thread::spawn(move || run(FakeWinSys::new(), h, p));
                    Ok(())
                };
                send_with(&Request::Ping, &pipe, &spawn).unwrap()
            })
        })
        .collect();
    for c in clients {
        assert_eq!(c.join().unwrap(), Response::ok("pong"));
    }
    let r = send_with(&Request::Shutdown, &pipe, &no_spawn).unwrap();
    assert!(r.ok);
}

#[test]
fn silent_client_does_not_block_others() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let daemon = start(FakeWinSys::new(), home.path(), &pipe);
    assert!(ping(&pipe).ok);

    use interprocess::local_socket::{prelude::*, GenericFilePath, Stream};
    let _silent = Stream::connect(pipe.as_str().to_fs_name::<GenericFilePath>().unwrap()).unwrap();
    assert_eq!(ping(&pipe), Response::ok("pong"));
    shutdown(&pipe, daemon);
}

/// Test controls shared with a `Shared` the daemon owns.
#[derive(Default)]
struct Knobs {
    /// Every thread that has called into the `WinSys`.
    threads: Mutex<HashSet<ThreadId>>,
    /// `desktops()` blocks while set.
    block: AtomicBool,
    /// `desktops()` panics while set.
    panic: AtomicBool,
}

/// Lets a test keep a handle on the fake the daemon owns, and steer it via `Knobs`.
struct Shared(Arc<FakeWinSys>, Arc<Knobs>);

fn shared(f: FakeWinSys) -> (Shared, Arc<FakeWinSys>, Arc<Knobs>) {
    let (f, k) = (Arc::new(f), Arc::new(Knobs::default()));
    (Shared(f.clone(), k.clone()), f, k)
}

impl Shared {
    fn note(&self) {
        self.1.threads.lock().unwrap().insert(thread::current().id());
    }
}

impl WinSys for Shared {
    fn is_window(&self, h: i64) -> bool {
        self.note();
        self.0.is_window(h)
    }
    fn window_class(&self, h: i64) -> Option<String> {
        self.note();
        self.0.window_class(h)
    }
    fn desktops(&self) -> anyhow::Result<Vec<DesktopInfo>> {
        self.note();
        while self.1.block.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
        if self.1.panic.load(Ordering::SeqCst) {
            panic!("injected panic");
        }
        self.0.desktops()
    }
    fn current_desktop(&self) -> anyhow::Result<String> {
        self.note();
        self.0.current_desktop()
    }
    fn create_desktop(&self, n: &str) -> anyhow::Result<String> {
        self.note();
        self.0.create_desktop(n)
    }
    fn rename_desktop(&self, g: &str, n: &str) -> anyhow::Result<()> {
        self.note();
        self.0.rename_desktop(g, n)
    }
    fn move_window(&self, h: i64, g: &str) -> anyhow::Result<()> {
        self.note();
        self.0.move_window(h, g)
    }
    fn switch_to(&self, g: &str) -> anyhow::Result<()> {
        self.note();
        self.0.switch_to(g)
    }
    fn remove_desktop(&self, g: &str) -> anyhow::Result<()> {
        self.note();
        self.0.remove_desktop(g)
    }
    fn windows_on_desktop(&self, g: &str) -> anyhow::Result<Vec<i64>> {
        self.note();
        self.0.windows_on_desktop(g)
    }
    fn is_minimized(&self, h: i64) -> bool {
        self.note();
        self.0.is_minimized(h)
    }
    fn focus_window(&self, h: i64) -> anyhow::Result<()> {
        self.note();
        self.0.focus_window(h)
    }
    fn launch(&self, p: &str, a: &[String]) -> anyhow::Result<()> {
        self.note();
        self.0.launch(p, a)
    }
    fn top_windows(&self, c: &str) -> anyhow::Result<Vec<i64>> {
        self.note();
        self.0.top_windows(c)
    }
    fn is_chrome_window(&self, h: i64) -> bool {
        self.note();
        self.0.is_chrome_window(h)
    }
    fn close_window(&self, h: i64) -> anyhow::Result<()> {
        self.note();
        self.0.close_window(h)
    }
    fn chrome_path(&self) -> anyhow::Result<String> {
        self.note();
        self.0.chrome_path()
    }
    fn window_list(&self) -> anyhow::Result<Vec<linch::winsys::WindowInfo>> {
        self.note();
        self.0.window_list()
    }
    fn accent(&self) -> anyhow::Result<linch::state::Accent> {
        self.note();
        self.0.accent()
    }
    fn set_accent(&self, a: linch::state::Accent) -> anyhow::Result<()> {
        self.note();
        self.0.set_accent(a)
    }
    fn light_mode(&self) -> bool {
        self.note();
        self.0.light_mode()
    }
    fn set_wallpaper(&self, g: &str, p: &str) -> anyhow::Result<()> {
        self.note();
        self.0.set_wallpaper(g, p)
    }
}

/// Polls `cond` every 50 ms for up to 5 s.
fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

// winvd keeps per-thread COM objects, so every WinSys call must come from one thread.
#[test]
fn winsys_is_used_from_one_thread() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let (ws, _f, knobs) = shared(fake_with_terminal());
    let daemon = start(ws, home.path(), &pipe);
    assert!(send_with(&attach_100(), &pipe, &no_spawn).unwrap().ok);
    let clients: Vec<_> = (0..3)
        .map(|_| {
            let pipe = pipe.clone();
            thread::spawn(move || send_with(&Request::List, &pipe, &no_spawn).unwrap())
        })
        .collect();
    for c in clients {
        assert!(c.join().unwrap().ok);
    }
    // Lets at least one terminal-watch tick run.
    thread::sleep(Duration::from_millis(1500));
    shutdown(&pipe, daemon);
    assert_eq!(knobs.threads.lock().unwrap().len(), 1);
}

#[test]
fn worker_panic_is_logged_and_worker_survives() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let (ws, _f, knobs) = shared(fake_with_terminal());
    let daemon = start(ws, home.path(), &pipe);
    assert!(ping(&pipe).ok);

    knobs.panic.store(true, Ordering::SeqCst);
    let r = send_with(&Request::List, &pipe, &no_spawn).unwrap();
    assert!(!r.ok);
    assert!(r.message.contains("injected panic"), "{}", r.message);
    let log_path = home.path().join("daemon.log");
    let log = || std::fs::read_to_string(&log_path).unwrap_or_default();
    wait_for("a logged watcher panic", || log().contains("watcher: panicked: injected panic"));

    knobs.panic.store(false, Ordering::SeqCst);
    assert_eq!(ping(&pipe), Response::ok("pong"));
    assert!(send_with(&Request::List, &pipe, &no_spawn).unwrap().ok);
    shutdown(&pipe, daemon);
}

#[test]
fn watcher_closes_dead_terminal_and_saves() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let (ws, f, _) = shared(fake_with_terminal());
    let daemon = start(ws, home.path(), &pipe);
    assert!(send_with(&attach_100(), &pipe, &no_spawn).unwrap().ok);
    assert_eq!(f.desktop_count(), 2);

    f.remove_window(100);
    let state_file = home.path().join("state.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        // Raw read, not state::load: a read racing the daemon's save must not move the file aside.
        let saved = std::fs::read(&state_file).ok();
        let s = saved.and_then(|b| serde_json::from_slice::<linch::state::State>(&b).ok());
        if s.is_some_and(|s| s.workspaces[0].status == Status::Closed) {
            break;
        }
        assert!(Instant::now() < deadline, "watcher never closed the workspace");
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(f.desktop_count(), 1);
    shutdown(&pipe, daemon);
}

#[test]
fn corrupt_state_is_logged() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    std::fs::write(home.path().join("state.json"), "{not json").unwrap();
    let daemon = start(FakeWinSys::new(), home.path(), &pipe);
    assert!(ping(&pipe).ok);
    shutdown(&pipe, daemon);
    assert!(home.path().join("state.json.bad").exists());
    let log = std::fs::read_to_string(home.path().join("daemon.log")).unwrap();
    assert!(log.contains("state.json.bad"), "{log}");
}

#[test]
fn client_gives_up_when_daemon_is_stuck() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let (ws, _f, knobs) = shared(fake_with_terminal());
    let daemon = start(ws, home.path(), &pipe);
    assert!(ping(&pipe).ok);

    knobs.block.store(true, Ordering::SeqCst);
    let t = Instant::now();
    let timeout = Duration::from_millis(500);
    let err = send_with_timeout(&Request::List, &pipe, &no_spawn, timeout).unwrap_err();
    assert!(err.to_string().starts_with("linch daemon not responding (see "), "{err}");
    assert!(err.to_string().ends_with("daemon.log)"), "{err}");
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());

    knobs.block.store(false, Ordering::SeqCst);
    shutdown(&pipe, daemon);
}

#[test]
fn cleanup_failure_is_logged_and_list_still_answers() {
    let home = tempfile::tempdir().unwrap();
    let pipe = unique_pipe();
    let (ws, f, _) = shared(fake_with_terminal());
    let daemon = start(ws, home.path(), &pipe);
    assert!(send_with(&attach_100(), &pipe, &no_spawn).unwrap().ok);
    let saved = linch::state::load(&home.path().join("state.json")).unwrap();
    f.fail_lookup(Some(saved.workspaces[0].desktop_guid.as_deref().unwrap()));
    f.remove_window(100);

    let r = send_with(&Request::List, &pipe, &no_spawn).unwrap();
    assert!(r.ok, "{}", r.message);
    assert!(r.state.is_some());
    let log = std::fs::read_to_string(home.path().join("daemon.log")).unwrap();
    assert!(log.contains("list: closing dead terminals:"), "{log}");
    assert!(log.contains("injected lookup failure"), "{log}");
    f.fail_lookup(None);
    shutdown(&pipe, daemon);
}
