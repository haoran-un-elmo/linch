//! linch: turns Windows Terminal windows into named virtual desktops.
pub mod accent;
pub mod browser;
pub mod close;
pub mod colour;
pub mod config;
#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod daemon;
pub mod detect;
pub mod hook;
pub mod ipc;
pub mod list;
pub mod move_window;
pub mod naming;
pub mod new_workspace;
pub mod palette;
pub mod paths;
#[cfg(windows)]
pub mod process;
pub mod restore;
pub mod state;
pub mod wallpaper;
pub mod wincontext;
pub mod workspace;
pub mod winsys;
