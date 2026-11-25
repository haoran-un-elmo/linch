//! linchd.exe: the linch daemon with the palette and hotkey, as a GUI-subsystem
//! program so starting it (e.g. from the Run key at logon) opens no console.
//! `linchd.exe open <url>` is instead a client: the default-browser handler.
#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::process::ExitCode;

use linch::client::{self, Opened};
use linch::winsys::{RealWinSys, WinSys};
use linch::{daemon, palette, paths};
use windows::Win32::System::Environment::GetCommandLineW;
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

#[derive(Debug, PartialEq)]
enum Mode {
    Daemon,
    Open(String),
    Exit,
}

/// No arguments (`args`, program excluded): the daemon. `open <url>`: open
/// the link, taken from the raw `cmdline` (see `open_url`). Anything else exits.
fn mode(args: &[OsString], cmdline: &str) -> Mode {
    match args {
        [] => Mode::Daemon,
        [cmd, ..] if cmd == "open" => open_url(cmdline).map_or(Mode::Exit, Mode::Open),
        _ => Mode::Exit,
    }
}

/// The URL in command line `<program> open <url>`: everything after `open`,
/// trimmed, without one outer pair of quotes. The registry runs
/// `"linchd.exe" open "%1"` with %1 unescaped, so a `"` in the URL would split
/// it into several `argv` entries.
fn open_url(cmdline: &str) -> Option<String> {
    // The program name is quoted up to the next `"`, else ends at whitespace.
    let rest = match cmdline.strip_prefix('"') {
        Some(r) => &r[r.find('"')? + 1..],
        None => cmdline.trim_start_matches(|c: char| !c.is_whitespace()),
    };
    let rest = rest.trim_start().strip_prefix("open")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let tail = rest.trim();
    let url = match tail.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(inner) => inner,
        None => tail,
    };
    (!url.is_empty()).then(|| url.to_string())
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let cmdline = unsafe { GetCommandLineW().to_string() }.unwrap_or_default();
    match mode(&args, &cmdline) {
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

    const EXE: &str = r#""C:\Users\a b\linchd.exe""#;

    fn mode_of(args: &[&str], cmdline: &str) -> Mode {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        mode(&args, cmdline)
    }

    #[test]
    fn no_args_runs_the_daemon() {
        assert_eq!(mode_of(&[], EXE), Mode::Daemon);
    }

    #[test]
    fn open_takes_the_url_from_the_command_line() {
        let line = format!(r#"{EXE} open "https://x/?a=1&b""#);
        let want = Mode::Open("https://x/?a=1&b".into());
        assert_eq!(mode_of(&["open", "https://x/?a=1&b"], &line), want);
    }

    #[test]
    fn anything_else_exits() {
        assert_eq!(mode_of(&["open"], &format!("{EXE} open")), Mode::Exit);
        assert_eq!(mode_of(&["daemon"], &format!("{EXE} daemon")), Mode::Exit);
        assert_eq!(mode_of(&["x", "http://a"], &format!("{EXE} x http://a")), Mode::Exit);
    }

    // The registry runs `"linchd.exe" open "%1"`; a `"` in %1 would split it
    // into several arguments.
    #[test]
    fn url_is_the_raw_tail_after_open() {
        let cases = [
            (r#"{EXE} open "https://x/?q="a b"&c""#, Some(r#"https://x/?q="a b"&c"#)),
            ("{EXE} open https://x", Some("https://x")),
            ("{EXE}   open   \"https://x\"  ", Some("https://x")),
            (r#"C:\linchd.exe open "a b""#, Some("a b")),
            (r#"C:\linchd.exe open "x"#, Some("\"x")),
            ("{EXE} open", None),
            ("{EXE} open   ", None),
            (r#"{EXE} open """#, None),
            ("{EXE} opener x", None),
            ("{EXE} x open y", None),
        ];
        for (line, want) in cases {
            let line = line.replace("{EXE}", EXE);
            assert_eq!(open_url(&line).as_deref(), want, "{line}");
        }
    }
}
