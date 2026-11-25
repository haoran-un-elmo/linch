//! Platform spike: checks foreground-window class, virtual desktop operations
//! (winvd) and detached process spawning on this machine.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    let v = &mut *(lp.0 as *mut Vec<isize>);
    if IsWindowVisible(h).as_bool() {
        v.push(h.0 as isize);
    }
    BOOL(1)
}

fn windows_now() -> Vec<isize> {
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn check(name: &str, ok: bool) -> bool {
    println!("{} {}", if ok { "PASS" } else { "FAIL" }, name);
    ok
}

fn names() -> Vec<String> {
    winvd::get_desktops()
        .unwrap()
        .iter()
        .map(|d| d.get_name().unwrap_or_default())
        .collect()
}

fn fg() {
    let h = unsafe { GetForegroundWindow() };
    let c = class_of(h);
    println!("foreground hwnd={:?} class={}", h.0, c);
    if c == "CASCADIA_HOSTING_WINDOW_CLASS" {
        println!("PASS foreground is Windows Terminal");
    } else {
        println!("INCONCLUSIVE foreground is not a terminal (needs manual check)");
    }
}

fn desktops() {
    let before_names = names();
    println!("desktops before: {:?}", before_names);
    let start_count = winvd::get_desktop_count().unwrap();
    let original = winvd::get_current_desktop().unwrap();

    let before = windows_now();
    let mut child = Command::new("notepad.exe").spawn().expect("spawn notepad");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut hwnd: Option<HWND> = None;
    while Instant::now() < deadline && hwnd.is_none() {
        sleep(Duration::from_millis(200));
        for h in windows_now() {
            if !before.contains(&h) && class_of(HWND(h as _)) == "Notepad" {
                hwnd = Some(HWND(h as _));
            }
        }
    }
    let Some(hwnd) = hwnd else {
        check("find notepad window", false);
        let _ = child.kill();
        return;
    };
    check("find notepad window", true);

    let spike = winvd::create_desktop().expect("create_desktop");
    spike.set_name("linch-spike").expect("set_name");
    check("name read-back", spike.get_name().unwrap() == "linch-spike");
    check(
        "move_window_to_desktop",
        winvd::move_window_to_desktop(spike, &hwnd).is_ok(),
    );
    check(
        "is_window_on_desktop",
        winvd::is_window_on_desktop(spike, hwnd).unwrap_or(false),
    );
    check("switch to spike", winvd::switch_desktop(spike).is_ok());
    sleep(Duration::from_secs(1));
    check("switch back", winvd::switch_desktop(original).is_ok());
    check(
        "remove_desktop",
        winvd::remove_desktop(spike, original).is_ok(),
    );
    sleep(Duration::from_millis(500));
    check("window survived removal", unsafe { IsWindow(hwnd).as_bool() });
    unsafe {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    sleep(Duration::from_secs(1));
    let _ = child.kill();
    check(
        "desktop count restored",
        winvd::get_desktop_count().unwrap() == start_count,
    );
    let after_names = names();
    println!("desktops after: {:?}", after_names);
    check("desktop names unchanged", after_names == before_names);
}

fn spawn() {
    const DETACHED_PROCESS: u32 = 0x8;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let exe = std::env::current_exe().unwrap();
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    let child = Command::new(&exe)
        .arg("sleep")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(base | CREATE_BREAKAWAY_FROM_JOB)
        .spawn();
    let (child, flags) = match child {
        Ok(c) => (c, "DETACHED|NEW_PROCESS_GROUP|NO_WINDOW|BREAKAWAY"),
        Err(e) => {
            println!("with BREAKAWAY failed: {e}; retrying without");
            let c = Command::new(&exe)
                .arg("sleep")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(base)
                .spawn()
                .expect("spawn");
            (c, "DETACHED|NEW_PROCESS_GROUP|NO_WINDOW")
        }
    };
    println!("flags={flags}");
    println!("child pid={}", child.id());
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("fg") => fg(),
        Some("desktops") => desktops(),
        Some("spawn") => spawn(),
        Some("sleep") => {
            // Heartbeat so a survival check can see when the child dies.
            let log = std::env::temp_dir().join("linch-spike-sleep.log");
            for i in 0..60 {
                let _ = std::fs::write(&log, format!("pid={} tick={}\n", std::process::id(), i));
                sleep(Duration::from_secs(1));
            }
        }
        _ => println!("usage: spike <fg|desktops|spawn|sleep>"),
    }
}
