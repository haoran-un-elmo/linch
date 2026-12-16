//! Starts Windows processes that inherit none of our handles.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, OpenProcessToken, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, STARTUPINFOW,
};

/// Whether this process runs elevated (admin token); false if the token is unreadable.
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Runs `cmdline` with `flags` and returns without waiting. Uses
/// `CreateProcessW` with handle inheritance off: `std::process::Command`
/// always inherits handles, and an inherited WSL interop pipe makes a WSL
/// caller wait for the child to exit.
pub fn spawn(cmdline: &OsStr, flags: PROCESS_CREATION_FLAGS) -> windows::core::Result<()> {
    let mut cmdline: Vec<u16> = cmdline.encode_wide().chain([0]).collect();
    // Off the WSL share, so the child does not keep a `\\wsl.localhost` directory open.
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

/// `program` and `args` as one command line that `CommandLineToArgvW` (and
/// the C runtime) splits back into the same arguments.
pub fn command_line(program: &str, args: &[String]) -> String {
    let mut line = String::new();
    for (i, arg) in std::iter::once(program).chain(args.iter().map(String::as_str)).enumerate() {
        if i > 0 {
            line.push(' ');
        }
        push_quoted(&mut line, arg);
    }
    line
}

/// Backslashes are literal except before a `"`, where they must be doubled.
fn push_quoted(line: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                line.extend(std::iter::repeat('\\').take(2 * backslashes + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.extend(std::iter::repeat('\\').take(backslashes));
                line.push(c);
                backslashes = 0;
            }
        }
    }
    line.extend(std::iter::repeat('\\').take(2 * backslashes));
    line.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        command_line("wt.exe", &args)
    }

    #[test]
    fn plain_args_are_unquoted() {
        assert_eq!(line(&["-w", "new", r"C:\a\b"]), r"wt.exe -w new C:\a\b");
    }

    #[test]
    fn args_with_spaces_or_empty_are_quoted() {
        assert_eq!(line(&["/home/x/my dir", ""]), r#"wt.exe "/home/x/my dir" """#);
        assert_eq!(
            command_line(r"C:\Program Files\x.exe", &[]),
            r#""C:\Program Files\x.exe""#
        );
    }

    #[test]
    fn quotes_and_trailing_backslashes_are_escaped() {
        assert_eq!(line(&[r#"a"b"#]), r#"wt.exe "a\"b""#);
        assert_eq!(line(&[r#"a\"b"#]), r#"wt.exe "a\\\"b""#);
        assert_eq!(line(&[r"C:\my dir\"]), r#"wt.exe "C:\my dir\\""#);
    }
}
