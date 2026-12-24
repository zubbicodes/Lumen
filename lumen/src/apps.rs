//! Installed apps, open windows, and turning mixed Windows icons into one matching set.
use std::{ffi::c_void, path::{Path, PathBuf}};
use windows::{
    Win32::{
        Foundation::*, Graphics::{Dwm::*, Gdi::*, Imaging::*}, Storage::{EnhancedStorage::*, Packaging::Appx::*},
        System::{Com::{*, StructuredStorage::PropVariantToStringAlloc}, Threading::*},
        UI::{Shell::{*, PropertiesSystem::*}, WindowsAndMessaging::*},
    },
    core::*,
};

#[derive(Clone)]
pub struct AppEntry { pub name: String, pub key: String, pub target: String }
#[derive(Clone)]
pub struct Win { pub hwnd: isize, pub aumid: String, pub exe: String }
pub struct Pixels { pub w: u32, pub h: u32, pub px: Vec<u8> }

pub fn hs(s: &str) -> HSTRING { HSTRING::from(s) }
fn take(p: PWSTR) -> String { unsafe { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as *const c_void)); s } }

/// Everything in the Start menu's "All apps", with keys Lumen can launch.
pub fn index() -> Vec<AppEntry> { unsafe {
    let mut out = vec![];
    let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None) else { return out };
    let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
    loop {
        let mut it = [None]; let mut n = 0;
        if en.Next(&mut it, Some(&mut n)).is_err() || n == 0 { break; }
        let Some(it) = it[0].take() else { break };
        let Ok(name) = it.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)) else { continue };
        let Ok(i2) = it.cast::<IShellItem2>() else { continue };
        let get = |k: &PROPERTYKEY| i2.GetString(k).map(|p| take(p)).unwrap_or_default();
        let (id, target) = (get(&PKEY_AppUserModel_ID), get(&PKEY_Link_TargetParsingPath).to_lowercase());
        let low = name.to_lowercase();
        let doc = [".url", ".html", ".htm", ".chm", ".txt", ".pdf", ".rtf", ".md"].iter().any(|e| target.ends_with(e)) || id.starts_with("http");
        if id.is_empty() || doc || low.contains("uninstall") || low.contains("release notes") { continue; }
        out.push(AppEntry { name, key: format!("app:{id}"), target });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
} }

fn shell_path(key: &str) -> String { match key.split_once(':') { Some(("app", id)) => format!("shell:AppsFolder\\{id}"), Some(("path", p)) => p.into(), _ => key.into() } }

pub fn launch(key: &str) { open(&shell_path(key)) }
/// Show a file in its folder.
pub fn reveal(p: &str) { unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &hs(&format!("/select,\"{p}\"")), None, SW_SHOWNORMAL); } }
pub fn title(h: HWND) -> String { let mut b = [0u16; 256]; let n = unsafe { GetWindowTextW(h, &mut b) }; String::from_utf16_lossy(&b[..n as usize]) }
pub fn open(target: &str) { unsafe { ShellExecuteW(None, w!("open"), &hs(target), None, None, SW_SHOWNORMAL); } }

pub fn exe_of(hwnd: HWND) -> (String, String) { unsafe {
    let mut pid = 0; GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return Default::default() };
    let mut b = [0u16; 1024]; let mut n = b.len() as u32;
    let exe = if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok() { String::from_utf16_lossy(&b[..n as usize]) } else { String::new() };
    let mut n = 512u32; let mut a = [0u16; 512];
    let id = if GetApplicationUserModelId(p, &mut n, Some(PWSTR(a.as_mut_ptr()))).is_ok() { String::from_utf16_lossy(&a[..(n as usize).saturating_sub(1)]) } else { String::new() };
    let _ = CloseHandle(p); (exe, id)
} }

pub fn class_of(h: HWND) -> String { let mut b = [0u16; 128]; let n = unsafe { GetClassNameW(h, &mut b) }; String::from_utf16_lossy(&b[..n as usize]) }

/// Windows a person would expect in a dock (same rules as Alt+Tab).
pub fn windows() -> Vec<Win> { unsafe {
    extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL { unsafe {
        let v = &mut *(l.0 as *mut Vec<HWND>);
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        if !IsWindowVisible(h).as_bool() || ex & WS_EX_TOOLWINDOW.0 != 0 || (ex & WS_EX_NOACTIVATE.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0) || (owned && ex & WS_EX_APPWINDOW.0 == 0) || GetWindowTextLengthW(h) == 0 { return true.into(); }
        let mut c = 0u32; let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as _, 4);
        if c != 0 || matches!(class_of(h).as_str(), "Progman" | "WorkerW" | "Windows.UI.Core.CoreWindow" | "Shell_TrayWnd") { return true.into(); }
        v.push(h); true.into()
    } }
    let mut v: Vec<HWND> = vec![];
    let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    v.into_iter().map(ident).collect()
} }

pub fn ident(h: HWND) -> Win { unsafe {
    let aumid = SHGetPropertyStoreForWindow::<IPropertyStore>(h).and_then(|s| s.GetValue(&PKEY_AppUserModel_ID)).ok()
        .and_then(|v| PropVariantToStringAlloc(&v).ok()).map(|p| take(p)).unwrap_or_default();
    let (exe, pid) = exe_of(h);
    Win { hwnd: h.0 as isize, aumid: if aumid.is_empty() { pid } else { aumid }, exe }
} }

/// Map a window to an app key, preferring entries that exist in the app index.
pub fn resolve(w: &Win, apps: &[AppEntry]) -> (String, String) {
    let eq = |a: &AppEntry| !w.aumid.is_empty() && a.key[4..].eq_ignore_ascii_case(&w.aumid);
    let exe = w.exe.to_lowercase(); let file = exe.rsplit('\\').next().unwrap_or("").to_string();
    let hit = apps.iter().find(|a| eq(a)).or_else(|| apps.iter().find(|a| !exe.is_empty() && a.target == exe))
        .or_else(|| apps.iter().find(|a| !file.is_empty() && a.target.ends_with(&format!("\\{file}"))));
    if file == "explorer.exe" { return ("app:Microsoft.Windows.Explorer".into(), "File Explorer".into()); }
    if let Some(a) = hit { return (a.key.clone(), a.name.clone()); }
    let stem = Path::new(&w.exe).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "App".into());
    let mut c = stem.chars(); let name = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or(stem);
    (format!("path:{}", w.exe), name)
}

/// Pinned taskbar shortcuts, so the dock starts out familiar.
pub fn taskbar_pins() -> Vec<PathBuf> {
    let Some(a) = std::env::var_os("APPDATA") else { return vec![] };
    let mut v: Vec<_> = std::fs::read_dir(Path::new(&a).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar")).into_iter().flatten().flatten()
        .map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))).collect();
    v.sort(); v
}

const N: usize = 160;
/// Fetch an app's icon and seat it on a rounded tile.
pub fn icon(key: &str) -> Option<Pixels> { unsafe {
    let item: IShellItemImageFactory = SHCreateItemFromParsingName(&hs(&shell_path(key)), None).ok()?;
    let bmp = item.GetImage(SIZE { cx: 256, cy: 256 }, SIIGBF_ICONONLY).ok()?;
    let mut bm = BITMAP::default(); GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
    let (w, h) = (bm.bmWidth as usize, bm.bmHeight.unsigned_abs() as usize);
    let mut px = vec![0u8; w * h * 4];
    let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
    let dc = GetDC(None); let got = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS); ReleaseDC(None, dc); let _ = DeleteObject(bmp.into());
    if got == 0 || w == 0 { return None; }
    if px.chunks(4).all(|p| p[3] == 0) { px.chunks_mut(4).for_each(|p| p[3] = 255); }
    Some(tile(&px, w, h, key.contains("RecycleBin")))
} }

fn tile(src: &[u8], w: usize, h: usize, bare: bool) -> Pixels {
    let a = |x: usize, y: usize| src[(y * w + x) * 4 + 3];
    let (mut x0, mut y0, mut x1, mut y1, mut solid, mut lum, mut sat) = (w, h, 0, 0, 0usize, 0f32, 0f32);
    for y in 0..h { for x in 0..w { if a(x, y) > 24 {
        x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x + 1); y1 = y1.max(y + 1); solid += 1;
        let p = &src[(y * w + x) * 4..]; let k = p[3] as f32; let (b, g, r) = (p[0] as f32 / k, p[1] as f32 / k, p[2] as f32 / k);
        lum += 0.114 * b + 0.587 * g + 0.299 * r; sat += r.max(g).max(b) - r.min(g).min(b);
    } } }
    if solid == 0 { return Pixels { w: 1, h: 1, px: vec![0; 4] }; }
    let (lum, sat) = (lum / solid as f32, sat / solid as f32);
    let (bw, bh) = (x1 - x0, y1 - y0);
    // Is the artwork already a full app tile? Then fill the shape with it; otherwise seat it on a tile.
    let corner = |fx: f32, fy: f32| a(x0 + ((bw - 1) as f32 * fx) as usize, y0 + ((bh - 1) as f32 * fy) as usize) > 200;
    let full = !bare && (bw as f32 / bh as f32 - 1.0).abs() < 0.06 && solid as f32 > 0.90 * (bw * bh) as f32
        && [(0.09, 0.09), (0.91, 0.09), (0.09, 0.91), (0.91, 0.91)].iter().all(|&(x, y)| corner(x, y));
    let fit = if full { 1.03 } else if bare { 0.92 } else { 0.70 };
    let q = bw.max(bh) as f32 / (N as f32 * fit); // source pixels per output pixel
    let (cx, cy) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0);
    let (top, bot) = if lum > 0.80 && sat < 0.12 { ([0.27, 0.23, 0.21], [0.13, 0.10, 0.09]) } else { ([1.0, 1.0, 1.0], [0.93, 0.90, 0.885]) }; // BGR
    let mut px = vec![0u8; N * N * 4];
    let taps = (q.ceil() as i32).clamp(1, 4);
    for y in 0..N { for x in 0..N {
        let mut s = [0f32; 4];
        for j in 0..taps { for i in 0..taps {
            let sx = cx + (x as f32 + (i as f32 + 0.5) / taps as f32 - N as f32 / 2.0) * q - 0.5;
            let sy = cy + (y as f32 + (j as f32 + 0.5) / taps as f32 - N as f32 / 2.0) * q - 0.5;
            let (ix, iy) = (sx.floor(), sy.floor()); let (fx, fy) = (sx - ix, sy - iy);
            for (dx, dy, k) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
                let (mut u, mut v) = (ix as i32 + dx, iy as i32 + dy);
                if full { u = u.clamp(x0 as i32 + 1, x1 as i32 - 2); v = v.clamp(y0 as i32 + 1, y1 as i32 - 2); }
                if u < 0 || v < 0 || u >= w as i32 || v >= h as i32 { continue; }
                let p = (v as usize * w + u as usize) * 4; for c in 0..4 { s[c] += src[p + c] as f32 * k; }
            }
        } }
        for c in &mut s { *c /= (taps * taps) as f32 * 255.0; }
        if !bare {
            let t = y as f32 / N as f32;
            let (u, v) = ((x as f32 + 0.5) / (N as f32 / 2.0) - 1.0, (y as f32 + 0.5) / (N as f32 / 2.0) - 1.0);
            let d = (u.abs().powf(5.0) + v.abs().powf(5.0)).powf(0.2); // superellipse
            let m = ((1.0 - d) * N as f32 / 2.0).clamp(0.0, 1.0);
            let rim = (1.0 - (1.0 - d) * N as f32 / 5.0).clamp(0.0, 1.0) * (0.30 * (-v).max(0.0) + 0.06);
            let gloss = 0.07 * (1.0 - t * 2.2).max(0.0);
            for c in 0..3 {
                let base = top[c] + (bot[c] - top[c]) * t;
                let col = s[c] + base * (1.0 - s[3]);
                s[c] = (col + (1.0 - col) * (rim + gloss)).clamp(0.0, 1.0) * m;
            }
            s[3] = m;
        }
        let o = (y * N + x) * 4; for c in 0..4 { px[o + c] = (s[c] * 255.0 + 0.5) as u8; }
    } }
    Pixels { w: N as u32, h: N as u32, px }
}

pub fn wic() -> Result<IWICImagingFactory> { unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) } }
pub fn decode(f: &IWICImagingFactory, d: &IWICBitmapDecoder, w: u32, h: u32) -> Result<Pixels> { unsafe { // scaled to cover w x h
    let fr = d.GetFrame(0)?; let (mut iw, mut ih) = (0, 0); fr.GetSize(&mut iw, &mut ih)?;
    let q = (w as f32 / iw as f32).max(h as f32 / ih as f32).min(1.0);
    let (nw, nh) = (((iw as f32 * q) as u32).max(1), ((ih as f32 * q) as u32).max(1));
    let sc = f.CreateBitmapScaler()?; sc.Initialize(&fr, nw, nh, WICBitmapInterpolationModeFant)?;
    let cv = f.CreateFormatConverter()?; cv.Initialize(&sc, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let mut px = vec![0u8; (nw * nh * 4) as usize]; cv.CopyPixels(std::ptr::null(), nw * 4, &mut px)?;
    Ok(Pixels { w: nw, h: nh, px })
} }
pub fn image(path: &Path, w: u32, h: u32) -> Option<Pixels> { unsafe {
    let f = wic().ok()?;
    let d = f.CreateDecoderFromFilename(&HSTRING::from(path.as_os_str()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
    decode(&f, &d, w, h).ok()
} }
/// Three box passes ~ gaussian; used for the glass inside the big clock numerals.
pub fn blur(p: &mut Pixels, r: usize) {
    let (w, h) = (p.w as usize, p.h as usize);
    for _ in 0..3 { for vert in [false, true] {
        let (n, m, st, ln) = if vert { (h, w, w * 4, 4) } else { (w, h, 4, w * 4) };
        let mut line = vec![0u8; n];
        for l in 0..m { for c in 0..4 {
            let at = |i: usize| l * ln + i * st + c;
            for i in 0..n { line[i] = p.px[at(i)]; }
            let g = |i: isize| line[i.clamp(0, n as isize - 1) as usize] as u32;
            let mut s: u32 = (-(r as isize)..=r as isize).map(g).sum();
            for i in 0..n { p.px[at(i)] = (s / (2 * r as u32 + 1)) as u8; s = s + g((i + r + 1) as isize) - g(i as isize - r as isize); }
        } }
    } }
}
