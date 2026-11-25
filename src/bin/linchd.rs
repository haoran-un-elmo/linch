//! linchd.exe: the linch daemon with the palette and hotkey, as a GUI-subsystem
//! program so starting it (e.g. from the Run key at logon) opens no console.
#![windows_subsystem = "windows"]

use std::process::ExitCode;

use linch::{daemon, palette, paths, winsys};

fn main() -> ExitCode {
    let ui: daemon::Ui = Box::new(palette::win32::run);
    // Errors are already in the daemon log; there is no console to print to.
    match daemon::run_with(winsys::RealWinSys, paths::linch_home(), paths::pipe_name(), Some(ui)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
