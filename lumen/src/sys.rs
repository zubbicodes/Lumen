//! System state and switches: CPU, memory, battery, network, sound, brightness, theme, wallpaper, media, taskbar.
use crate::apps::{self, hs, Pixels};
use std::{path::Path, sync::mpsc::*, time::Duration};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::*,
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName, Foundation::*, Globalization::*, Networking::NetworkListManager::*, Graphics::Imaging::*, Media::Audio::{Endpoints::*, *},
        NetworkManagement::IpHelper::*, Storage::FileSystem::*,
        System::{Com::*, DataExchange::*, IO::DeviceIoControl, Memory::*, Power::*, Registry::*, SystemInformation::*, Threading::*, WinRT::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Net { #[default] Off, Wifi, Wired }
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Stats { pub cpu: u8, pub ram: u8, pub batt: Option<(u8, bool)>, pub net: Net, pub vol: u8, pub mute: bool }
#[derive(Default)]
pub struct Sampler { idle: u64, total: u64, vol: Option<IAudioEndpointVolume>, n: u32 }

impl Sampler {
    pub fn sample(&mut self) -> Stats { unsafe {
        let f = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        let (mut i, mut k, mut u) = Default::default();
        let _ = GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u));
        let (idle, total) = (f(i), f(k) + f(u));
        let (di, dt) = (idle.wrapping_sub(self.idle), total.wrapping_sub(self.total).max(1));
        let cpu = if self.total == 0 { 0 } else { (100.0 * (1.0 - di as f64 / dt as f64)).clamp(0.0, 100.0) as u8 };
        (self.idle, self.total) = (idle, total);
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() }; let _ = GlobalMemoryStatusEx(&mut m);
        let mut p = SYSTEM_POWER_STATUS::default(); let _ = GetSystemPowerStatus(&mut p);
        let batt = (p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100).then_some((p.BatteryLifePercent, p.ACLineStatus == 1));
        let mut ix = 0; let mut net = Net::Off;
        if GetBestInterface(0x0808_0808, &mut ix) == 0 { // route lookup only; sends nothing
            let mut row = MIB_IFROW { dwIndex: ix, ..Default::default() };
            if GetIfEntry(&mut row) == 0 { net = if row.dwType == 71 { Net::Wifi } else { Net::Wired }; }
        }
        self.n += 1; if self.n % 8 == 1 { self.vol = endpoint().ok(); } // follow default-device changes
        let (vol, mute) = self.volume();
        Stats { cpu, ram: m.dwMemoryLoad as u8, batt, net, vol, mute }
    } }
    pub fn volume(&self) -> (u8, bool) { unsafe {
        self.vol.as_ref().map_or((0, true), |v| ((v.GetMasterVolumeLevelScalar().unwrap_or(0.0) * 100.0).round() as u8, v.GetMute().is_ok_and(|b| b.as_bool())))
    } }
    pub fn set_volume(&self, t: f32) { if let Some(v) = &self.vol { unsafe { let _ = v.SetMasterVolumeLevelScalar(t.clamp(0.0, 1.0), std::ptr::null()); let _ = v.SetMute(false, std::ptr::null()); } } }
}
impl Sampler { pub fn toggle_mute(&self) { if let Some(v) = &self.vol { unsafe { let on = v.GetMute().is_ok_and(|b| b.as_bool()); let _ = v.SetMute(!on, std::ptr::null()); } } } }
pub fn copy_text(s: &str) { unsafe {
    let t: Vec<u16> = s.encode_utf16().chain([0]).collect(); if OpenClipboard(None).is_err() { return; }
    let _ = EmptyClipboard();
    if let Ok(m) = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2) { let p = GlobalLock(m) as *mut u16; if !p.is_null() {
        std::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len()); let _ = GlobalUnlock(m);
        if SetClipboardData(13, Some(HANDLE(m.0))).is_err() { let _ = GlobalFree(Some(m)); } // on success Windows owns it
    } }
    let _ = CloseClipboard();
} }
pub fn paste_text() -> String { unsafe {
    if OpenClipboard(None).is_err() { return String::new(); }
    let s = GetClipboardData(13).ok().and_then(|h| { let g = HGLOBAL(h.0); let p = GlobalLock(g) as *const u16; if p.is_null() { return None; }
        let n = (0..GlobalSize(g) / 2).take_while(|&i| *p.add(i) != 0).count(); let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n)); let _ = GlobalUnlock(g); Some(s) }).unwrap_or_default();
    let _ = CloseClipboard(); s
} }
/// Name of the speakers or headphones in use.
pub fn output_name() -> Option<String> { unsafe {
    let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let v = e.GetDefaultAudioEndpoint(eRender, eConsole).ok()?.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_Device_FriendlyName).ok()?;
    let s = v.to_string(); (!s.is_empty()).then_some(s)
} }
/// Name of the connected network, as Windows shows it.
pub fn network_name() -> Option<String> { unsafe {
    let m: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok()?;
    let en = m.GetNetworks(NLM_ENUM_NETWORK_CONNECTED).ok()?; let mut n = [None]; en.Next(&mut n, None).ok()?;
    n[0].take()?.GetName().ok().map(|s| String::from_utf16_lossy(&s))
} }
/// Minutes of battery left, when Windows has an estimate.
pub fn battery_minutes() -> Option<u32> { unsafe {
    let mut p = SYSTEM_POWER_STATUS::default(); GetSystemPowerStatus(&mut p).ok()?; (p.BatteryLifeTime != u32::MAX).then_some(p.BatteryLifeTime / 60)
} }
/// Same as the corner of the Windows taskbar: show the desktop, or bring the windows back.
pub fn toggle_desktop() { unsafe {
    const TOGGLE_DESKTOP: usize = 407; // the taskbar's own command; Shell.ToggleDesktop stops responding once Lumen has held the focus
    if let Some(Err(e)) = tray().map(|t| PostMessageW(Some(t), WM_COMMAND, WPARAM(TOGGLE_DESKTOP), LPARAM(0))) { crate::log(&format!("show desktop: {e}")); }
} }
fn endpoint() -> Result<IAudioEndpointVolume> { unsafe {
    let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    e.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)
} }

pub fn time() -> String { unsafe { // honours the 12/24h choice in Windows settings
    let mut b = [0u16; 32]; let n = GetTimeFormatEx(None, TIME_NOSECONDS | TIME_FORMAT_FLAGS(TIME_NOTIMEMARKER.0), None, None, Some(&mut b));
    String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]).trim().to_string()
} }
pub fn date(fmt: PCWSTR) -> String { unsafe {
    let mut b = [0u16; 64]; let n = GetDateFormatEx(None, ENUM_DATE_FORMATS_FLAGS(0), None, fmt, Some(&mut b), None);
    String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)])
} }

fn lcd<T>(f: impl FnOnce(HANDLE) -> Option<T>) -> Option<T> { unsafe {
    let h = CreateFileW(w!(r"\\.\LCD"), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None).ok()?;
    let r = f(h); let _ = CloseHandle(h); r
} }
pub fn brightness() -> Option<u8> { lcd(|h| unsafe {
    let mut b = [0u8; 3]; let mut n = 0;
    DeviceIoControl(h, 0x230498, None, 0, Some(b.as_mut_ptr() as _), 3, Some(&mut n), None).ok()?;
    (n == 3).then_some(if b[0] == 2 { b[2] } else { b[1] })
}) }
pub fn set_brightness(v: u8) { lcd(|h| unsafe {
    let b = [3u8, v, v]; let mut n = 0; DeviceIoControl(h, 0x23049C, Some(b.as_ptr() as _), 3, None, 0, Some(&mut n), None).ok()
}); }

// ---- registry
pub fn reg_dword(path: PCWSTR, name: PCWSTR) -> Option<u32> { unsafe {
    let (mut v, mut n) = (0u32, 4u32);
    RegGetValueW(HKEY_CURRENT_USER, path, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)).is_ok().then_some(v)
} }
fn reg_set(path: PCWSTR, name: PCWSTR, ty: REG_VALUE_TYPE, data: &[u8]) { unsafe { let _ = RegSetKeyValueW(HKEY_CURRENT_USER, path, name, ty.0, Some(data.as_ptr() as _), data.len() as u32); } }
const THEME: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
pub fn dark() -> bool { reg_dword(THEME, w!("AppsUseLightTheme")) == Some(0) }
pub fn set_dark(on: bool) { unsafe {
    for n in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] { reg_set(THEME, n, REG_DWORD, &(!on as u32).to_le_bytes()); }
    let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("ImmersiveColorSet").0 as isize));
} }
pub fn autostart() -> bool { unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("Lumen"), RRF_RT_REG_SZ, None, None, None).is_ok() } }
pub fn set_autostart(on: bool) {
    if on {
        let Ok(e) = std::env::current_exe() else { return };
        let s: Vec<u8> = format!("\"{}\"\0", e.display()).encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        reg_set(RUN, w!("Lumen"), REG_SZ, &s);
    } else { unsafe { let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Lumen")); } }
}
pub fn wallpaper() -> String { unsafe {
    let mut b = [0u16; 1024]; let _ = SystemParametersInfoW(SPI_GETDESKWALLPAPER, 1024, Some(b.as_mut_ptr() as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    String::from_utf16_lossy(&b).trim_end_matches('\0').to_string()
} }
pub fn set_wallpaper(p: &str) { unsafe {
    if let Ok(d) = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL) {
        let _ = d.SetPosition(DWPOS_FILL); let _ = d.SetWallpaper(None, &hs(p));
    }
} }

// ---- the stock taskbar
fn trays() -> Vec<HWND> { unsafe {
    let mut v = vec![]; for c in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut last = None; while let Ok(h) = FindWindowExW(None, last, c, None) { v.push(h); last = Some(h); }
    } v
} }
pub fn tray() -> Option<HWND> { trays().first().copied() }
fn tray_state(set: Option<isize>) -> usize { unsafe {
    let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: tray().unwrap_or_default(), ..Default::default() };
    match set { Some(s) => { d.lParam = LPARAM(s); SHAppBarMessage(ABM_SETSTATE, &mut d) } None => SHAppBarMessage(ABM_GETSTATE, &mut d) }
} }
/// Hide the taskbar. Auto-hide is switched on first so Windows hands its strip of screen back to apps.
pub fn hide_taskbar() { if tray_state(None) & 1 == 0 { tray_state(Some(1)); } rehide_taskbar(); }
pub fn rehide_taskbar() { for h in trays() { unsafe { if IsWindowVisible(h).as_bool() { let _ = ShowWindow(h, SW_HIDE); } } } }
pub fn show_taskbar() { for h in trays() { unsafe { let _ = ShowWindow(h, SW_SHOWNA); } } }
pub fn restore_taskbar(autohide: bool) { show_taskbar(); tray_state(Some(autohide as isize)); show_taskbar(); }
pub fn taskbar_autohide() -> bool { tray_state(None) & 1 == 1 }

// ---- now playing
#[derive(Default)]
pub struct Media { pub title: String, pub artist: String, pub playing: bool, pub art: Option<Pixels> }
pub enum Cmd { Refresh, Toggle, Next, Prev }

/// Runs on its own thread; sleeps until the media session changes.
pub fn media_loop(rx: Receiver<Cmd>, tx: Sender<Cmd>, out: impl Fn(Media)) -> Result<()> {
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)?; }
    let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()?;
    let t = tx.clone(); mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| { let _ = t.send(Cmd::Refresh); Ok(()) }))?;
    let mut cur: Option<(GlobalSystemMediaTransportControlsSession, i64, i64)> = None;
    let (mut last, _) = (String::new(), tx.send(Cmd::Refresh));
    while let Ok(c) = rx.recv() {
        match c {
            Cmd::Refresh => { std::thread::sleep(Duration::from_millis(120)); while matches!(rx.try_recv(), Ok(Cmd::Refresh)) {} }
            _ => if let Some((s, ..)) = &cur { let _ = match c { Cmd::Toggle => s.TryTogglePlayPauseAsync(), Cmd::Next => s.TrySkipNextAsync(), _ => s.TrySkipPreviousAsync() }.and_then(|o| o.join()); }
        }
        let now = mgr.GetCurrentSession().ok();
        if now.as_ref() != cur.as_ref().map(|c| &c.0) {
            if let Some((s, a, b)) = cur.take() { let _ = s.RemoveMediaPropertiesChanged(a); let _ = s.RemovePlaybackInfoChanged(b); }
            if let Some(s) = &now {
                let (a, b) = (tx.clone(), tx.clone());
                let a = s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| { let _ = a.send(Cmd::Refresh); Ok(()) }))?;
                let b = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| { let _ = b.send(Cmd::Refresh); Ok(()) }))?;
                cur = Some((s.clone(), a, b));
            }
        }
        let read = || -> Result<Media> {
            let Some((s, ..)) = &cur else { return Ok(Media::default()) };
            let p = s.TryGetMediaPropertiesAsync()?.join()?;
            let playing = s.GetPlaybackInfo()?.PlaybackStatus()? == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
            let art = p.Thumbnail().and_then(|t| t.OpenReadAsync()?.join()).and_then(|r| unsafe {
                let st: IStream = CreateStreamOverRandomAccessStream(&r)?; let f = apps::wic()?;
                apps::decode(&f, &f.CreateDecoderFromStream(&st, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?, 192, 192)
            }).ok();
            Ok(Media { title: p.Title()?.to_string_lossy(), artist: p.Artist()?.to_string_lossy(), playing, art })
        };
        let m = read().unwrap_or_default();
        let sig = format!("{}|{}|{}|{}", m.title, m.artist, m.playing, m.art.as_ref().map_or(0, |a| a.px.iter().step_by(97).map(|&b| b as u64).sum::<u64>()));
        if sig != last { last = sig; out(m); }
    }
    Ok(())
}
pub fn wallpapers(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir.join("Wallpapers")).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| ["png", "jpg", "jpeg"].iter().any(|e| x.eq_ignore_ascii_case(e)))).collect();
    v.sort(); v.truncate(9); v
}
