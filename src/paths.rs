//! Filesystem and pipe locations used by the daemon and CLI.
use std::path::{Path, PathBuf};

/// `$LINCH_HOME`, else `%LOCALAPPDATA%\linch`.
pub fn linch_home() -> PathBuf {
    if let Some(home) = std::env::var_os("LINCH_HOME") {
        return PathBuf::from(home);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("linch")
}

pub fn state_path() -> PathBuf {
    state_path_in(&linch_home())
}

pub fn log_path() -> PathBuf {
    log_path_in(&linch_home())
}

pub fn state_path_in(home: &Path) -> PathBuf {
    home.join("state.json")
}

pub fn config_path_in(home: &Path) -> PathBuf {
    home.join("config.json")
}

pub fn log_path_in(home: &Path) -> PathBuf {
    home.join("daemon.log")
}

/// `$LINCH_PIPE`, else `\\.\pipe\linch`.
pub fn pipe_name() -> String {
    std::env::var("LINCH_PIPE").unwrap_or_else(|_| r"\\.\pipe\linch".to_string())
}
