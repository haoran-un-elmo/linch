//! linchd.exe: the linch daemon with the palette and hotkey, as a GUI-subsystem
//! program so starting it (e.g. from the Run key at logon) opens no console.
//! `linchd.exe open <url>` is instead a client: the default-browser handler.
#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::process::ExitCode;

use linch::client::{self, Opened};
use linch::winsys::{RealWinSys, WinSys};
use linch::{daemon, palette, paths};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

#[derive(Debug, PartialEq)]
enum Mode {
    Daemon,
    Open(String),
    Exit,
}

/// No arguments: the daemon. `open <url>`: open the link. Anything else exits.
fn mode(args: impl IntoIterator<Item = OsString>) -> Mode {
    let args: Vec<OsString> = args.into_iter().collect();
    match args.as_slice() {
        [] => Mode::Daemon,
        [cmd, url] if cmd == "open" => url.to_str().map_or(Mode::Exit, |u| Mode::Open(u.into())),
        _ => Mode::Exit,
    }
}

fn main() -> ExitCode {
    match mode(std::env::args_os().skip(1)) {
        Mode::Daemon => {}
        Mode::Open(url) => {
            open(&url);
            return ExitCode::SUCCESS;
        }
        Mode::Exit => return ExitCode::SUCCESS,
    }
    let ui: daemon::Ui = Box::new(palette::win32::run);
    // Errors are already in the daemon log; there is no console to print to.
    match daemon::run_with(RealWinSys, paths::linch_home(), paths::pipe_name(), Some(ui)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Opens `url` via the daemon (`client::open_link`), logging anything but success.
fn open(url: &str) {
    // The app that opened the link is in the foreground and launched us, so we
    // may pass foreground rights on: the daemon then can focus Chrome.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let chrome = |u: &str| RealWinSys.launch(&RealWinSys.chrome_path()?, &[u.to_string()]);
    match client::open_link(url, client::send, chrome) {
        Ok(Opened::ByDaemon) => {}
        Ok(Opened::Fallback) => {
            daemon::log(&format!("open {url:?}: daemon failed; opened in Chrome"))
        }
        Ok(Opened::Refused) => daemon::log(&format!("open {url:?}: refused, not a web URL")),
        Ok(Opened::Unknown(e)) => daemon::log(&format!("open {url:?}: {e}")),
        Err(e) => daemon::log(&format!("open {url:?}: opening Chrome failed: {e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode_of(args: &[&str]) -> Mode {
        mode(args.iter().map(OsString::from))
    }

    #[test]
    fn no_args_runs_the_daemon() {
        assert_eq!(mode_of(&[]), Mode::Daemon);
    }

    #[test]
    fn open_with_one_url_opens_it() {
        assert_eq!(mode_of(&["open", "https://x/?a=1&b"]), Mode::Open("https://x/?a=1&b".into()));
    }

    #[test]
    fn anything_else_exits() {
        for args in [&["open"][..], &["open", "a", "b"], &["daemon"], &["x", "http://a"]] {
            assert_eq!(mode_of(args), Mode::Exit, "{args:?}");
        }
    }
}
