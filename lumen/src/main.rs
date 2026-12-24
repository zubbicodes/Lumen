//! Lumen: a light glass desktop for Windows. Run with no arguments to start; see `--help`.
#![windows_subsystem = "windows"]
mod apps;
mod calc;
mod clock;
mod find;
mod gfx;
mod shell;
mod sky;
mod sys;

use std::{io::Write, process::Command, time::{Duration, Instant}};
use windows::{Win32::{Foundation::*, System::{Com::*, Threading::CreateMutexW}, UI::WindowsAndMessaging::*}, core::*};

pub fn log(s: &str) {
    let Some(p) = std::env::current_exe().ok().map(|e| e.with_file_name("lumen.log")) else { return };
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 200_000) { let _ = std::fs::write(&p, ""); }
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(p) { let _ = writeln!(f, "{s}"); }
}

fn main() {
    std::panic::set_hook(Box::new(|i| log(&format!("panic: {i}"))));
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("--shell") => if let Err(e) = shell::run(a.get(1).is_some_and(|x| x == "1")) { log(&format!("fatal: {e}")); std::process::exit(1); },
        Some("--quit") => unsafe { if let Ok(h) = FindWindowW(gfx::CLASS, w!("Lumen Bar")) { let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)); } },
        Some("--restore-taskbar") => sys::restore_taskbar(false),
        Some("--autostart") => sys::set_autostart(a.get(1).is_none_or(|x| x != "off")),
        Some("--wallpaper") => if let Some(p) = a.get(1) { unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); } sys::set_wallpaper(p); },
        Some("--find") => find::probe(&a[1..].join(" ")),
        Some("--clock-preview") => { unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); } if clock::preview(&a[1..]).is_none() { std::process::exit(1); } }
        _ => supervise(),
    }
}

/// Tiny parent process: if the shell ever dies, the Windows taskbar comes back and the shell is restarted.
fn supervise() {
    let _one = unsafe { CreateMutexW(None, true, w!("Local\\LumenSupervisor")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS { return; }
    let auto = sys::taskbar_autohide(); let Ok(me) = std::env::current_exe() else { return };
    let mut crashes: Vec<Instant> = vec![];
    loop {
        let code = Command::new(&me).args(["--shell", if auto { "1" } else { "0" }]).status().ok().and_then(|s| s.code());
        match code { Some(0) => { log("quit"); return } Some(3) => continue, _ => {} }
        log(&format!("shell exited: {code:?}")); sys::restore_taskbar(auto);
        crashes.retain(|t| t.elapsed() < Duration::from_secs(60)); crashes.push(Instant::now());
        if crashes.len() >= 3 { log("too many crashes; leaving the Windows taskbar in place"); return; }
        std::thread::sleep(Duration::from_secs(1));
    }
}
