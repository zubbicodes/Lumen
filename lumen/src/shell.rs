//! The desktop itself: top bar, notch, wallpaper clock, dock, launcher and control centre.
use crate::{apps::{self, AppEntry, Pixels}, calc, clock, find, gfx::*, sky::Sky, sys::{self, Cmd, Media, Net, Sampler, Stats}};
use std::{cell::RefCell, collections::HashMap, path::PathBuf, sync::mpsc::*, time::{Duration, Instant}};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Direct2D::Common::*, Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::*, Power::*, Shutdown::*, SystemInformation::GetLocalTime},
        UI::{Accessibility::*, Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

const MSG_RESULT: u32 = WM_APP + 1;
const MSG_EVENT: u32 = WM_APP + 2;
const MSG_APPBAR: u32 = WM_APP + 3;
const T_TICK: usize = 1;
const T_WINS: usize = 2;
const T_FRAME: usize = 3;
const T_PREVIEW: usize = 4;
/// Marks a synthetic mouse move, so hover effects can be tested without the real pointer.
const TEST_MOVE: usize = 0x8000;

const BAR_H: f32 = 32.0;
const GAP: f32 = 9.0;
const DOCK_GAP: f32 = 12.0;
const DOCK_WIN_H: f32 = 206.0;
/// Window preview strip and settings window, including room for their shadows.
const PV: (f32, f32) = (1120.0, 206.0);
const SET: (f32, f32) = (580.0, 640.0);
const TRASH: &str = "path:shell:RecycleBinFolder";

enum Job { Index, Icon(String, String) }
enum Pic { Thumb(usize, PathBuf), Wall(String, (f32, f32)) }
enum Res { Index(Vec<AppEntry>), Icon(String, Option<Pixels>), Thumb(usize, Pixels), Wall(Option<Pixels>, Option<Sky>), Media(Media), Files(String, Vec<String>) }

/// Things that may pump messages or call out to Windows; run after the app state is released.
enum Act { Launch(String), File(String), Reveal(String), Url(String), Copy(String), Do(Do), Focus(Vec<isize>), Raise(isize), Close(isize), Open(&'static str), Launcher, Pane(Pane), Desktop, AppMenu(usize), TrashMenu, LogoMenu, Wall(String) }

/// One-step actions shared by the moon menu, search and the control panel.
#[derive(PartialEq, Clone, Copy, Debug)]
enum Do { Mute, Volume(u8), Bright(u8), Dark(bool), Lock, Sleep, Restart, ShutDown, Desktop, EmptyBin, Walls, Settings, Notch, Tasks, Taskbar, Quit }
/// Name, other words that find it, icon, action.
const COMMANDS: &[(&str, &str, u32, Do)] = &[
    ("Mute or unmute", "sound volume silence", 0xE74F, Do::Mute), ("Dark mode", "theme night", 0xE708, Do::Dark(true)), ("Light mode", "theme day", 0xE706, Do::Dark(false)),
    ("Lock", "screen", 0xE72E, Do::Lock), ("Sleep", "suspend", 0xE708, Do::Sleep), ("Restart", "reboot", 0xE777, Do::Restart), ("Shut down", "power off shutdown", 0xE7E8, Do::ShutDown),
    ("Show desktop", "minimize windows", 0xE7F4, Do::Desktop), ("Empty Recycle Bin", "trash delete", 0xE74D, Do::EmptyBin), ("Wallpapers", "background picture", 0xEB9F, Do::Walls),
    ("Lumen settings", "preferences dock clock glass accent", 0xE713, Do::Settings), ("Notch on or off", "island", 0xE7F4, Do::Notch), ("Task Manager", "processes cpu", 0xE9D9, Do::Tasks),
    ("Show Windows taskbar", "tray", 0xE70D, Do::Taskbar), ("Quit Lumen", "exit close", 0xE711, Do::Quit)];
/// One line of search results.
enum Hit { Calc(calc::Answer), App(usize), Cmd(String, u32, Do), File(String), Site(String), Web(String) }
const ENGINES: [(&str, &str); 3] = [("Google", "https://www.google.com/search?q="), ("Bing", "https://www.bing.com/search?q="), ("DuckDuckGo", "https://duckduckgo.com/?q=")];

fn commands(q: &str) -> Vec<Hit> {
    let w = find::words(q); let Some(first) = w.first().filter(|w| w.len() > 1) else { return vec![] };
    if let (2, Some(n)) = (w.len(), w.get(1).and_then(|n| n.parse::<u32>().ok())) {
        let n = n.min(100) as u8;
        if "volume".starts_with(first.as_str()) { return vec![Hit::Cmd(format!("Set volume to {n}%"), 0xE995, Do::Volume(n))]; }
        if "brightness".starts_with(first.as_str()) { return vec![Hit::Cmd(format!("Set brightness to {}%", n.max(4)), 0xE706, Do::Bright(n.max(4)))]; }
    }
    let mut v: Vec<_> = COMMANDS.iter().filter(|c| { let all = find::words(&format!("{} {}", c.0, c.1)); w.iter().all(|w| all.iter().any(|a| a.starts_with(w.as_str()))) }).collect();
    v.sort_by_key(|c| !c.0.to_lowercase().starts_with(first.as_str())); v.into_iter().take(3).map(|c| Hit::Cmd(c.0.into(), c.2, c.3)).collect()
}
fn site(q: &str) -> Option<String> {
    if q.contains(char::is_whitespace) { return None; }
    if q.starts_with("https://") || q.starts_with("http://") { return Some(q.into()); }
    let host = q.split(['/', '?', ':']).next()?; let (name, tld) = host.rsplit_once('.')?;
    (!name.is_empty() && ["com", "org", "net", "io", "dev", "app", "ai", "co", "me", "tv", "gov", "edu", "uk", "pk", "in", "de", "fr", "us", "ca", "au"].contains(&tld.to_lowercase().as_str())).then(|| format!("https://{q}"))
}
fn encode(q: &str) -> String { q.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect() }
/// Files share one icon per type; programs and shortcuts keep their own.
fn file_icon(p: &str) -> String {
    let name = p.rsplit('\\').next().unwrap_or(p); let ext = name.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
    if ["exe", "lnk", "ico", "url"].contains(&ext.as_str()) { format!("path:{p}") } else { format!("type:{ext}") }
}

/// A window shown in the preview strip.
struct Shot { hwnd: isize, thumb: isize, size: (f32, f32), title: String }
enum Ctl { Slide(f32), Flag(bool), Pick(Vec<&'static str>, usize), Colour(usize) }
const ACCENTS: [u32; 8] = [0x2F8CFF, 0x8E6CFF, 0xFF5FA2, 0xFF6B5E, 0xFF9F2E, 0x3CC77A, 0x22B8C7, 0x8A94A6];

#[derive(PartialEq, Clone, Copy)]
enum Kind { Apps, Stats, App, Sep, Trash }
struct Item { kind: Kind, key: String, name: String, wins: Vec<isize>, pinned: bool, grow: Spring, lift: Spring }
impl Item {
    fn new(kind: Kind, key: &str, name: &str, pinned: bool) -> Item {
        let mut grow = Spring::new(0.0, 0.42, 0.78); grow.to = 1.0;
        Item { kind, key: key.into(), name: name.into(), wins: vec![], pinned, grow, lift: Spring::new(0.0, 0.42, 0.42) }
    }
}
#[derive(Clone, Copy)]
struct Slot { x: f32, w: f32, k: f32 }

#[derive(PartialEq, Clone, Copy, Debug)]
enum B { Logo, Name, Tray, Net, Vol, Batt, Search, Control, Date, Desktop }
/// What the drop-down panel shows; each bar icon opens only its own controls.
#[derive(PartialEq, Clone, Copy, Debug)]
enum Pane { All, Net, Vol, Batt, Walls }
impl Pane { fn icon(self) -> B { match self { Pane::All => B::Control, Pane::Net => B::Net, Pane::Vol => B::Vol, Pane::Batt => B::Batt, Pane::Walls => B::Logo } } }

struct Cfg { file: PathBuf, pins: Vec<String>, orig_wall: String, notch: bool, size: f32, mag: f32, tint: f32, accent: u32, clock: u8, behind: bool, slide: bool, engine: usize }
impl Cfg {
    fn new(file: PathBuf) -> Cfg { Cfg { file, pins: vec![], orig_wall: String::new(), notch: false, size: 50.0, mag: 0.44, tint: 1.0, accent: ACCENTS[0], clock: 0, behind: true, slide: true, engine: 0 } }
    fn load(file: PathBuf) -> Cfg {
        let mut c = Cfg::new(file); let num = |v: &str, a: f32, b: f32, d: f32| v.parse::<f32>().ok().filter(|v| v.is_finite()).map_or(d, |v| v.clamp(a, b));
        for l in std::fs::read_to_string(&c.file).unwrap_or_default().lines() {
            let Some((k, v)) = l.split_once('=') else { continue };
            match k {
                "pin" => c.pins.push(v.into()), "original_wallpaper" => c.orig_wall = v.into(), "notch" => c.notch = v == "on",
                "dock_size" => c.size = num(v, 36.0, 64.0, 50.0), "magnify" => c.mag = num(v, 0.0, 0.7, 0.44), "glass" => c.tint = num(v, 0.4, 2.2, 1.0),
                "accent" => c.accent = u32::from_str_radix(v, 16).unwrap_or(ACCENTS[0]) & 0xFFFFFF, "clock" => c.clock = match v { "solid" => 1, "hidden" => 2, _ => 0 },
                "clock_behind" => c.behind = v != "off", "dock_slides" => c.slide = v != "off", "search_with" => c.engine = ENGINES.iter().position(|e| e.0 == v).unwrap_or(0), _ => {}
            }
        }
        c
    }
    fn save(&self) {
        let on = |b| if b { "on" } else { "off" };
        let mut s = format!("original_wallpaper={}\nnotch={}\ndock_size={}\nmagnify={:.2}\nglass={:.2}\naccent={:06X}\nclock={}\nclock_behind={}\ndock_slides={}\nsearch_with={}\n", self.orig_wall, on(self.notch), self.size, self.mag, self.tint,
            self.accent, ["glass", "solid", "hidden"][self.clock as usize], on(self.behind), on(self.slide), ENGINES[self.engine].0);
        for p in &self.pins { s += &format!("pin={p}\n"); }
        if let Err(e) = std::fs::write(&self.file, s) { crate::log(&format!("config not saved: {e}")); }
    }
}

pub struct App {
    g: Gfx, s: f32, sw: f32, sh: f32, metrics: (i32, i32, u32), cfg: Cfg, autohide0: bool,
    menu_owner: HWND, bar: Panel, notch: Panel, clock: Panel, dock: Panel, launch: Panel, ctl: Panel, pv: Panel, set: Panel,
    pvo: Spring, pv_key: String, shots: Vec<Shot>, pv_over: bool, pv_hot: Option<(usize, bool)>, press: Option<(String, f32)>, moving: Option<String>,
    so: Spring, smouse: (f32, f32), sdrag: Option<usize>, auto: bool, hits: Vec<Hit>, files: Vec<String>, finder: Sender<String>,
    apps: Vec<AppEntry>, icons: HashMap<String, Option<Bmp>>, jobs: Sender<Job>, pics: Sender<Pic>, res: Receiver<Res>, media_tx: Sender<Cmd>,
    acts: Vec<Act>, stats: Stats, sampler: Sampler, media: Media, art: Option<Bmp>, front: String, time: String,
    items: Vec<Item>, mouse: Option<f32>, hot: Option<usize>, hover: Spring, hide: Spring, over: bool, linger: Option<Instant>,
    bar_hot: Option<B>, nopen: Spring, nmouse: (f32, f32), blur: Option<Bmp>, sky: Option<Sky>, ctop: Option<f32>,
    pane: Pane, detail: String, pivot: f32, prev: isize,
    lopen: Spring, query: String, found: Vec<usize>, sel: usize, scroll: Spring,
    copen: Spring, cmouse: (f32, f32), drag: Option<usize>, bright: Option<u8>, walls: Vec<(PathBuf, Option<Bmp>)>, cur_wall: String, dark: bool,
    peek: Option<Instant>, full: bool, ticks: u32, bad_metrics: u32, taskbar_created: u32,
    dirty: [bool; 8],
}
const BAR: usize = 0; const NOTCH: usize = 1; const CLOCK: usize = 2; const DOCK: usize = 3; const LAUNCH: usize = 4; const CTL: usize = 5; const PREV: usize = 6; const SETS: usize = 7;

thread_local! { static APP: RefCell<Option<App>> = const { RefCell::new(None) }; }
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> { APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f))) }

fn metrics() -> (i32, i32, u32) { unsafe {
    let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY); let (mut x, mut y) = (96, 96);
    let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), x)
} }
/// End now with exactly this code. Everything is already saved, and skipping library teardown keeps
/// graphics drivers from replacing the exit code the supervisor relies on.
fn leave(code: u32) -> ! {
    unsafe { let _ = windows::Win32::System::Threading::TerminateProcess(windows::Win32::System::Threading::GetCurrentProcess(), code); }
    std::process::exit(code as i32)
}
fn hw(h: isize) -> HWND { HWND(h as _) }
fn lerp(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }

pub fn run(autohide0: bool) -> Result<()> { unsafe {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    let inst: HINSTANCE = GetModuleHandleW(None)?.into();
    RegisterClassExW(&WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: CLASS, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
    if let Ok(m) = LoadLibraryW(w!("uxtheme.dll")) { // dark context menus
        if let Some(f) = GetProcAddress(m, PCSTR(135 as _)) { let f: extern "system" fn(i32) -> i32 = std::mem::transmute(f); f(2); }
    }
    let app = App::new(autohide0)?;
    let hwnd = app.bar.hwnd;
    APP.with(|a| *a.borrow_mut() = Some(app));
    with(|a| a.start());
    sys::hide_taskbar();
    for (a, b) in [(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND), (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE), (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED)] {
        SetWinEventHook(a, b, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    }
    SetTimer(Some(hwnd), T_TICK, 500, None);
    let _ = RegisterHotKey(Some(hwnd), 1, MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32);

    let mut last = Instant::now(); let mut m = MSG::default(); let mut moving = true;
    loop {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            if m.message == WM_QUIT { return Ok(()); }
            let _ = TranslateMessage(&m); DispatchMessageW(&m);
        }
        let now = Instant::now(); let dt = if moving { (now - last).as_secs_f32().min(0.05) } else { 1.0 / 60.0 }; last = now;
        moving = with(|a| a.frame(dt)).unwrap_or(false);
        if moving { let _ = windows::Win32::Graphics::Dwm::DwmFlush(); } else { let _ = WaitMessage(); }
    }
} }

extern "system" fn on_event(_: HWINEVENTHOOK, e: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) { unsafe {
    if obj != 0 || child != 0 || h.is_invalid() { return; }
    if (EVENT_OBJECT_DESTROY..=EVENT_OBJECT_HIDE).contains(&e) && GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CHILD.0 != 0 { return; }
    with(|a| { let _ = PostMessageW(Some(a.bar.hwnd), MSG_EVENT, WPARAM(e as usize), LPARAM(h.0 as isize)); });
} }

extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let r = with(|a| a.on(h, m, w, l)).flatten();
    while let Some(Some(act)) = with(|a| if a.acts.is_empty() { None } else { Some(a.acts.remove(0)) }) { perform(act); }
    r.unwrap_or_else(|| unsafe { DefWindowProcW(h, m, w, l) })
}

/// Native popup menu; entries are (id, label), id 0 = separator, negative = ticked. Returns the chosen id.
fn menu(entries: &[(i32, &str)]) -> i32 { unsafe {
    let (Ok(m), Some(owner)) = (CreatePopupMenu(), with(|a| a.menu_owner)) else { return 0 };
    for (id, s) in entries {
        let _ = if *id == 0 { AppendMenuW(m, MF_SEPARATOR, 0, None) } else { AppendMenuW(m, if *id < 0 { MF_CHECKED } else { MF_STRING }, id.unsigned_abs() as usize, &apps::hs(s)) };
    }
    let mut p = POINT::default(); let _ = GetCursorPos(&mut p);
    let _ = SetForegroundWindow(owner);
    SetTimer(Some(owner), T_FRAME, 15, None); // the menu runs its own message loop; keep springs moving inside it
    let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, owner, None);
    let _ = KillTimer(Some(owner), T_FRAME); let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(m); r.0
} }

/// Open one of Lumen's own panels, remembering which app to hand the keyboard back to.
fn open_panel(f: impl FnOnce(&mut App) -> Option<HWND>) { unsafe {
    let h = GetForegroundWindow(); let own = apps::class_of(h) == "LumenShell";
    if let Some(Some(p)) = with(|a| { if !own { a.prev = h.0 as isize; } f(a) }) { let _ = SetForegroundWindow(p); }
} }
fn activate(h: HWND) { unsafe { if IsIconic(h).as_bool() { let _ = ShowWindow(h, SW_RESTORE); } let _ = SetForegroundWindow(h); } }

fn perform(act: Act) { unsafe { match act {
    Act::Launch(k) => apps::launch(&k),
    Act::Open(u) => apps::open(u),
    Act::Focus(w) => {
        let f = GetForegroundWindow().0 as isize;
        if !w.contains(&f) { activate(hw(w[0])) } else if w.len() > 1 { activate(hw(*w.last().unwrap())) } else { let _ = ShowWindow(hw(f), SW_MINIMIZE); }
    }
    Act::Launcher => open_panel(|a| a.toggle_launcher()),
    Act::Desktop => sys::toggle_desktop(),
    Act::File(p) => apps::open(&p), Act::Reveal(p) => apps::reveal(&p), Act::Url(u) => apps::open(&u), Act::Copy(s) => sys::copy_text(&s),
    Act::Raise(h) => activate(hw(h)), Act::Close(h) => { let _ = PostMessageW(Some(hw(h)), WM_CLOSE, WPARAM(0), LPARAM(0)); }
    Act::Do(d) => run_command(d),
    Act::Pane(p) => open_panel(|a| a.toggle_pane(p)),
    Act::Wall(p) => { sys::set_wallpaper(&p); with(|a| a.wallpaper_changed()); }
    Act::TrashMenu => match menu(&[(1, "Open"), (0, ""), (2, "Empty Recycle Bin…")]) {
        1 => apps::launch(TRASH), 2 => { let _ = SHEmptyRecycleBinW(None, None, 0); } _ => {} // Windows asks for confirmation itself
    },
    Act::AppMenu(i) => {
        let Some(Some((key, wins, pinned))) = with(|a| a.items.get(i).map(|t| (t.key.clone(), t.wins.clone(), t.pinned))) else { return };
        let close = if wins.len() > 1 { format!("Close all {} windows", wins.len()) } else { "Close window".into() };
        let mut e = vec![(1, if wins.is_empty() { "Open" } else { "New window" })];
        e.push((if pinned { -2 } else { 2 }, "Keep in Dock"));
        if pinned { e.extend([(3, "Move left"), (4, "Move right")]); }
        if !wins.is_empty() { e.push((0, "")); e.push((5, &close)); }
        match menu(&e) {
            1 => apps::launch(&key),
            5 => for w in wins { let _ = PostMessageW(Some(hw(w)), WM_CLOSE, WPARAM(0), LPARAM(0)); },
            c @ 2..=4 => { with(|a| a.edit_pin(&key, c)); }
            _ => {}
        }
    }
    Act::LogoMenu => {
        let auto = sys::autostart(); let notch = with(|a| a.cfg.notch).unwrap_or(false);
        let c = match menu(&[(13, "Lumen settings…"), (11, "Wallpapers…"), (if notch { -12 } else { 12 }, "Notch"), (if auto { -5 } else { 5 }, "Start with Windows"), (0, ""),
            (1, "About this PC"), (2, "Windows settings"), (3, "Task Manager"), (4, "Show Windows taskbar"), (0, ""), (6, "Lock"), (7, "Sleep"), (8, "Restart…"), (9, "Shut down…"), (0, ""), (10, "Quit Lumen")]) {
            1 => return apps::open("ms-settings:about"), 2 => return apps::open("ms-settings:"), 5 => return sys::set_autostart(!auto),
            3 => Do::Tasks, 4 => Do::Taskbar, 6 => Do::Lock, 7 => Do::Sleep, 8 => Do::Restart, 9 => Do::ShutDown, 10 => Do::Quit, 11 => Do::Walls, 12 => Do::Notch, 13 => Do::Settings, _ => return,
        };
        run_command(c);
    }
} } }

fn run_command(d: Do) { unsafe { match d {
    Do::Mute => { with(|a| { a.sampler.toggle_mute(); a.sound_changed(); }); }
    Do::Volume(v) => { with(|a| { a.sampler.set_volume(v as f32 / 100.0); a.sound_changed(); }); }
    Do::Bright(v) => sys::set_brightness(v), Do::Dark(on) => sys::set_dark(on), Do::Desktop => sys::toggle_desktop(),
    Do::Lock => { let _ = LockWorkStation(); } Do::Sleep => { let _ = SetSuspendState(0, 0, 0); }
    Do::Restart | Do::ShutDown => {
        let (t, a) = if d == Do::Restart { (w!("Restart now? Apps with unsaved work will ask you to save."), "/r") } else { (w!("Shut down now? Apps with unsaved work will ask you to save."), "/s") };
        if MessageBoxW(None, t, w!("Lumen"), MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND) == IDOK {
            ShellExecuteW(None, w!("open"), w!("shutdown.exe"), &apps::hs(&format!("{a} /t 0")), None, SW_HIDE);
        }
    }
    Do::EmptyBin => { let _ = SHEmptyRecycleBinW(None, None, 0); } // Windows asks for confirmation itself
    Do::Walls => perform(Act::Pane(Pane::Walls)), Do::Settings => open_panel(|a| a.toggle_settings()), Do::Tasks => apps::open("taskmgr.exe"),
    Do::Notch => { with(|a| { let on = !a.cfg.notch; a.set_notch(on); }); }
    Do::Taskbar => {
        sys::show_taskbar(); if let Some(t) = sys::tray() { let _ = SetForegroundWindow(t); }
        with(|a| { a.peek = Some(Instant::now()); a.dock_target(); });
    }
    Do::Quit => { with(|a| a.quit()); }
} } }

impl App {
    fn new(autohide0: bool) -> Result<App> {
        let g = Gfx::new()?; let metrics = metrics();
        let s = metrics.2 as f32 / 96.0; let (sw, sh) = (metrics.0 as f32 / s, metrics.1 as f32 / s);
        let top = WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let bar = Panel::new(&g, 0.0, 0.0, sw, BAR_H, s, top, w!("Lumen Bar"))?;
        let notch = Panel::new(&g, (sw - 460.0) / 2.0, 0.0, 460.0, 180.0, s, top, w!("Lumen Notch"))?;
        let clock = Panel::new(&g, (sw - 900.0) / 2.0, BAR_H, 900.0, (sh * 0.30 + 290.0).min(sh - BAR_H), s, WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED, w!("Lumen Clock"))?;
        let dock = Panel::new(&g, 0.0, sh - DOCK_WIN_H, sw, DOCK_WIN_H, s, top, w!("Lumen Dock"))?;
        let launch = Panel::new(&g, (sw - 800.0) / 2.0, sh - 72.0 - DOCK_GAP - 580.0, 800.0, 580.0, s, WS_EX_TOPMOST, w!("Lumen Apps"))?;
        let pv = Panel::new(&g, 0.0, 0.0, PV.0, PV.1, s, top, w!("Lumen Previews"))?;
        let set = Panel::new(&g, (sw - SET.0) / 2.0, ((sh - SET.1) / 2.0).max(BAR_H), SET.0, SET.1, s, WS_EX_TOPMOST, w!("Lumen Settings"))?;
        let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default();
        let walls: Vec<_> = sys::wallpapers(&dir).into_iter().map(|p| (p, None)).collect();
        let ctl = Panel::new(&g, sw - 380.0, BAR_H - 6.0, 380.0, 320.0, s, WS_EX_TOPMOST, w!("Lumen Control"))?;
        clock.no_glass();
        // menus need a foreground owner; a separate hidden one keeps the bar from being raised over the notch
        let menu_owner = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!("Lumen Menu"), WS_POPUP, 0, 0, 0, 0, None, None, Some(GetModuleHandleW(None)?.into()), None)? };
        let (jobs, jrx) = channel(); let (pics, prx) = channel(); let (rtx, res) = channel(); let (media_tx, mrx) = channel();
        let to = bar.hwnd.0 as isize;
        let post = move |tx: &Sender<Res>, r| { if tx.send(r).is_ok() { unsafe { let _ = PostMessageW(Some(hw(to)), MSG_RESULT, WPARAM(0), LPARAM(0)); } } };
        let tx = rtx.clone();
        std::thread::spawn(move || { // slow shell calls live here so the UI never waits
            unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
            while let Ok(j) = jrx.recv() { match j {
                Job::Index => post(&tx, Res::Index(apps::index())),
                Job::Icon(k, from) => { let p = apps::icon(&from); post(&tx, Res::Icon(k, p)) }
            } }
        });
        let tx = rtx.clone();
        std::thread::spawn(move || {
            unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
            while let Ok(j) = prx.recv() { match j {
                Pic::Thumb(i, p) => if let Some(p) = apps::image(&p, 200, 116) { post(&tx, Res::Thumb(i, p)) },
                Pic::Wall(p, screen) => { let (b, s) = clock::backdrop(p.as_ref(), screen); post(&tx, Res::Wall(b, s)) }
            } }
        });
        let (finder, frx) = channel(); let (tx, p2) = (rtx.clone(), post.clone());
        std::thread::spawn(move || find::serve(frx, |q, v| p2(&tx, Res::Files(q, v))));
        let mt = media_tx.clone();
        std::thread::spawn(move || { if let Err(e) = sys::media_loop(mrx, mt, |m| post(&rtx, Res::Media(m))) { crate::log(&format!("media: {e}")); } });
        let sp = |x| Spring::new(x, 0.36, 0.86);
        let mut hide = Spring::new(1.0, 0.46, 0.84); hide.to = 0.0;
        let cfg = Cfg::load(dir.join("config.txt")); g.tint.set(cfg.tint); g.accent.set(cfg.accent);
        Ok(App { s, sw, sh, metrics, cfg, autohide0, menu_owner, bar, notch, clock, dock, launch, ctl, pv, set,
            pvo: Spring::new(0.0, 0.22, 1.0), pv_key: String::new(), shots: vec![], pv_over: false, pv_hot: None, press: None, moving: None,
            so: sp(0.0), smouse: (-1.0, -1.0), sdrag: None, auto: false, hits: vec![], files: vec![], finder,
            apps: vec![], icons: Default::default(), jobs, pics, res, media_tx, acts: vec![], stats: Default::default(), sampler: Default::default(), media: Default::default(), art: None,
            front: String::new(), time: sys::time(), items: vec![Item::new(Kind::Apps, "", "Apps", true), Item::new(Kind::Stats, "", "System", true)],
            mouse: None, hot: None, hover: Spring::new(0.0, 0.26, 0.92), hide, over: false, linger: None, bar_hot: None,
            nopen: Spring::new(0.0, 0.40, 0.76), nmouse: (0.0, 0.0), blur: None, sky: None, ctop: None, pane: Pane::All, detail: String::new(), pivot: 340.0, prev: 0, lopen: sp(0.0), query: String::new(), found: vec![], sel: 0, scroll: Spring::new(0.0, 0.30, 1.0),
            copen: sp(0.0), cmouse: (-1.0, -1.0), drag: None, bright: sys::brightness(), walls, cur_wall: sys::wallpaper(), dark: sys::dark(),
            peek: None, full: false, ticks: 0, bad_metrics: 0, taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }, dirty: [true; 8], g })
    }
    fn start(&mut self) {
        if !self.cfg.file.exists() { // first launch: become the default look, remembering what was there
            sys::set_autostart(true); self.cfg.orig_wall = self.cur_wall.clone(); self.cfg.save();
            if let Some(w) = self.walls.iter().find(|w| w.0.file_stem().is_some_and(|n| n == "Dune")).or(self.walls.first()) { self.acts.push(Act::Wall(w.0.to_string_lossy().into())); }
        }
        self.stats = self.sampler.sample();
        let _ = self.jobs.send(Job::Index); self.want_icon(TRASH.into()); self.request_blur();
        self.appbar(ABM_NEW); self.appbar_pos();
        for p in [&self.bar, &self.dock] { p.show(true); } self.clock.show(self.cfg.clock != 2);
        self.notch.show(self.cfg.notch);
        self.sink_clock(); self.notch_region(); self.dock_region();
    }
    fn quit(&mut self) { self.appbar(ABM_REMOVE); sys::restore_taskbar(self.autohide0); leave(0); }

    // ---- plumbing
    fn appbar(&self, msg: u32) { unsafe {
        let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.bar.hwnd, uCallbackMessage: MSG_APPBAR, uEdge: ABE_TOP,
            rc: RECT { left: 0, top: 0, right: self.metrics.0, bottom: (BAR_H * self.s).round() as i32 }, ..Default::default() };
        SHAppBarMessage(msg, &mut d);
    } }
    fn appbar_pos(&self) { self.appbar(ABM_SETPOS); }
    fn request_blur(&self) { if !self.cur_wall.is_empty() { let _ = self.pics.send(Pic::Wall(self.cur_wall.clone(), (self.sw, self.sh))); } }
    fn wallpaper_changed(&mut self) { let w = sys::wallpaper(); if w != self.cur_wall { self.cur_wall = w; self.request_blur(); self.dirty[CTL] = true; } }
    fn want_icon(&mut self, k: String) { let from = k.clone(); self.want_icon_of(k, from) }
    fn want_icon_of(&mut self, k: String, from: String) { if !k.is_empty() && !self.icons.contains_key(&k) { self.icons.insert(k.clone(), None); let _ = self.jobs.send(Job::Icon(k, from)); } }
    fn sound_changed(&mut self) { (self.stats.vol, self.stats.mute) = self.sampler.volume(); self.dirty[BAR] = true; self.dirty[CTL] = true; }
    fn dh(&self) -> f32 { self.cfg.size + 22.0 }
    /// Keep the clock on the wallpaper: directly above the desktop, below every app.
    fn sink_clock(&self) { unsafe {
        let mut desk = FindWindowW(w!("Progman"), None).unwrap_or_default(); let mut w = None;
        while let Ok(h) = FindWindowExW(None, w, w!("WorkerW"), None) { if FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).is_ok() { desk = h; } w = Some(h); }
        if desk.is_invalid() { return; }
        let Ok(prev) = GetWindow(desk, GW_HWNDPREV) else { return };
        if prev == self.clock.hwnd { return; }
        let top = GetWindowLongPtrW(prev, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
        let _ = SetWindowPos(self.clock.hwnd, Some(if top { HWND_TOP } else { prev }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    } }
    fn refresh_windows(&mut self) {
        if self.apps.is_empty() { return; }
        let mut seen: Vec<(String, String, Vec<isize>)> = vec![];
        for w in apps::windows() {
            let (k, n) = apps::resolve(&w, &self.apps);
            match seen.iter_mut().find(|s| s.0 == k) { Some(s) => s.2.push(w.hwnd), None => seen.push((k, n, vec![w.hwnd])) }
        }
        for t in &mut self.items { t.wins.clear(); }
        self.items.retain(|t| t.kind != Kind::App || t.pinned || seen.iter().any(|s| s.0 == t.key));
        for (k, n, w) in seen {
            match self.items.iter_mut().find(|t| t.kind == Kind::App && t.key == k) {
                Some(t) => t.wins = w,
                None => { let mut t = Item::new(Kind::App, &k, &n, false); t.wins = w; let at = self.items.len() - 2; self.items.insert(at, t); self.want_icon(k); }
            }
        }
        self.foreground(); self.dirty[DOCK] = true; self.dock_region(); self.preview_sync();
    }
    fn foreground(&mut self) { unsafe {
        let h = GetForegroundWindow(); if h.is_invalid() { return; }
        let c = apps::class_of(h);
        if c == "LumenShell" { return; }
        let n = if matches!(c.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") { "Desktop".into() }
            else if c == "Windows.UI.Core.CoreWindow" { self.front.clone() } else { apps::resolve(&apps::ident(h), &self.apps).1 };
        if n != self.front { self.front = n; self.dirty[BAR] = true; }
        self.sink_clock(); self.occlusion();
    } }
    /// Slide the dock away when the active window needs the space; vanish entirely for full-screen video and games.
    fn occlusion(&mut self) { unsafe {
        let h = GetForegroundWindow(); let c = apps::class_of(h); let mut r = RECT::default();
        let real = !matches!(c.as_str(), "Progman" | "WorkerW" | "LumenShell" | "Shell_TrayWnd" | "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow" | "#32768" | "")
            && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetWindowRect(h, &mut r).is_ok();
        let full = real && r.left <= 0 && r.top <= 0 && r.right >= self.metrics.0 && r.bottom >= self.metrics.1;
        if full != self.full { self.full = full; for p in [&self.bar, &self.dock] { p.show(!full); } self.notch.show(!full && self.cfg.notch); if full { self.pvo.to = 0.0; } }
        if c != "LumenShell" {
            let d = self.dock_rect(); let s = self.s;
            self.over = real && (r.left as f32) < (d.x + d.w) * s && r.right as f32 > d.x * s && r.bottom as f32 > (self.sh - self.dh() - DOCK_GAP + 6.0) * s && (r.top as f32) < self.sh * s;
        }
        self.dock_target();
    } }
    fn dock_target(&mut self) {
        let keep = !self.cfg.slide || self.mouse.is_some() || self.lopen.to > 0.0 || self.pvo.to > 0.0 || self.linger.is_some_and(|t| t.elapsed() < Duration::from_millis(600));
        let to = if (self.over && !keep) || self.peek.is_some() { 1.0 } else { 0.0 };
        if to != self.hide.to { self.hide.to = to; self.dock_region(); }
    }
    fn tick(&mut self) {
        self.ticks += 1;
        if let Some(t) = self.peek { unsafe { // put the taskbar away again once it is no longer being used
            let mut p = POINT::default(); let _ = GetCursorPos(&mut p); let mut r = RECT::default();
            let on = sys::tray().is_some_and(|h| GetWindowRect(h, &mut r).is_ok() && p.y >= r.top - 420);
            let c = apps::class_of(GetForegroundWindow());
            if t.elapsed() > Duration::from_secs(4) && !on && !matches!(c.as_str(), "Shell_TrayWnd" | "TopLevelWindowForOverflowXamlIsland") { self.peek = None; }
        } } else { sys::rehide_taskbar(); }
        let t = sys::time(); if t != self.time { self.time = t; self.dirty[NOTCH] = true; self.dirty[CLOCK] = true; self.dirty[BAR] = true; }
        self.occlusion(); self.sink_clock();
        if self.full { return; }
        if self.ticks % 4 == 0 {
            let s = self.sampler.sample();
            if (s.cpu, s.ram, s.batt) != (self.stats.cpu, self.stats.ram, self.stats.batt) { self.dirty[DOCK] = true; }
            if (s.batt, s.net, s.vol, s.mute) != (self.stats.batt, self.stats.net, self.stats.vol, self.stats.mute) { self.dirty[BAR] = true; self.dirty[CTL] = true; }
            self.stats = s; self.wallpaper_changed();
            // resolution or scaling changed: the supervisor restarts us at the new size
            self.bad_metrics = if metrics() != self.metrics { self.bad_metrics + 1 } else { 0 };
            if self.bad_metrics >= 2 { self.appbar(ABM_REMOVE); leave(3); }
        }
    }
    fn results(&mut self) {
        while let Ok(r) = self.res.try_recv() { match r {
            Res::Index(v) => { self.apps = v; self.build_dock(); self.refresh_windows(); self.filter(); }
            Res::Icon(k, p) => { let b = p.and_then(|p| self.g.bitmap(&p.px, p.w, p.h)); self.icons.insert(k, b); self.dirty[DOCK] = true; self.dirty[LAUNCH] = true; }
            Res::Thumb(i, p) => { let b = self.g.bitmap(&p.px, p.w, p.h); if let Some(w) = self.walls.get_mut(i) { w.1 = b; } self.dirty[CTL] = true; }
            Res::Wall(p, sky) => {
                self.blur = p.and_then(|p| self.g.bitmap(&p.px, p.w, p.h)); self.ctop = sky.as_ref().and_then(|s| clock::place(&self.g, s, (self.sw, self.sh)));
                self.sky = sky; self.dirty[CLOCK] = true;
            }
            Res::Files(q, v) => if q == self.query.trim() { self.files = v; self.filter_files(); },
            Res::Media(m) => { self.art = m.art.as_ref().and_then(|p| self.g.bitmap(&p.px, p.w, p.h)); self.media = m; self.dirty[NOTCH] = true; self.notch_region(); }
        } }
    }

    // ---- dock contents
    fn build_dock(&mut self) {
        if self.cfg.pins.is_empty() {
            let mut names: Vec<String> = ["File Explorer", "Google Chrome"].map(String::from).into();
            names.extend(apps::taskbar_pins().iter().filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into())));
            names.extend(["Terminal", "Claude", "Settings"].map(String::from));
            for n in names { if let Some(a) = self.apps.iter().find(|a| a.name.eq_ignore_ascii_case(&n)) { if !self.cfg.pins.contains(&a.key) { self.cfg.pins.push(a.key.clone()); } } }
            self.cfg.save();
        }
        self.items.truncate(2);
        for k in self.cfg.pins.clone() {
            let name = self.apps.iter().find(|a| a.key == k).map(|a| a.name.clone()).unwrap_or_else(|| k.rsplit(['\\', '/', ':']).next().unwrap_or("App").trim_end_matches(".lnk").trim_end_matches(".exe").into());
            self.items.push(Item::new(Kind::App, &k, &name, true)); self.want_icon(k);
        }
        self.items.push(Item::new(Kind::Sep, "", "", true)); self.items.push(Item::new(Kind::Trash, TRASH, "Recycle Bin", true));
    }
    fn edit_pin(&mut self, key: &str, cmd: i32) {
        let at = self.cfg.pins.iter().position(|p| p == key);
        match (cmd, at) {
            (2, Some(i)) => { self.cfg.pins.remove(i); }
            (2, None) => self.cfg.pins.push(key.into()),
            (3, Some(i)) if i > 0 => self.cfg.pins.swap(i, i - 1),
            (4, Some(i)) if i + 1 < self.cfg.pins.len() => self.cfg.pins.swap(i, i + 1),
            _ => return,
        }
        self.cfg.save();
        for t in self.items.iter_mut().filter(|t| t.kind == Kind::App) { t.pinned = self.cfg.pins.contains(&t.key); }
        let pins = self.cfg.pins.clone(); let end = self.items.len() - 2;
        let mut mid: Vec<Item> = self.items.drain(2..end).collect();
        mid.retain(|t| t.pinned || !t.wins.is_empty());
        mid.sort_by_key(|t| pins.iter().position(|p| *p == t.key).unwrap_or(usize::MAX));
        for (i, t) in mid.into_iter().enumerate() { self.items.insert(2 + i, t); }
        self.dirty[DOCK] = true; self.dock_region();
    }
    fn base_w(&self, t: &Item, icon: f32) -> f32 { match t.kind { Kind::Stats => (if self.stats.batt.is_some() { 136.0 } else { 94.0 }) * self.cfg.size / 50.0, Kind::Sep => 5.0, _ => icon } }
    fn icon_size(&self) -> f32 {
        let n = self.items.len() as f32; let want: f32 = self.items.iter().map(|t| self.base_w(t, self.cfg.size) + GAP).sum();
        let extra = want - (self.sw - 170.0); if extra > 0.0 { (self.cfg.size - extra / n).max(26.0) } else { self.cfg.size }
    }
    fn layout(&self) -> (Vec<Slot>, R) {
        let ic = self.icon_size(); let ws: Vec<f32> = self.items.iter().map(|t| (self.base_w(t, ic) + GAP) * t.grow.x.max(0.0)).collect();
        let total: f32 = ws.iter().sum(); let mut x = (self.sw - total) / 2.0; let mut v = Vec::with_capacity(ws.len());
        for (t, w) in self.items.iter().zip(&ws) {
            let mut k = 1.0;
            if let (Some(m), true) = (self.mouse, matches!(t.kind, Kind::App | Kind::Apps | Kind::Trash)) {
                let d = ((m - (x + w / 2.0)) / 132.0).abs(); if d < 1.0 { let c = (d * std::f32::consts::FRAC_PI_2).cos(); k = 1.0 + self.cfg.mag * c * c; }
            }
            v.push((*w, 1.0 + (k - 1.0) * self.hover.x)); x += w;
        }
        let total: f32 = v.iter().map(|(w, k)| w * k).sum(); let mut x = (self.sw - total) / 2.0; let pad = 8.0;
        let r = R::new(x - pad, DOCK_WIN_H - self.dh() - DOCK_GAP + self.hide.x * (self.dh() + DOCK_GAP + 26.0), total + 2.0 * pad, self.dh());
        (v.into_iter().map(|(w, k)| { let s = Slot { x, w: w * k, k }; x += w * k; s }).collect(), r)
    }
    fn dock_rect(&self) -> R {
        let ic = self.icon_size(); let w: f32 = self.items.iter().map(|t| self.base_w(t, ic) + GAP).sum::<f32>() + 16.0;
        R::new((self.sw - w) / 2.0, self.sh - self.dh() - DOCK_GAP, w, self.dh())
    }
    fn dock_region(&mut self) {
        let d = self.dock_rect();
        let r = if self.hide.to > 0.5 { if self.hide.x > 0.98 { R::new(d.x, DOCK_WIN_H - 2.5, d.w, 2.5) } else { return } }
            else if self.mouse.is_some() || self.hover.x > 0.0 { R::new(d.x - 90.0, 0.0, d.w + 180.0, DOCK_WIN_H) }
            else { R::new(d.x - 20.0, DOCK_WIN_H - self.dh() - DOCK_GAP - 20.0, d.w + 40.0, self.dh() + DOCK_GAP + 20.0) };
        self.dock.set_region(r);
    }
    fn dock_hit(&self, x: f32) -> Option<usize> { self.layout().0.iter().position(|s| x >= s.x && x < s.x + s.w).filter(|&i| self.items[i].kind != Kind::Sep) }

    // ---- notch
    fn notch_media(&self) -> bool { !self.media.title.is_empty() }
    fn notch_rect(&self) -> R {
        let t = self.nopen.x; let w = lerp(if self.notch_media() { 172.0 } else { 104.0 }, 404.0, t); let h = lerp(BAR_H - 1.0, 144.0, t);
        R::new((self.notch.w - w) / 2.0, -40.0, w, h + 40.0)
    }
    fn notch_region(&mut self) {
        let r = if self.nopen.to > 0.0 || self.nopen.x > 0.02 { R::new(8.0, 0.0, 444.0, 170.0) } else { let q = self.notch_rect(); R::new(q.x - 4.0, 0.0, q.w + 8.0, BAR_H + 4.0) };
        self.notch.set_region(r);
    }
    fn set_notch(&mut self, on: bool) { self.cfg.notch = on; self.cfg.save(); self.notch.show(on && !self.full); self.dirty[NOTCH] = true; self.dirty[BAR] = true; }
    fn media_buttons() -> [R; 3] { [R::new(176.0, 90.0, 40.0, 40.0), R::new(228.0, 90.0, 40.0, 40.0), R::new(280.0, 90.0, 40.0, 40.0)] }

    // ---- launcher
    fn toggle_launcher(&mut self) -> Option<HWND> {
        let on = self.lopen.to == 0.0; self.lopen.to = on as i32 as f32;
        if on {
            self.copen.to = 0.0; self.pvo.to = 0.0; self.query.clear(); self.scroll = Spring::new(0.0, 0.30, 1.0); self.filter();
            for k in self.apps.iter().map(|a| a.key.clone()).collect::<Vec<_>>() { self.want_icon(k); }
            self.launch.place((self.sw - 800.0) / 2.0, self.sh - self.dh() - DOCK_GAP - 580.0);
            self.launch.presence(0.0, (400.0, 580.0)); let _ = self.draw(LAUNCH); self.launch.show(true);
        }
        self.dirty[LAUNCH] = true; self.dirty[DOCK] = true; self.dock_target(); on.then_some(self.launch.hwnd)
    }
    fn close_launcher(&mut self) { self.lopen.to = 0.0; self.dirty[LAUNCH] = true; self.dirty[DOCK] = true; }
    fn filter(&mut self) {
        let q = self.query.to_lowercase();
        let mut v: Vec<(u8, usize)> = self.apps.iter().enumerate().filter_map(|(i, a)| {
            let n = a.name.to_lowercase();
            let rank = if q.is_empty() || n.starts_with(&q) { 0 } else if n.split([' ', '-', '.']).any(|w| w.starts_with(&q)) { 1 } else if n.contains(&q) { 2 } else { return None }; Some((rank, i))
        }).collect();
        v.sort(); self.found = v.into_iter().map(|x| x.1).collect(); self.sel = 0; self.scroll.to = 0.0; self.dirty[LAUNCH] = true;
        let raw = self.query.trim().to_string(); let w = find::words(&raw);
        // keep files that still match while the index answers, so the list does not flicker
        self.files.retain(|f| { let n = find::words(f.rsplit('\\').next().unwrap_or("")); !w.is_empty() && w.iter().all(|w| n.iter().any(|n| n.starts_with(w.as_str()))) });
        if !raw.is_empty() { let _ = self.finder.send(raw); }
        self.collect();
    }
    fn filter_files(&mut self) {
        for f in self.files.clone() { let k = file_icon(&f); self.want_icon_of(k, format!("path:{f}")); }
        let picked = self.sel; self.collect(); self.sel = picked.min(self.hits.len().saturating_sub(1)); self.dirty[LAUNCH] = true;
    }
    /// Search results in reading order: answer, apps, actions, files, web.
    fn collect(&mut self) {
        let q = self.query.trim(); self.hits.clear(); if q.is_empty() { return; }
        self.hits.extend(calc::answer(q).map(Hit::Calc)); self.hits.extend(self.found.iter().take(4).map(|&i| Hit::App(i)));
        self.hits.extend(commands(q)); self.hits.extend(site(q).map(Hit::Site)); self.hits.extend(self.files.iter().cloned().map(Hit::File)); self.hits.push(Hit::Web(q.into()));
    }
    fn listing(&self) -> bool { !self.query.trim().is_empty() }
    const ROW: f32 = 54.0;
    const GRID: R = R::new(38.0, 92.0, 724.0, 452.0);
    const CELL: (f32, f32) = (724.0 / 7.0, 113.0);
    fn count(&self) -> usize { if self.listing() { self.hits.len() } else { self.found.len() } }
    fn cell(&self, i: usize) -> R {
        if self.listing() { return R::new(Self::GRID.x, Self::GRID.y + i as f32 * Self::ROW - self.scroll.x, Self::GRID.w, Self::ROW); }
        let (c, h) = Self::CELL; R::new(Self::GRID.x + (i % 7) as f32 * c, Self::GRID.y + (i / 7) as f32 * h - self.scroll.x, c, h)
    }
    fn max_scroll(&self) -> f32 { ((if self.listing() { self.hits.len() as f32 * Self::ROW } else { self.found.len().div_ceil(7) as f32 * Self::CELL.1 }) - Self::GRID.h).max(0.0) }
    fn reveal_sel(&mut self) {
        let (y, h) = if self.listing() { (self.sel as f32 * Self::ROW, Self::ROW) } else { ((self.sel / 7) as f32 * Self::CELL.1, Self::CELL.1) };
        self.scroll.to = self.scroll.to.clamp((y + h - Self::GRID.h).max(0.0), y).min(self.max_scroll()); self.dirty[LAUNCH] = true;
    }
    fn launch_sel(&mut self) {
        let act = if !self.listing() { self.found.get(self.sel).map(|&i| Act::Launch(self.apps[i].key.clone())) } else { self.hits.get(self.sel).map(|h| match h {
            Hit::Calc(a) => Act::Copy(a.copy.clone()), Hit::App(i) => Act::Launch(self.apps[*i].key.clone()), Hit::Cmd(_, _, d) => Act::Do(*d),
            Hit::File(p) => if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 { Act::Reveal(p.clone()) } else { Act::File(p.clone()) },
            Hit::Site(u) => Act::Url(u.clone()), Hit::Web(q) => Act::Url(format!("{}{}", ENGINES[self.cfg.engine].1, encode(q))),
        }) };
        if let Some(a) = act { self.acts.push(a); self.close_launcher(); }
    }

    // ---- window previews
    /// Glass, then for each window: card, picture area, close button.
    fn pv_layout(&self) -> (R, Vec<(R, R, R)>) {
        let n = self.shots.len().max(1) as f32; let w = ((PV.0 - 60.0) / n - 8.0).min(196.0); let total = n * (w + 8.0) + 8.0; let x = (PV.0 - total) / 2.0;
        (R::new(x, 20.0, total, 160.0), (0..self.shots.len()).map(|i| { let c = R::new(x + 8.0 + i as f32 * (w + 8.0), 28.0, w, 144.0);
            (c, R::new(c.x + 8.0, c.y + 30.0, c.w - 16.0, c.h - 38.0), R::new(c.x + c.w - 27.0, c.y + 4.0, 23.0, 23.0)) }).collect())
    }
    fn preview_later(&self, ms: u32) { unsafe { SetTimer(Some(self.bar.hwnd), T_PREVIEW, ms, None); } }
    fn preview_due(&mut self) {
        if self.pv_over { return; }
        let item = self.hot.filter(|_| self.mouse.is_some() && self.hover.to > 0.0 && self.moving.is_none() && self.lopen.to == 0.0 && self.hide.x < 0.3).and_then(|i| self.items.get(i)).filter(|t| t.kind == Kind::App && !t.wins.is_empty());
        match item { Some(t) => { let (k, w) = (t.key.clone(), t.wins.clone()); if self.pvo.to == 0.0 || k != self.pv_key { self.open_preview(k, w); } } None => self.close_preview() }
    }
    fn open_preview(&mut self, key: String, wins: Vec<isize>) { unsafe {
        self.drop_shots(); self.pv_key = key;
        for h in wins.into_iter().take(8) {
            let thumb = if IsIconic(hw(h)).as_bool() { 0 } else { DwmRegisterThumbnail(self.pv.hwnd, hw(h)).unwrap_or(0) };
            let z = if thumb != 0 { DwmQueryThumbnailSourceSize(thumb).unwrap_or_default() } else { SIZE::default() };
            self.shots.push(Shot { hwnd: h, thumb, size: (z.cx.max(1) as f32, z.cy.max(1) as f32), title: apps::title(hw(h)) });
        }
        let (g, _) = self.pv_layout(); let (slots, _) = self.layout();
        let c = self.items.iter().zip(&slots).find(|(t, _)| t.key == self.pv_key).map_or(self.sw / 2.0, |(_, s)| s.x + s.w / 2.0);
        let x = (c - g.w / 2.0).clamp(8.0, (self.sw - g.w - 8.0).max(8.0)) - g.x; let lift = (self.cfg.size * self.cfg.mag - 9.0).max(0.0) + 12.0;
        self.pv.place(x, self.sh - DOCK_GAP - self.dh() - lift - g.y - g.h); self.pv.set_region(R::new(g.x - 14.0, 6.0, g.w + 28.0, PV.1 - 6.0));
        self.pvo.to = 1.0; self.pv_hot = None; self.pv.fade(self.pvo.x); let _ = self.draw(PREV); self.place_shots(); self.pv.show(true);
        let _ = SetWindowPos(self.pv.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); self.dirty[DOCK] = true;
    } }
    /// Fit each live picture into its card; Windows draws them, so this costs nothing while they play.
    fn place_shots(&self) {
        let s = self.s;
        for (t, (_, a, _)) in self.shots.iter().zip(self.pv_layout().1) { if t.thumb != 0 {
            let k = (a.w / t.size.0).min(a.h / t.size.1); let (w, h) = (t.size.0 * k, t.size.1 * k); let (x, y) = (a.x + (a.w - w) / 2.0, a.y + (a.h - h) / 2.0);
            let p = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY, fVisible: true.into(), opacity: (self.pvo.x.clamp(0.0, 1.0) * 255.0) as u8,
                rcDestination: RECT { left: (x * s).round() as i32, top: (y * s).round() as i32, right: ((x + w) * s).round() as i32, bottom: ((y + h) * s).round() as i32 }, ..Default::default() };
            unsafe { let _ = DwmUpdateThumbnailProperties(t.thumb, &p); }
        } }
    }
    fn drop_shots(&mut self) { for t in self.shots.drain(..) { if t.thumb != 0 { unsafe { let _ = DwmUnregisterThumbnail(t.thumb); } } } }
    fn close_preview(&mut self) { self.pvo.to = 0.0; self.pv_over = false; self.dirty[DOCK] = true; }
    /// Windows came or went while their previews are open.
    fn preview_sync(&mut self) {
        if self.pvo.to == 0.0 { return; }
        let w = self.items.iter().find(|t| t.key == self.pv_key).map(|t| t.wins.clone()).unwrap_or_default();
        if w.is_empty() { self.close_preview(); } else if w.len().min(8) != self.shots.len() || w.iter().take(8).any(|h| !self.shots.iter().any(|s| s.hwnd == *h)) { self.open_preview(self.pv_key.clone(), w); }
    }
    fn on_preview(&mut self, m: u32, p: (f32, f32)) -> Option<LRESULT> {
        let (_, cards) = self.pv_layout(); let at = cards.iter().position(|c| c.0.hit(p)).map(|i| (i, cards[i].2.hit(p)));
        match m {
            WM_MOUSEMOVE => { self.pv_over = true; if at != self.pv_hot { self.pv_hot = at; self.dirty[PREV] = true; } }
            WM_MOUSELEAVE => { self.pv_over = false; self.pv_hot = None; self.dirty[PREV] = true; self.preview_later(280); }
            WM_LBUTTONUP | WM_MBUTTONUP => if let Some((i, x)) = at { let h = self.shots[i].hwnd; if x || m == WM_MBUTTONUP { self.acts.push(Act::Close(h)); } else { self.acts.push(Act::Raise(h)); self.close_preview(); } },
            _ => return None,
        }
        Some(LRESULT(0))
    }
    fn draw_preview(&self, p: &P) {
        let (g, cards) = self.pv_layout(); self.pv.glass(g, 24.0); p.glass(g, 24.0, 0.44);
        for (i, (t, (c, a, x))) in self.shots.iter().zip(&cards).enumerate() {
            let hot = self.pv_hot.filter(|h| h.0 == i); if hot.is_some() { p.rr(*c, 17.0, white(0.15)); }
            p.text(&t.title, R::new(c.x + 10.0, c.y + 5.0, c.w - if hot.is_some() { 40.0 } else { 20.0 }, 21.0), 12.0, 560, Al::L, white(0.95));
            if let Some((_, on)) = hot { p.rr(*x, 11.5, if on { hex(0xFF5A4F, 1.0) } else { white(0.16) }); p.glyph(0xE711, *x, 9.0, white(0.98)); }
            if t.thumb == 0 { // minimized: Windows keeps no live picture
                p.rr(*a, 10.0, white(0.07)); if let Some(Some(b)) = self.icons.get(&self.pv_key) { p.image(b, R::new(a.x + a.w / 2.0 - 24.0, a.y + a.h / 2.0 - 24.0, 48.0, 48.0), 0.9); }
            }
        }
    }

    // ---- settings
    fn toggle_settings(&mut self) -> Option<HWND> {
        let on = self.so.to == 0.0; self.so.to = on as i32 as f32;
        if on { self.close_launcher(); self.copen.to = 0.0; self.auto = sys::autostart(); self.set.presence(self.so.x, (SET.0 / 2.0, SET.1 / 2.0)); let _ = self.draw(SETS); self.set.show(true); }
        self.dirty[SETS] = true; on.then_some(self.set.hwnd)
    }
    fn options(&self) -> Vec<(&'static str, Ctl)> { let c = &self.cfg; vec![
        ("Dock size", Ctl::Slide((c.size - 36.0) / 28.0)), ("Dock zoom on hover", Ctl::Slide(c.mag / 0.7)), ("Dock slides away under windows", Ctl::Flag(c.slide)),
        ("Glass, clear to dark", Ctl::Slide((c.tint - 0.4) / 1.8)), ("Accent colour", Ctl::Colour(ACCENTS.iter().position(|a| *a == c.accent).unwrap_or(99))),
        ("Clock", Ctl::Pick(vec!["Glass", "Solid", "Hidden"], c.clock as usize)), ("Clock behind mountains", Ctl::Flag(c.behind)), ("Notch", Ctl::Flag(c.notch)),
        ("Search the web with", Ctl::Pick(ENGINES.iter().map(|e| e.0).collect(), c.engine)), ("Start with Windows", Ctl::Flag(self.auto)),
    ] }
    fn set_row(i: usize) -> R { R::new(44.0, 84.0 + i as f32 * 46.0, SET.0 - 88.0, 46.0) }
    fn set_ctl(i: usize) -> R { let r = Self::set_row(i); R::new(r.x + r.w - 252.0, r.y + 8.0, 252.0, 30.0) }
    const SET_CLOSE: R = R::new(SET.0 - 66.0, 34.0, 28.0, 28.0);
    const SET_RESET: R = R::new(SET.0 / 2.0 - 80.0, 558.0, 160.0, 36.0);
    /// `t` is how far along the control was pressed, 0 to 1.
    fn change(&mut self, i: usize, t: f32) {
        let t = t.clamp(0.0, 0.9999); let pick = |n: usize| (t * n as f32) as usize; let c = &mut self.cfg;
        match i {
            0 => c.size = (36.0 + 28.0 * t).round(), 1 => c.mag = if t < 0.03 { 0.0 } else { 0.7 * t }, 2 => c.slide = !c.slide, 3 => c.tint = 0.4 + 1.8 * t, 4 => c.accent = ACCENTS[pick(8)],
            5 => c.clock = pick(3) as u8, 6 => c.behind = !c.behind, 7 => { let on = !c.notch; self.set_notch(on); } 8 => c.engine = pick(3), _ => { self.auto = !self.auto; sys::set_autostart(self.auto); }
        }
        self.restyle();
    }
    fn restyle(&mut self) {
        self.g.tint.set(self.cfg.tint); self.g.accent.set(self.cfg.accent); self.clock.show(self.cfg.clock != 2); self.dirty = [true; 8]; self.dock_region(); self.occlusion();
    }
    fn on_settings(&mut self, m: u32, w: WPARAM, p: (f32, f32)) -> Option<LRESULT> { unsafe {
        let slider = |a: &App, i: usize| matches!(a.options()[i].1, Ctl::Slide(_)); let along = |i: usize| { let c = Self::set_ctl(i); (p.0 - c.x - 15.0) / (c.w - 30.0) };
        match m {
            WM_KEYDOWN if VIRTUAL_KEY(w.0 as u16) == VK_ESCAPE => { self.so.to = 0.0; self.dirty[SETS] = true; }
            WM_MOUSEMOVE => { self.smouse = p; if let Some(i) = self.sdrag { self.change(i, along(i)); } self.dirty[SETS] = true; }
            WM_MOUSELEAVE => { self.smouse = (-1.0, -1.0); self.dirty[SETS] = true; }
            WM_LBUTTONDOWN => if let Some(i) = (0..self.options().len()).find(|&i| slider(self, i) && Self::set_ctl(i).hit(p)) { self.sdrag = Some(i); SetCapture(self.set.hwnd); self.change(i, along(i)); },
            WM_LBUTTONUP => {
                if self.sdrag.take().is_some() { let _ = ReleaseCapture(); self.cfg.save(); return Some(LRESULT(0)); }
                if Self::SET_CLOSE.hit(p) { self.so.to = 0.0; self.dirty[SETS] = true; }
                else if Self::SET_RESET.hit(p) {
                    let d = Cfg::new(PathBuf::new()); let c = &mut self.cfg; (c.size, c.mag, c.tint, c.accent, c.clock, c.behind, c.slide) = (d.size, d.mag, d.tint, d.accent, d.clock, d.behind, d.slide);
                    self.set_notch(d.notch); self.restyle();
                } else if let Some(i) = (0..self.options().len()).find(|&i| !slider(self, i) && Self::set_ctl(i).hit(p)) { let c = Self::set_ctl(i); self.change(i, (p.0 - c.x) / c.w); self.cfg.save(); }
            }
            WM_CAPTURECHANGED => self.sdrag = None,
            _ => return None,
        }
        Some(LRESULT(0))
    } }
    fn draw_settings(&self, p: &P) {
        let r = R::new(20.0, 20.0, SET.0 - 40.0, SET.1 - 46.0); self.set.glass(r, 32.0); p.glass(r, 32.0, 0.56);
        p.text("Lumen settings", R::new(0.0, 34.0, SET.0, 28.0), 17.0, 660, Al::C, white(0.98));
        p.rr(Self::SET_CLOSE, 14.0, white(if Self::SET_CLOSE.hit(self.smouse) { 0.28 } else { 0.14 })); p.glyph(0xE711, Self::SET_CLOSE, 10.0, white(0.95));
        for (i, (name, c)) in self.options().into_iter().enumerate() {
            let q = Self::set_row(i); let b = Self::set_ctl(i); if i > 0 { p.rr(R::new(q.x, q.y, q.w, 1.0), 0.0, white(0.08)); }
            p.text(name, R { w: q.w - 260.0, ..q }, 14.0, 520, Al::L, white(0.95)); let y = b.y + b.h / 2.0;
            match c {
                Ctl::Slide(v) => { let v = v.clamp(0.0, 1.0); let t = R::new(b.x + 15.0, y - 3.0, b.w - 30.0, 6.0); p.rr(t, 3.0, white(0.18)); p.rr(R { w: t.w * v, ..t }, 3.0, p.accent(1.0)); p.dot(t.x + t.w * v, y + 1.0, 11.0, black(0.22)); p.dot(t.x + t.w * v, y, 10.5, white(1.0)); }
                Ctl::Flag(on) => { let t = R::new(b.x + b.w - 46.0, y - 13.0, 46.0, 26.0); p.rr(t, 13.0, if on { p.accent(1.0) } else { white(0.20) }); p.dot(t.x + if on { 33.0 } else { 13.0 }, y, 10.5, white(1.0)); }
                Ctl::Pick(v, at) => { p.rr(b, 15.0, white(0.11)); let w = b.w / v.len() as f32; for (j, n) in v.iter().enumerate() { let s = R::new(b.x + j as f32 * w, b.y, w, b.h); if j == at { p.rr(s.inset(2.5), 12.5, white(0.26)); } p.text(n, s, 12.5, if j == at { 620 } else { 480 }, Al::C, white(if j == at { 0.98 } else { 0.72 })); } }
                Ctl::Colour(at) => for (j, c) in ACCENTS.iter().enumerate() { let x = b.x + b.w / 8.0 * (j as f32 + 0.5); p.dot(x, y, if j == at { 12.5 } else { 9.5 }, if j == at { white(0.96) } else { white(0.0) }); p.dot(x, y, 9.5, hex(*c, 1.0)); }
            }
        }
        p.rr(Self::SET_RESET, 18.0, white(if Self::SET_RESET.hit(self.smouse) { 0.22 } else { 0.13 })); p.text("Reset the look", Self::SET_RESET, 13.0, 560, Al::C, white(0.95));
    }

    // ---- control centre
    /// Bottom edge of the glass for the current contents.
    fn pane_bottom(&self) -> f32 { match self.pane { Pane::All => 276.0, Pane::Vol => 182.0, Pane::Net => 134.0, Pane::Batt => 158.0, Pane::Walls => 70.0 + self.walls.len().div_ceil(3) as f32 * 68.0 } }
    fn toggle_pane(&mut self, pane: Pane) -> Option<HWND> {
        let was = self.copen.to > 0.0; let on = !was || self.pane != pane; self.copen.to = on as i32 as f32;
        if on {
            self.close_launcher(); self.pane = pane; self.drag = None; self.cmouse = (-1.0, -1.0);
            self.bright = sys::brightness(); self.dark = sys::dark(); (self.stats.vol, self.stats.mute) = self.sampler.volume();
            self.detail = match pane {
                Pane::Vol => sys::output_name().unwrap_or_else(|| "No sound device".into()),
                Pane::Net if self.stats.net != Net::Off => sys::network_name().unwrap_or_default(),
                Pane::Batt => sys::battery_minutes().map(|m| if m >= 60 { format!("About {} h {} min left", m / 60, m % 60) } else { format!("About {m} min left") }).unwrap_or_default(),
                _ => String::new(),
            };
            if pane == Pane::Walls { for (i, w) in self.walls.iter().enumerate() { if w.1.is_none() { let _ = self.pics.send(Pic::Thumb(i, w.0.clone())); } } }
            // hang the panel under the icon that opened it
            let c = self.bar_items().into_iter().find(|b| b.0 == pane.icon()).map_or(self.sw, |(_, r)| r.x + r.w / 2.0);
            let x = (c - 189.0).clamp(-10.0, self.sw - 370.0); self.ctl.place(x, BAR_H - 6.0); self.pivot = c - x;
            self.ctl.set_region(R::new(0.0, 0.0, 380.0, self.pane_bottom() + 20.0));
            self.copen.x = if was { 0.55 } else { self.copen.x };
            self.ctl.presence(self.copen.x, (self.pivot, 0.0)); let _ = self.draw(CTL); self.ctl.show(true);
        }
        self.dirty[CTL] = true; self.dirty[BAR] = true; on.then_some(self.ctl.hwnd)
    }
    fn buttons(&self) -> Vec<(R, &'static str, &'static str)> { match self.pane {
        Pane::Vol => vec![(R::new(34.0, 132.0, 310.0, 36.0), "Sound settings", "ms-settings:sound")],
        Pane::Batt => vec![(R::new(34.0, 108.0, 310.0, 36.0), "Battery settings", "ms-settings:batterysaver")],
        Pane::Net => vec![(R::new(34.0, 84.0, 150.0, 36.0), "Choose network", "ms-availablenetworks:"), (R::new(194.0, 84.0, 150.0, 36.0), "Network settings", "ms-settings:network")],
        _ => vec![],
    } }
    fn tiles() -> [R; 4] { [R::new(34.0, 34.0, 150.0, 58.0), R::new(194.0, 34.0, 150.0, 58.0), R::new(34.0, 102.0, 150.0, 58.0), R::new(194.0, 102.0, 150.0, 58.0)] }
    /// Volume, then brightness, where the current panel has them.
    fn sliders(&self) -> Vec<R> { match self.pane { Pane::All => vec![R::new(34.0, 174.0, 310.0, 38.0), R::new(34.0, 222.0, 310.0, 38.0)], Pane::Vol => vec![R::new(34.0, 82.0, 310.0, 38.0)], _ => vec![] } }
    fn thumb(i: usize) -> R { R::new(34.0 + (i % 3) as f32 * 105.0, 64.0 + (i / 3) as f32 * 68.0, 100.0, 58.0) }
    fn slide(&mut self, i: usize, x: f32) {
        let Some(&r) = self.sliders().get(i) else { return }; let t = ((x - r.x - 38.0) / (r.w - 38.0)).clamp(0.0, 1.0);
        if i == 0 { self.sampler.set_volume(t); self.stats.vol = (t * 100.0).round() as u8; self.stats.mute = false; self.dirty[BAR] = true; }
        else if self.bright.is_some() { let v = (t * 100.0).round().max(4.0) as u8; if self.bright != Some(v) { self.bright = Some(v); sys::set_brightness(v); } }
        self.dirty[CTL] = true;
    }

    // ---- top bar
    /// The clock lives in the notch; without it the bar carries the time.
    fn bar_date(&self) -> String { let d = sys::date(w!("ddd d MMM")); if self.cfg.notch { d } else { format!("{d}   {}", self.time) } }
    fn bar_items(&self) -> Vec<(B, R)> {
        let mut v = vec![(B::Logo, R::new(8.0, 3.0, 34.0, 26.0)), (B::Name, R::new(46.0, 0.0, 420.0, BAR_H))];
        let date = self.bar_date(); let mut x = self.sw;
        let mut put = |b, w: f32| { x -= w; v.push((b, R::new(x, 3.0, w, 26.0))); };
        put(B::Desktop, 16.0); put(B::Date, self.g.measure(&date, 13.0, 600) + 20.0); put(B::Control, 32.0); put(B::Search, 32.0);
        if self.stats.batt.is_some() { put(B::Batt, 72.0); }
        put(B::Vol, 32.0); put(B::Net, 32.0); put(B::Tray, 30.0); v
    }

    // ---- input
    fn on(&mut self, h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let done = Some(LRESULT(0));
        let p = ((l.0 as i16) as f32 / self.s, ((l.0 >> 16) as i16) as f32 / self.s);
        if m == self.taskbar_created && h == self.bar.hwnd { self.appbar(ABM_NEW); self.appbar_pos(); sys::hide_taskbar(); return done; } // Explorer restarted
        match m {
            WM_TIMER if w.0 == T_FRAME => { self.frame(0.016); return done; }
            WM_TIMER if w.0 == T_TICK => { self.tick(); return done; }
            WM_TIMER if w.0 == T_PREVIEW => { unsafe { let _ = KillTimer(Some(h), T_PREVIEW); } self.preview_due(); return done; }
            WM_NCHITTEST if h == self.set.hwnd => { // drag the settings window by its title
                let mut r = RECT::default(); unsafe { let _ = GetWindowRect(h, &mut r); } let q = (p.0 - r.left as f32 / self.s, p.1 - r.top as f32 / self.s);
                return (q.1 > 20.0 && q.1 < 72.0 && !Self::SET_CLOSE.hit(q)).then_some(LRESULT(HTCAPTION as isize));
            }
            WM_TIMER if w.0 == T_WINS => { unsafe { let _ = KillTimer(Some(h), T_WINS); } self.refresh_windows(); return done; }
            MSG_RESULT => { self.results(); return done; }
            MSG_EVENT => {
                if w.0 as u32 == EVENT_SYSTEM_FOREGROUND {
                    unsafe { let _ = SetWindowPos(self.notch.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); } // always in front of the bar
                    self.foreground(); self.dirty[DOCK] = true; }
                unsafe { SetTimer(Some(self.bar.hwnd), T_WINS, 140, None); } return done;
            }
            MSG_APPBAR => { if w.0 as u32 == ABN_POSCHANGED { self.appbar_pos(); } return done; }
            WM_HOTKEY => { self.acts.push(Act::Launcher); return done; }
            WM_SETTINGCHANGE => { self.wallpaper_changed(); self.dark = sys::dark(); self.dirty[CTL] = true; return None; }
            WM_CLOSE | WM_ENDSESSION if h == self.bar.hwnd => { if m == WM_CLOSE || w.0 != 0 { self.acts.push(Act::Do(Do::Quit)); } return done; }
            WM_MOUSEACTIVATE if h != self.launch.hwnd && h != self.ctl.hwnd && h != self.set.hwnd => return Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_MOUSEMOVE if w.0 & TEST_MOVE == 0 => unsafe { let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 }); },
            _ => {}
        }
        if h == self.dock.hwnd { self.on_dock(m, w, p) } else if h == self.bar.hwnd { self.on_bar(m, w, p) } else if h == self.notch.hwnd { self.on_notch(m, p) }
        else if h == self.launch.hwnd { self.on_launch(m, w, p) } else if h == self.ctl.hwnd { self.on_ctl(m, w, p) }
        else if h == self.pv.hwnd { self.on_preview(m, p) } else if h == self.set.hwnd { self.on_settings(m, w, p) } else { None }
    }
    fn on_dock(&mut self, m: u32, w: WPARAM, p: (f32, f32)) -> Option<LRESULT> {
        match m {
            WM_LBUTTONDOWN => self.press = self.dock_hit(p.0).map(|i| &self.items[i]).filter(|t| t.kind == Kind::App && t.pinned).map(|t| (t.key.clone(), p.0)),
            WM_MOUSEMOVE if w.0 & 1 != 0 && self.press.is_some() => {
                let (key, from) = self.press.clone().unwrap(); self.mouse = Some(p.0); self.dirty[DOCK] = true;
                if self.moving.is_none() { if (p.0 - from).abs() < 9.0 { return Some(LRESULT(0)); } unsafe { SetCapture(self.dock.hwnd); } self.moving = Some(key.clone()); self.hot = None; self.close_preview(); }
                let (Some(at), Some(to)) = (self.items.iter().position(|t| t.key == key), self.dock_hit(p.0)) else { return Some(LRESULT(0)) };
                let s = self.layout().0[to]; let past = if to > at { p.0 > s.x + s.w / 2.0 } else { p.0 < s.x + s.w / 2.0 };
                if to != at && past && self.items[to].kind == Kind::App && self.items[to].pinned { let t = self.items.remove(at); self.items.insert(to, t); }
            }
            WM_LBUTTONUP if self.moving.is_some() => {
                self.moving = None; self.press = None; unsafe { let _ = ReleaseCapture(); } self.dirty[DOCK] = true;
                self.cfg.pins = self.items.iter().filter(|t| t.kind == Kind::App && t.pinned).map(|t| t.key.clone()).collect(); self.cfg.save();
            }
            WM_CAPTURECHANGED => { self.moving = None; self.press = None; self.dirty[DOCK] = true; }
            WM_MOUSEMOVE => {
                let inside = self.hide.to > 0.5 || p.1 > DOCK_WIN_H - self.dh() - DOCK_GAP - if self.mouse.is_some() { 26.0 } else { 0.0 };
                if inside { self.mouse = Some(p.0); self.hover.to = 1.0; self.linger = None; } else { self.mouse_left(); }
                let hot = if inside { self.dock_hit(p.0) } else { None };
                if hot != self.hot { self.hot = hot; self.preview_later(if self.pvo.to > 0.0 { 110 } else { 380 }); }
                self.dock_target(); self.dock_region(); self.dirty[DOCK] = true;
            }
            WM_MOUSELEAVE => { self.mouse_left(); self.hot = None; self.preview_later(280); self.dirty[DOCK] = true; }
            WM_LBUTTONUP | WM_MBUTTONUP => if let Some(i) = self.dock_hit(p.0).filter(|_| self.hide.x < 0.4 && p.1 > DOCK_WIN_H - self.dh() - DOCK_GAP - 26.0) {
                self.press = None; self.close_preview(); let t = &mut self.items[i];
                match t.kind {
                    Kind::Apps => self.acts.push(Act::Launcher), Kind::Stats => self.acts.push(Act::Open("taskmgr.exe")),
                    _ if t.wins.is_empty() || m == WM_MBUTTONUP => { t.lift.v = 420.0; self.acts.push(Act::Launch(t.key.clone())); }
                    _ => self.acts.push(Act::Focus(t.wins.clone())),
                }
            },
            WM_RBUTTONUP => if let Some(i) = self.dock_hit(p.0) { match self.items[i].kind { Kind::App => self.acts.push(Act::AppMenu(i)), Kind::Trash => self.acts.push(Act::TrashMenu), _ => {} } },
            _ => return None,
        }
        Some(LRESULT(0))
    }
    fn mouse_left(&mut self) { if self.hover.to != 0.0 { self.hover.to = 0.0; self.linger = Some(Instant::now()); } }
    fn on_bar(&mut self, m: u32, w: WPARAM, p: (f32, f32)) -> Option<LRESULT> {
        let hit = |a: &App| a.bar_items().into_iter().find(|(b, r)| *b != B::Name && p.0 >= r.x && p.0 < r.x + r.w).map(|x| x.0);
        match m {
            WM_MOUSEMOVE => { let n = hit(self); if n != self.bar_hot { self.bar_hot = n; self.dirty[BAR] = true; } }
            WM_MOUSELEAVE => { self.bar_hot = None; self.dirty[BAR] = true; }
            WM_LBUTTONUP => { if let Some(a) = hit(self).map(|b| match b {
                B::Logo | B::Name => Act::LogoMenu, B::Tray => Act::Do(Do::Taskbar), B::Net => Act::Pane(Pane::Net), B::Vol => Act::Pane(Pane::Vol), B::Batt => Act::Pane(Pane::Batt), B::Desktop => Act::Desktop, B::Search => Act::Launcher,
                B::Date => Act::Open("ms-actioncenter:"), B::Control => Act::Pane(Pane::All) }) { self.acts.push(a); } }
            WM_MOUSEWHEEL => if self.bar_hot == Some(B::Vol) {
                let d = (w.0 >> 16) as i16 as f32 / 120.0 * 0.02; self.sampler.set_volume(self.stats.vol as f32 / 100.0 + d);
                (self.stats.vol, self.stats.mute) = self.sampler.volume(); self.dirty[BAR] = true; self.dirty[CTL] = true;
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }
    fn on_notch(&mut self, m: u32, p: (f32, f32)) -> Option<LRESULT> {
        match m {
            WM_MOUSEMOVE => { let q = self.notch_rect(); let on = q.inset(-6.0).hit(p); self.nopen.to = on as i32 as f32; self.nmouse = p; self.notch_region(); self.dirty[NOTCH] = true; }
            WM_MOUSELEAVE => { self.nopen.to = 0.0; self.nmouse = (0.0, 0.0); self.dirty[NOTCH] = true; }
            WM_LBUTTONUP => if self.notch_media() && self.nopen.x > 0.7 {
                if let Some(i) = Self::media_buttons().iter().position(|r| r.hit(p)) { let _ = self.media_tx.send([Cmd::Prev, Cmd::Toggle, Cmd::Next].into_iter().nth(i).unwrap()); }
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }
    fn on_launch(&mut self, m: u32, w: WPARAM, p: (f32, f32)) -> Option<LRESULT> {
        let at = |a: &App| Self::GRID.hit(p).then(|| (0..a.count()).find(|&i| a.cell(i).hit(p))).flatten();
        match m {
            WM_ACTIVATE if w.0 & 0xffff == 0 => self.close_launcher(),
            WM_CHAR => { let c = char::from_u32(w.0 as u32).unwrap_or('\0');
                if c == '\u{8}' { self.query.pop(); self.filter(); } else if c == '\u{7f}' { self.query.clear(); self.filter(); }
                else if c == '\u{16}' { self.query = (self.query.clone() + &sys::paste_text()).chars().filter(|c| !c.is_control()).take(80).collect(); self.filter(); } else if !c.is_control() && self.query.chars().count() < 80 { self.query.push(c); self.filter(); } }
            WM_KEYDOWN => { let n = self.count().max(1); let (list, down) = (self.listing(), if self.listing() { 1 } else { 7 });
                match VIRTUAL_KEY(w.0 as u16) {
                    VK_ESCAPE => if self.query.is_empty() { self.close_launcher() } else { self.query.clear(); self.filter() },
                    VK_RETURN => self.launch_sel(), VK_RIGHT if !list => { self.sel = (self.sel + 1).min(n - 1); self.reveal_sel(); } VK_LEFT if !list => { self.sel = self.sel.saturating_sub(1); self.reveal_sel(); }
                    VK_DOWN => { self.sel = (self.sel + down).min(n - 1); self.reveal_sel(); } VK_UP => { self.sel = self.sel.saturating_sub(down); self.reveal_sel(); }
                    _ => return None,
                } }
            WM_MOUSEMOVE => if let Some(i) = at(self) { if i != self.sel { self.sel = i; self.dirty[LAUNCH] = true; } },
            WM_MOUSEWHEEL => { self.scroll.to = (self.scroll.to - (w.0 >> 16) as i16 as f32 * 0.95).clamp(0.0, self.max_scroll()); self.dirty[LAUNCH] = true; }
            WM_LBUTTONUP => if let Some(i) = at(self) { self.sel = i; self.launch_sel(); } else if !R::new(20.0, 20.0, 760.0, 540.0).hit(p) { self.close_launcher(); },
            _ => return None,
        }
        Some(LRESULT(0))
    }
    fn on_ctl(&mut self, m: u32, w: WPARAM, p: (f32, f32)) -> Option<LRESULT> { unsafe {
        match m {
            WM_ACTIVATE if w.0 & 0xffff == 0 => { self.copen.to = 0.0; self.dirty[CTL] = true; self.dirty[BAR] = true; }
            WM_KEYDOWN if VIRTUAL_KEY(w.0 as u16) == VK_ESCAPE => { self.copen.to = 0.0; self.dirty[CTL] = true; self.dirty[BAR] = true; }
            WM_MOUSEMOVE => { self.cmouse = p; if let Some(i) = self.drag { self.slide(i, p.0); } self.dirty[CTL] = true; }
            WM_MOUSELEAVE => { self.cmouse = (-1.0, -1.0); self.dirty[CTL] = true; }
            WM_LBUTTONDOWN => if let Some(i) = self.sliders().iter().position(|r| r.hit(p)) {
                if i == 0 && p.0 < self.sliders()[0].x + 38.0 { self.sampler.toggle_mute(); (self.stats.vol, self.stats.mute) = self.sampler.volume(); self.dirty[BAR] = true; self.dirty[CTL] = true; return Some(LRESULT(0)); }
                self.drag = Some(i); SetCapture(self.ctl.hwnd); self.slide(i, p.0); },
            WM_LBUTTONUP => {
                if self.drag.take().is_some() { let _ = ReleaseCapture(); return Some(LRESULT(0)); }
                if let Some(b) = self.buttons().into_iter().find(|b| b.0.hit(p)) { self.acts.push(Act::Open(b.2)); }
                if let (Pane::All, Some(i)) = (self.pane, Self::tiles().iter().position(|r| r.hit(p))) { let a = match i {
                    0 => Act::Open("ms-availablenetworks:"), 1 => Act::Open("ms-settings:bluetooth"), 2 => { self.dark = !self.dark; self.dirty[CTL] = true; Act::Do(Do::Dark(self.dark)) } _ => Act::Open("ms-settings:sound") }; self.acts.push(a); }
                if let Some(i) = (0..self.walls.len()).find(|&i| self.pane == Pane::Walls && Self::thumb(i).hit(p)) {
                    if self.cfg.orig_wall.is_empty() { self.cfg.orig_wall = self.cur_wall.clone(); self.cfg.save(); }
                    self.acts.push(Act::Wall(self.walls[i].0.to_string_lossy().into()));
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    } }

    /// A panel closed while it still had the keyboard: return it to the app the user came from.
    fn give_back(&self, h: HWND) { unsafe { if GetForegroundWindow() == h && IsWindowVisible(hw(self.prev)).as_bool() { let _ = SetForegroundWindow(hw(self.prev)); } } }

    // ---- frame: advance springs, redraw only what changed
    fn frame(&mut self, dt: f32) -> bool {
        let (h0, n0) = (self.hide.x, self.nopen.x);
        let mut dock = self.hover.step(dt) | self.hide.step(dt);
        for t in &mut self.items { dock |= t.grow.step(dt) | t.lift.step(dt); }
        if self.hover.x == 0.0 && self.hover.to == 0.0 && self.mouse.is_some() { self.mouse = None; self.dock_region(); }
        if h0 != self.hide.x && self.hide.x == self.hide.to { self.dock_region(); }
        let notch = self.nopen.step(dt); if n0 != self.nopen.x && self.nopen.x == 0.0 { self.notch_region(); }
        let l = self.lopen.step(dt); let sc = self.scroll.step(dt); let c = self.copen.step(dt);
        let pv = self.pvo.step(dt); let st = self.so.step(dt);
        if pv { self.pv.fade(self.pvo.x); self.place_shots(); if self.pvo.x == 0.0 { self.pv.show(false); self.drop_shots(); self.dock_target(); } }
        if st { self.set.presence(self.so.x, (SET.0 / 2.0, SET.1 / 2.0)); if self.so.x == 0.0 { self.give_back(self.set.hwnd); self.set.show(false); } }
        if l { self.launch.presence(self.lopen.x, (400.0, 580.0)); if self.lopen.x == 0.0 { self.give_back(self.launch.hwnd); self.launch.show(false); self.dock_target(); } }
        if c { self.ctl.presence(self.copen.x, (self.pivot, 0.0)); if self.copen.x == 0.0 { self.give_back(self.ctl.hwnd); self.ctl.show(false); } }
        self.dirty[DOCK] |= dock; self.dirty[NOTCH] |= notch; self.dirty[LAUNCH] |= sc;
        for i in 0..8 {
            if !self.dirty[i] || (i == LAUNCH && self.lopen.x == 0.0 && self.lopen.to == 0.0) || (i == CTL && self.copen.x == 0.0 && self.copen.to == 0.0) || (i == PREV && self.shots.is_empty()) || (i == SETS && self.so.x == 0.0 && self.so.to == 0.0) { continue; }
            self.dirty[i] = false;
            if let Err(e) = self.draw(i) { crate::log(&format!("draw {i}: {e}")); if e.code().0 as u32 >> 16 == 0x887A { self.appbar(ABM_REMOVE); leave(3); } } // GPU reset: restart cleanly
        }
        dock | notch | l | sc | c | pv | st
    }
    fn draw(&self, i: usize) -> Result<()> { match i {
        BAR => self.bar.draw(&self.g, |p| self.draw_bar(p)), NOTCH => self.notch.draw(&self.g, |p| self.draw_notch(p)), CLOCK => self.clock.draw(&self.g, |p| self.draw_clock(p)),
        DOCK => self.dock.draw(&self.g, |p| self.draw_dock(p)), LAUNCH => self.launch.draw(&self.g, |p| self.draw_launch(p)),
        PREV => self.pv.draw(&self.g, |p| self.draw_preview(p)), SETS => self.set.draw(&self.g, |p| self.draw_settings(p)), _ => self.ctl.draw(&self.g, |p| self.draw_ctl(p)),
    } }

    fn draw_bar(&self, p: &P) {
        let full = R::new(0.0, 0.0, self.sw, BAR_H); self.bar.glass(full, 0.0);
        p.rr(full, 0.0, hex(0x0C1220, 0.26));
        if let Some(b) = p.grad((0.0, 0.0), (0.0, BAR_H), &[(0.0, white(0.10)), (1.0, white(0.03))]) { p.rr_with(full, 0.0, &b); }
        p.rr(R::new(0.0, BAR_H - 1.0, self.sw, 1.0), 0.0, white(0.13));
        let ink = white(0.95);
        for (b, r) in self.bar_items() {
            let lit = b == self.pane.icon() && self.copen.to > 0.0;
            if b == B::Desktop { // the corner: shows the desktop
                p.rr(R::new(r.x + 3.0, 8.0, 1.0, BAR_H - 16.0), 0.0, white(0.30));
                if self.bar_hot == Some(b) { p.rr(R::new(r.x + 4.0, 0.0, r.w, BAR_H), 0.0, white(0.26)); } continue;
            }
            if self.bar_hot == Some(b) || lit { p.rr(r, 8.0, white(if lit { 0.24 } else { 0.16 })); }
            match b {
                B::Logo => { // a small lens: Lumen's mark
                    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                    p.dot(x, y, 7.0, white(0.96)); p.dot(x + 2.6, y - 2.0, 4.4, hex(0x27324A, 0.92));
                }
                B::Name => p.text(&self.front, r, 13.0, 650, Al::L, ink),
                B::Tray => p.glyph(0xE70D, r, 10.0, ink),
                B::Net => p.glyph(match self.stats.net { Net::Wifi => 0xE701, Net::Wired => 0xE839, Net::Off => 0xEB55 }, r, 14.0, ink),
                B::Vol => p.glyph(if self.stats.mute || self.stats.vol == 0 { 0xE74F } else if self.stats.vol < 34 { 0xE993 } else if self.stats.vol < 67 { 0xE994 } else { 0xE995 }, r, 14.0, ink),
                B::Batt => if let Some((n, ac)) = self.stats.batt {
                    let c = R::new(r.x + 8.0, r.y + 7.5, 22.0, 11.0); p.line_rr(c, 3.2, 1.0, white(0.6)); p.rr(R::new(c.x + 23.2, c.y + 3.5, 1.6, 4.0), 0.8, white(0.6));
                    p.rr(R::new(c.x + 1.8, c.y + 1.8, (c.w - 3.6) * n as f32 / 100.0, c.h - 3.6), 1.8, if ac { hex(0x4CD964, 1.0) } else if n < 20 { hex(0xFF5A4F, 1.0) } else { ink });
                    p.text(&format!("{n}%"), R::new(r.x + 37.0, r.y, 35.0, r.h), 12.0, 500, Al::L, ink);
                },
                B::Search => p.glyph(0xE721, r, 13.0, ink),
                B::Control => for (y, k) in [(-3.6, 3.4), (3.6, -3.4)] { // two switches
                    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0 + y);
                    p.line_rr(R::new(x - 7.0, y - 2.6, 14.0, 5.2), 2.6, 1.1, ink); p.dot(x + k, y, 2.6, ink);
                },
                B::Desktop => {}
                B::Date => p.text(&self.bar_date(), r, 13.0, 600, Al::C, ink),
            }
        }
    }
    fn draw_notch(&self, p: &P) {
        let t = self.nopen.x.clamp(0.0, 1.0); let r = self.notch_rect(); let k = lerp(13.0, 30.0, t);
        self.notch.glass(r, k); p.glass(r, k, lerp(0.62, 0.50, t));
        let fade = |a: f32, b: f32| ((t - a) / (b - a)).clamp(0.0, 1.0);
        let a = 1.0 - fade(0.0, 0.35); let top = R::new(r.x, 0.0, r.w, BAR_H - 1.0);
        if a > 0.0 {
            p.text(&self.time, top, 13.5, 650, Al::C, white(a));
            if self.notch_media() {
                let q = R::new(r.x + 9.0, 5.5, 20.0, 20.0);
                if let Some(b) = &self.art { p.image_rr(b, q, 6.0) } else { p.glyph(0xE8D6, q, 12.0, white(0.9 * a)); }
                for (i, h) in [6.0, 11.0, 8.0, 4.0].into_iter().enumerate() { let h = if self.media.playing { h } else { 3.0 }; p.rr(R::new(r.x + r.w - 27.0 + i as f32 * 4.4, 15.5 - h / 2.0, 2.6, h), 1.3, white(0.9 * a)); }
            }
        }
        let a = fade(0.45, 1.0); if a <= 0.0 { return; }
        if self.notch_media() {
            let q = R::new(r.x + 20.0, 20.0, 104.0, 104.0);
            if let Some(b) = &self.art { if a > 0.95 { p.image_rr(b, q, 18.0) } else { p.image(b, q, a) } } else { p.rr(q, 18.0, white(0.14 * a)); p.glyph(0xE8D6, q, 34.0, white(0.8 * a)); }
            let x = q.x + 122.0; let w = r.x + r.w - 20.0 - x;
            p.text(&self.media.title, R::new(x, 26.0, w, 24.0), 16.0, 650, Al::L, white(a)); p.text(&self.media.artist, R::new(x, 50.0, w, 20.0), 13.0, 450, Al::L, white(0.68 * a));
            for (b, g) in Self::media_buttons().iter().zip([0xF8AC, if self.media.playing { 0xF8AE } else { 0xF5B0 }, 0xF8AD]) {
                if b.hit(self.nmouse) { p.rr(*b, 20.0, white(0.16 * a)); } p.glyph(g, *b, 18.0, white(0.96 * a));
            }
        } else {
            p.text(&sys::date(w!("dddd")), R::new(r.x + 26.0, 20.0, 200.0, 26.0), 20.0, 650, Al::L, white(a));
            p.text(&sys::date(w!("d MMMM yyyy")), R::new(r.x + r.w - 226.0, 22.0, 200.0, 24.0), 13.0, 500, Al::R, white(0.70 * a));
            for (i, (n, d, today)) in week().into_iter().enumerate() {
                let c = R::new(r.x + 20.0 + i as f32 * 52.0, 60.0, 52.0, 66.0);
                if today { p.rr(R::new(c.x + 5.0, c.y, 42.0, 66.0), 15.0, white(0.92 * a)); }
                let ink = if today { hex(0x141A28, a) } else { white(0.92 * a) };
                p.text(n, R::new(c.x, c.y + 9.0, c.w, 16.0), 11.0, 550, Al::C, D2D1_COLOR_F { a: ink.a * 0.68, ..ink }); p.text(&d.to_string(), R::new(c.x, c.y + 28.0, c.w, 26.0), 18.0, 600, Al::C, ink);
            }
        }
    }
    fn draw_clock(&self, p: &P) {
        clock::draw(p, &clock::Face { screen: (self.sw, self.sh), origin: ((self.sw - self.clock.w) / 2.0, BAR_H), width: self.clock.w, time: &self.time, blur: self.blur.as_ref(), sky: self.sky.as_ref().filter(|_| self.cfg.behind), top: self.ctop.filter(|_| self.cfg.behind), solid: self.cfg.clock == 1 });
    }
    fn draw_dock(&self, p: &P) {
        let (slots, r) = self.layout(); self.dock.glass(r, 25.0); p.glass(r, 25.0, 0.20);
        let ic = self.icon_size(); let cy = r.y + 9.0 + self.cfg.size / 2.0; let front = unsafe { GetForegroundWindow().0 as isize };
        let held = |i: usize| self.moving.as_ref().is_some_and(|k| *k == self.items[i].key); let mut order: Vec<usize> = (0..self.items.len()).collect(); order.sort_by_key(|&i| held(i)); // the carried icon goes on top
        for i in order {
            let (t, s) = (&self.items[i], &slots[i]);
            let g = t.grow.x.clamp(0.0, 1.2); let z = ic * s.k * g; let x = if held(i) { self.mouse.unwrap_or(s.x + s.w / 2.0) } else { s.x + s.w / 2.0 }; let y = cy + self.cfg.size / 2.0 - z / 2.0 - t.lift.x;
            let q = R::new(x - z / 2.0, y - z / 2.0, z, z);
            match t.kind {
                Kind::Sep => p.rr(R::new(x - 0.5, r.y + 16.0, 1.0, self.dh() - 32.0), 0.5, white(0.30)),
                Kind::Apps => {
                    let k = z * 0.27; if let Some(b) = p.grad((q.x, q.y), (q.x, q.y + z), &[(0.0, white(0.42)), (1.0, white(0.18))]) { p.rr_with(q, k, &b); }
                    p.line_rr(q.inset(0.5), k, 1.0, white(0.38));
                    for a in 0..9 { p.dot(x + (a % 3 - 1) as f32 * z * 0.23, y + (a / 3 - 1) as f32 * z * 0.23, z * 0.062, white(0.97)); }
                }
                Kind::Stats => {
                    let u = self.cfg.size / 50.0; let f = |v: f32| (v * u * 2.0).round() / 2.0;
                    let q = R::new(s.x + GAP / 2.0, cy - self.cfg.size / 2.0, s.w - GAP, self.cfg.size); p.rr(q, 14.0 * u, hex(0x0A0F1A, 0.34)); p.line_rr(q.inset(0.5), 13.5 * u, 1.0, white(0.12));
                    let mut v = vec![("CPU", self.stats.cpu, 0x5AC8FA), ("RAM", self.stats.ram, 0xFFB340)]; if let Some((n, _)) = self.stats.batt { v.push(("BAT", n, 0x4CD964)); }
                    for (j, (n, val, col)) in v.into_iter().enumerate() {
                        let x = q.x + (26.0 + j as f32 * 42.0) * u; p.ring(x, q.y + 20.0 * u, 13.2 * u, 3.2 * u, val as f32 / 100.0, hex(col, 1.0));
                        p.text(&val.to_string(), R::new(x - 14.0, q.y + 20.0 * u - 9.0, 28.0, 18.0), f(10.5), 650, Al::C, white(0.97)); p.text(n, R::new(x - 18.0, q.y + 41.0 * u - 6.0, 36.0, 12.0), f(8.5), 600, Al::C, white(0.70));
                    }
                }
                _ => {
                    match self.icons.get(&t.key) { Some(Some(b)) => p.image(b, q, g.min(1.0)), _ => p.rr(q, z * 0.27, white(0.14)) }
                    if !t.wins.is_empty() { let on = t.wins.contains(&front); let w = if on { 14.0 } else { 4.0 }; p.rr(R::new(x - w / 2.0, r.y + self.dh() - 8.0, w, 4.0), 2.0, white(if on { 0.96 } else { 0.66 })); }
                }
            }
            if self.hot == Some(i) && self.pvo.to == 0.0 && self.hover.x > 0.02 && self.hide.x < 0.3 { // name label
                let a = self.hover.x.clamp(0.0, 1.0); let n = if t.kind == Kind::Stats { "Task Manager" } else { &t.name }; let w = (self.g.measure(n, 13.0, 550) + 26.0).min(320.0);
                let q = R::new(x - w / 2.0, (if t.kind == Kind::Stats { r.y } else { q.y }) - 42.0, w, 30.0);
                p.rr(R { y: q.y + 2.0, ..q }.inset(-1.0), 15.0, black(0.14 * a)); p.rr(q, 15.0, hex(0x182033, 0.90 * a)); p.line_rr(q.inset(0.5), 14.5, 1.0, white(0.22 * a));
                p.text(n, q.inset(4.0), 13.0, 550, Al::C, white(0.97 * a));
            }
        }
    }
    fn draw_launch(&self, p: &P) {
        let r = R::new(20.0, 20.0, 760.0, 540.0); self.launch.glass(r, 34.0); p.glass(r, 34.0, 0.44);
        let q = R::new(42.0, 40.0, 716.0, 42.0); p.rr(q, 21.0, white(0.13)); p.line_rr(q.inset(0.5), 20.5, 1.0, white(0.16)); p.glyph(0xE721, R::new(q.x + 6.0, q.y, 40.0, q.h), 15.0, white(0.8));
        let tr = R::new(q.x + 46.0, q.y, q.w - 66.0, q.h);
        if self.query.is_empty() { p.text("Search apps, files, sums and actions", tr, 16.0, 450, Al::L, white(0.60)); } else { p.text(&self.query, tr, 16.0, 500, Al::L, white(0.98)); }
        let cx = tr.x + if self.query.is_empty() { -3.0 } else { self.g.measure(&self.query, 16.0, 500) + 2.0 }; p.rr(R::new(cx, q.y + 11.0, 1.6, 20.0), 0.8, white(0.9));
        if self.listing() { return self.draw_hits(p); }
        if self.found.is_empty() { p.text(if self.apps.is_empty() { "Loading your apps…" } else { "No apps match that name" }, Self::GRID, 16.0, 500, Al::C, white(0.65)); return; }
        p.clip(Self::GRID);
        for (i, &a) in self.found.iter().enumerate() {
            let c = self.cell(i); if c.y + c.h < Self::GRID.y || c.y > Self::GRID.y + Self::GRID.h { continue; }
            let app = &self.apps[a]; if i == self.sel { p.rr(c.inset(4.0), 20.0, white(0.15)); }
            let q = R::new(c.x + c.w / 2.0 - 29.0, c.y + 14.0, 58.0, 58.0);
            match self.icons.get(&app.key) { Some(Some(b)) => p.image(b, q, 1.0), _ => p.rr(q, 15.0, white(0.12)) }
            p.text(&app.name, R::new(c.x + 8.0, c.y + 79.0, c.w - 16.0, 20.0), 12.0, 500, Al::C, white(0.95));
        }
        p.unclip();
        self.draw_scroll(p);
    }
    fn draw_scroll(&self, p: &P) {
        let m = self.max_scroll(); if m > 0.0 { let g = Self::GRID; let h = g.h * g.h / (g.h + m); p.rr(R::new(767.0, g.y + (g.h - h) * (self.scroll.x / m).clamp(0.0, 1.0), 4.0, h), 2.0, white(0.28)); }
    }
    fn draw_hits(&self, p: &P) {
        let home = std::env::var("USERPROFILE").unwrap_or_default(); p.clip(Self::GRID);
        for (i, h) in self.hits.iter().enumerate() {
            let c = self.cell(i); if c.y + c.h < Self::GRID.y || c.y > Self::GRID.y + Self::GRID.h { continue; }
            let on = i == self.sel; if on { p.rr(R::new(c.x, c.y + 2.0, c.w - 4.0, c.h - 4.0), 15.0, p.accent(0.78)); }
            let q = R::new(c.x + 10.0, c.y + 9.0, 36.0, 36.0);
            let tile = |g: u32| { p.rr(q, 10.0, white(if on { 0.24 } else { 0.14 })); p.glyph(g, q, 16.0, white(0.98)); };
            let icon = |k: &str| match self.icons.get(k) { Some(Some(b)) => p.image(b, q, 1.0), _ => tile(0xE8A5) };
            let (name, sub, kind): (String, String, &str) = match h {
                Hit::Calc(a) => { tile(0xE8EF); (a.text.clone(), a.note.clone(), if on { "Enter to copy" } else { "Calculator" }) }
                Hit::App(i) => { icon(&self.apps[*i].key); (self.apps[*i].name.clone(), String::new(), "App") }
                Hit::Cmd(n, g, _) => { tile(*g); (n.clone(), String::new(), "Action") }
                Hit::File(f) => { icon(&file_icon(f)); let (d, n) = f.rsplit_once('\\').unwrap_or(("", f)); let d = d.strip_prefix(home.as_str()).map(|r| format!("Home{}", r.replace('\\', " › "))).unwrap_or_else(|| d.into()); (n.into(), d, if on { "Ctrl+Enter shows folder" } else { "File" }) }
                Hit::Site(u) => { tile(0xE774); (format!("Open {u}"), String::new(), "Website") }
                Hit::Web(q) => { tile(0xE721); (format!("Search the web for “{q}”"), ENGINES[self.cfg.engine].0.into(), "Web") }
            };
            let big = matches!(h, Hit::Calc(_)); let w = c.w - 60.0 - 170.0; let x = q.x + 48.0;
            if sub.is_empty() { p.text(&name, R::new(x, c.y, w, c.h), 14.5, 560, Al::L, white(0.98)); }
            else { p.text(&name, R::new(x, c.y + 7.0, w, 22.0), if big { 17.0 } else { 14.0 }, if big { 660 } else { 560 }, Al::L, white(0.98)); p.text(&sub, R::new(x, c.y + 28.0, w, 17.0), 11.5, 450, Al::L, white(if on { 0.85 } else { 0.60 })); }
            p.text(kind, R::new(c.x + c.w - 174.0, c.y, 156.0, c.h), 11.5, 500, Al::R, white(if on { 0.88 } else { 0.50 }));
        }
        p.unclip(); self.draw_scroll(p);
    }
    fn draw_ctl(&self, p: &P) {
        let r = R::new(20.0, 20.0, 338.0, self.pane_bottom() - 20.0); let k = if self.pane == Pane::All { 30.0 } else { 26.0 }; self.ctl.glass(r, k); p.glass(r, k, 0.44);
        let net = match self.stats.net { Net::Wifi => "Connected", Net::Wired => "Wired", Net::Off => "Offline" }; let wifi = if self.stats.net == Net::Wired { 0xE839 } else { 0xE701 };
        let vol = if self.stats.mute { 0.0 } else { self.stats.vol as f32 / 100.0 };
        let badge = |x: f32, y: f32, g: u32, on: bool| { p.dot(x, y, 17.0, if on { p.accent(1.0) } else { white(0.17) }); p.glyph(g, R::new(x - 17.0, y - 17.0, 34.0, 34.0), 15.0, white(0.98)); };
        let head = |g: u32, on: bool, title: &str, sub: &str| {
            badge(51.0, 53.0, g, on);
            p.text(title, R::new(80.0, 35.0, 260.0, 20.0), 14.0, 640, Al::L, white(0.98)); p.text(sub, R::new(80.0, 54.0, 260.0, 17.0), 12.0, 450, Al::L, white(0.68));
        };
        match self.pane {
            Pane::All => {
                let t = [(wifi, "Network", net, self.stats.net != Net::Off), (0xE702, "Bluetooth", "Settings", false), (0xE708, "Dark mode", if self.dark { "On" } else { "Off" }, self.dark), (0xE7F6, "Sound", "Settings", false)];
                for (c, (g, n, s, on)) in Self::tiles().iter().zip(t) {
                    p.rr(*c, 20.0, white(if c.hit(self.cmouse) { 0.19 } else { 0.12 })); p.line_rr(c.inset(0.5), 19.5, 1.0, white(0.10)); badge(c.x + 29.0, c.y + c.h / 2.0, g, on);
                    p.text(n, R::new(c.x + 54.0, c.y + 12.0, 92.0, 18.0), 13.0, 620, Al::L, white(0.98)); p.text(s, R::new(c.x + 54.0, c.y + 29.0, 92.0, 16.0), 11.5, 450, Al::L, white(0.66));
                }
            }
            Pane::Vol => head(if vol == 0.0 { 0xE74F } else { 0xE995 }, vol > 0.0, &if self.stats.mute { "Muted".into() } else { format!("Volume {}%", self.stats.vol) }, &self.detail),
            Pane::Net => head(wifi, self.stats.net != Net::Off, if self.detail.is_empty() { "Network" } else { &self.detail }, net),
            Pane::Batt => if let Some((n, ac)) = self.stats.batt {
                let sub = if ac { if n >= 100 { "Fully charged" } else { "Plugged in" } } else if self.detail.is_empty() { "On battery" } else { &self.detail };
                head(0xE83F, false, &format!("Battery {n}%"), sub);
                let c = R::new(34.0, 84.0, 310.0, 10.0); p.rr(c, 5.0, white(0.15));
                p.rr(R { w: (c.w * n as f32 / 100.0).max(10.0), ..c }, 5.0, if ac { hex(0x4CD964, 1.0) } else if n < 20 { hex(0xFF5A4F, 1.0) } else { white(0.92) });
            },
            Pane::Walls => {
                p.text("Wallpapers", R::new(36.0, 34.0, 200.0, 22.0), 14.0, 640, Al::L, white(0.96));
                for (i, (f, b)) in self.walls.iter().enumerate() {
                    let c = Self::thumb(i); match b { Some(b) => p.image_rr(b, c, 13.0), None => p.rr(c, 13.0, white(0.12)) }
                    let on = f.to_string_lossy().eq_ignore_ascii_case(&self.cur_wall);
                    if on { p.line_rr(c.inset(1.0), 12.0, 2.4, white(0.98)); } else { p.line_rr(c.inset(0.5), 12.5, 1.0, white(if c.hit(self.cmouse) { 0.75 } else { 0.18 })); }
                }
            }
        }
        for (c, (g, v)) in self.sliders().iter().zip([(if vol == 0.0 { 0xE74F } else { 0xE995 }, Some(vol)), (0xE706, self.bright.map(|b| b as f32 / 100.0))]) {
            p.rr(*c, 19.0, white(0.13));
            if let Some(v) = v { p.rr(R { w: 38.0 + (c.w - 38.0) * v, ..*c }, 19.0, white(0.92)); p.glyph(g, R { w: 38.0, ..*c }, 15.0, hex(0x1B2436, 1.0)); }
            else { p.glyph(g, R { w: 38.0, ..*c }, 15.0, white(0.5)); p.text("Not adjustable on this display", R { x: c.x + 42.0, w: c.w - 54.0, ..*c }, 12.0, 450, Al::L, white(0.55)); }
        }
        for (c, n, _) in self.buttons() { p.rr(c, 18.0, white(if c.hit(self.cmouse) { 0.22 } else { 0.13 })); p.text(n, c, 13.0, 560, Al::C, white(0.96)); }
    }
}

/// Monday-first week containing today: (label, day of month, is today).
fn week() -> Vec<(&'static str, i64, bool)> {
    let t = unsafe { GetLocalTime() }; let (y, m, d) = (t.wYear as i64, t.wMonth as i64, t.wDay as i64);
    let y2 = if m <= 2 { y - 1 } else { y }; let era = y2 / 400; let yoe = y2 - era * 400; let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy; let back = (t.wDayOfWeek as i64 + 6) % 7;
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].into_iter().enumerate().map(|(i, n)| {
        let z = days - back + i as i64; let doe = z.rem_euclid(146097); let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); let mp = (5 * doy + 2) / 153; (n, doy - (153 * mp + 2) / 5 + 1, i as i64 == back)
    }).collect()
}
