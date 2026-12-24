//! GPU plumbing: the compositor (live glass blur), Direct2D surfaces, and drawing helpers.
use std::{cell::{Cell, RefCell}, collections::HashMap};
use windows::{
    Foundation::Size,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    System::DispatcherQueueController,
    UI::Composition::{Desktop::DesktopWindowTarget, *},
    Win32::{
        Foundation::*,
        Graphics::{Direct2D::{Common::*, *}, Direct3D::*, Direct3D11::*, DirectWrite::*, Dwm::*, Dxgi::{Common::*, IDXGIDevice}, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, WinRT::{Composition::*, *}},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2, Vector3};

pub type Bmp = ID2D1Bitmap1;
pub fn v2(x: f32, y: f32) -> Vector2 { Vector2 { x, y } }
pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F { D2D1_COLOR_F { r, g, b, a } }
pub fn white(a: f32) -> D2D1_COLOR_F { rgba(1.0, 1.0, 1.0, a) }
pub fn black(a: f32) -> D2D1_COLOR_F { rgba(0.0, 0.0, 0.0, a) }
pub fn hex(h: u32, a: f32) -> D2D1_COLOR_F { rgba((h >> 16 & 255) as f32 / 255.0, (h >> 8 & 255) as f32 / 255.0, (h & 255) as f32 / 255.0, a) }

/// Rectangle in device-independent pixels.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct R { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> R { R { x, y, w, h } }
    pub fn hit(&self, p: (f32, f32)) -> bool { p.0 >= self.x && p.1 >= self.y && p.0 < self.x + self.w && p.1 < self.y + self.h }
    pub fn inset(&self, k: f32) -> R { R::new(self.x + k, self.y + k, self.w - 2.0 * k, self.h - 2.0 * k) }
    fn d2d(&self) -> D2D_RECT_F { D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h } }
}

/// Damped spring; everything that moves in Lumen moves with one of these.
#[derive(Clone, Copy)]
pub struct Spring { pub x: f32, pub v: f32, pub to: f32, k: f32, c: f32 }
impl Spring {
    pub fn new(x: f32, response: f32, damping: f32) -> Self {
        let w = std::f32::consts::TAU / response;
        Spring { x, v: 0.0, to: x, k: w * w, c: 2.0 * damping * w }
    }
    pub fn step(&mut self, dt: f32) -> bool {
        if self.x == self.to && self.v == 0.0 { return false; }
        let n = (dt / 0.004).ceil().max(1.0); let h = dt / n;
        for _ in 0..n as i32 { self.v += (-self.k * (self.x - self.to) - self.c * self.v) * h; self.x += self.v * h; }
        if (self.x - self.to).abs() < 0.0015 && self.v.abs() < 0.015 { self.x = self.to; self.v = 0.0; }
        true
    }
}

pub struct Gfx {
    pub comp: Compositor,
    pub dc: ID2D1DeviceContext,
    pub factory: ID2D1Factory,
    pub dw: IDWriteFactory,
    dev: CompositionGraphicsDevice,
    /// Look chosen in settings: glass darkness multiplier and highlight colour.
    pub tint: Cell<f32>, pub accent: Cell<u32>,
    fmts: RefCell<HashMap<(u8, u32, i32, i32), IDWriteTextFormat>>,
    round: ID2D1StrokeStyle,
    _queue: DispatcherQueueController,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Al { L, C, R }

impl Gfx {
    pub fn new() -> Result<Gfx> { unsafe {
        let _queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA })?;
        let mut d3d: Option<ID3D11Device> = None;
        for t in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            if D3D11CreateDevice(None, t, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None).is_ok() { break; }
        }
        let dxgi: IDXGIDevice = d3d.ok_or_else(|| Error::from(E_FAIL))?.cast()?;
        let d2d = D2D1CreateDevice(&dxgi, None)?;
        let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let factory = d2d.GetFactory()?;
        let comp = Compositor::new()?;
        let dev = comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&d2d)?;
        let round = factory.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, dashCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() }, None)?;
        Ok(Gfx { comp, dc, factory, dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?, dev, tint: Cell::new(1.0), accent: Cell::new(0x2F8CFF), fmts: Default::default(), round, _queue })
    } }
    /// Premultiplied BGRA pixels -> GPU bitmap.
    pub fn bitmap(&self, px: &[u8], w: u32, h: u32) -> Option<Bmp> { unsafe {
        if px.len() < (w * h * 4) as usize { return None; }
        self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as _), w * 4, &D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0, ..Default::default() }).ok()
    } }
    fn fmt(&self, icon: bool, size: f32, weight: i32, al: Al) -> Option<IDWriteTextFormat> { unsafe {
        let key = (icon as u8, size.to_bits(), weight, al as i32);
        if let Some(f) = self.fmts.borrow().get(&key) { return Some(f.clone()); }
        let fam = if icon { w!("Segoe Fluent Icons") } else if size >= 20.0 { w!("Segoe UI Variable Display") } else { w!("Segoe UI Variable Text") };
        let f = self.dw.CreateTextFormat(fam, None, DWRITE_FONT_WEIGHT(weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("")).ok()?;
        let _ = f.SetTextAlignment(match al { Al::L => DWRITE_TEXT_ALIGNMENT_LEADING, Al::C => DWRITE_TEXT_ALIGNMENT_CENTER, Al::R => DWRITE_TEXT_ALIGNMENT_TRAILING });
        let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        if !icon {
            let el = self.dw.CreateEllipsisTrimmingSign(&f).ok()?;
            let _ = f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &el);
        }
        self.fmts.borrow_mut().insert(key, f.clone());
        Some(f)
    } }
    pub fn measure(&self, s: &str, size: f32, weight: i32) -> f32 { unsafe {
        let Some(f) = self.fmt(false, size, weight, Al::L) else { return 0.0 };
        let t: Vec<u16> = s.encode_utf16().collect();
        let Ok(l) = self.dw.CreateTextLayout(&t, &f, 4000.0, 100.0) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = l.GetMetrics(&mut m); m.widthIncludingTrailingWhitespace
    } }
    /// Outline of a string, for the big glass numerals. Origin is the baseline start; returns the width too.
    pub fn outline(&self, s: &str, family: PCWSTR, size: f32, weight: i32, stretch: DWRITE_FONT_STRETCH, track: f32) -> Option<(ID2D1PathGeometry, f32)> { unsafe {
        let mut col = None; self.dw.GetSystemFontCollection(&mut col, false).ok()?; let col = col?;
        let (mut i, mut ok) = (0, BOOL(0)); col.FindFamilyName(family, &mut i, &mut ok).ok()?;
        if !ok.as_bool() { col.FindFamilyName(w!("Segoe UI"), &mut i, &mut ok).ok()?; }
        let face = col.GetFontFamily(i).ok()?.GetFirstMatchingFont(DWRITE_FONT_WEIGHT(weight), stretch, DWRITE_FONT_STYLE_NORMAL).ok()?.CreateFontFace().ok()?;
        let cp: Vec<u32> = s.chars().map(|c| c as u32).collect();
        let n = cp.len(); let mut gi = vec![0u16; n];
        face.GetGlyphIndices(cp.as_ptr(), n as u32, gi.as_mut_ptr()).ok()?;
        let mut gm = vec![DWRITE_GLYPH_METRICS::default(); n];
        face.GetDesignGlyphMetrics(gi.as_ptr(), n as u32, gm.as_mut_ptr(), false).ok()?;
        let mut fm = DWRITE_FONT_METRICS::default(); face.GetMetrics(&mut fm);
        let adv: Vec<f32> = gm.iter().map(|g| g.advanceWidth as f32 * size / fm.designUnitsPerEm as f32 + track).collect();
        let geo = self.factory.CreatePathGeometry().ok()?;
        let sink = geo.Open().ok()?;
        face.GetGlyphRunOutline(size, gi.as_ptr(), Some(adv.as_ptr()), None, n as u32, false, false, &sink).ok()?;
        sink.Close().ok()?;
        Some((geo, adv.iter().sum::<f32>() - track))
    } }
}

impl Gfx {
    /// Transform an outline and round off its corners by growing it `by` in total.
    pub fn soften(&self, g: &ID2D1PathGeometry, m: &Matrix3x2, by: f32) -> Result<ID2D1PathGeometry> { unsafe {
        let base = self.factory.CreateTransformedGeometry(g, m)?;
        let fat = self.factory.CreatePathGeometry()?; let k = fat.Open()?; base.Widen(by, &self.round, None, 0.1, &k)?; k.Close()?;
        let out = self.factory.CreatePathGeometry()?; let k = out.Open()?; fat.CombineWithGeometry(&base, D2D1_COMBINE_MODE_UNION, None, 0.1, &k)?; k.Close()?;
        Ok(out)
    } }
    /// Draw into memory instead of a window; returns BGRA rows.
    pub fn offscreen(&self, w: u32, h: u32, s: f32, f: impl FnOnce(&P)) -> Result<Vec<u8>> { unsafe {
        let make = |o| self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: o, ..Default::default() });
        let (to, cpu) = (make(D2D1_BITMAP_OPTIONS_TARGET)?, make(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)?);
        let dc = self.dc.clone(); dc.SetTarget(&to); dc.BeginDraw(); dc.SetTransform(&Matrix3x2 { m11: s, m12: 0.0, m21: 0.0, m22: s, m31: 0.0, m32: 0.0 });
        dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); f(&P { g: self, dc: dc.clone() }); dc.EndDraw(None, None)?; dc.SetTarget(None);
        cpu.CopyFromBitmap(None, &to, None)?; let m = cpu.Map(D2D1_MAP_OPTIONS_READ)?;
        let out = (0..h).flat_map(|y| std::slice::from_raw_parts(m.bits.add((y * m.pitch) as usize), w as usize * 4).iter().copied()).collect();
        cpu.Unmap()?; Ok(out)
    } }
}

/// One frameless, per-pixel-transparent window: a live blurred backdrop clipped to a rounded shape, with a D2D surface on top.
pub struct Panel {
    pub hwnd: HWND, pub w: f32, pub s: f32,
    root: ContainerVisual, back: SpriteVisual, geo: CompositionRoundedRectangleGeometry, surf: CompositionDrawingSurface,
    _target: DesktopWindowTarget, region: Option<R>,
}
pub const CLASS: PCWSTR = w!("LumenShell");

impl Panel {
    pub fn new(g: &Gfx, x: f32, y: f32, w: f32, h: f32, s: f32, ex: WINDOW_EX_STYLE, title: PCWSTR) -> Result<Panel> { unsafe {
        let (pw, ph) = ((w * s).round() as i32, (h * s).round() as i32);
        let hwnd = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | ex, CLASS, title, WS_POPUP,
            (x * s).round() as i32, (y * s).round() as i32, pw, ph, None, None, Some(GetModuleHandleW(None)?.into()), None)?;
        let on = BOOL(1); let set = |a, v: *const _, n| { let _ = DwmSetWindowAttribute(hwnd, a, v, n); };
        set(DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4);
        set(DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
        set(DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const _ as _, 4);
        set(DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND as *const _ as _, 4);
        let _target = g.comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)?;
        let full = v2(pw as f32, ph as f32);
        let root = g.comp.CreateContainerVisual()?; root.SetSize(full)?;
        let back = g.comp.CreateSpriteVisual()?; back.SetSize(full)?; back.SetBrush(&g.comp.CreateHostBackdropBrush()?)?;
        let geo = g.comp.CreateRoundedRectangleGeometry()?;
        let clip = g.comp.CreateGeometricClip()?; clip.SetGeometry(&geo)?; back.SetClip(&clip)?;
        let surf = g.dev.CreateDrawingSurface(Size { Width: pw as f32, Height: ph as f32 }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
        let front = g.comp.CreateSpriteVisual()?; front.SetSize(full)?;
        let brush = g.comp.CreateSurfaceBrushWithSurface(&surf)?; brush.SetStretch(CompositionStretch::None)?;
        brush.SetHorizontalAlignmentRatio(0.0)?; brush.SetVerticalAlignmentRatio(0.0)?; front.SetBrush(&brush)?;
        root.Children()?.InsertAtTop(&back)?; root.Children()?.InsertAtTop(&front)?;
        _target.SetRoot(&root)?;
        Ok(Panel { hwnd, w, s, root, back, geo, surf, _target, region: None })
    } }
    pub fn glass(&self, r: R, radius: f32) {
        let s = self.s;
        let _ = self.geo.SetOffset(v2(r.x * s, r.y * s)); let _ = self.geo.SetSize(v2(r.w.max(0.0) * s, r.h.max(0.0) * s));
        let _ = self.geo.SetCornerRadius(v2(radius * s, radius * s));
    }
    pub fn no_glass(&self) { let _ = self.back.SetIsVisible(false); }
    /// Whole-window presence for open/close: fades while scaling from `pivot`.
    pub fn presence(&self, t: f32, pivot: (f32, f32)) {
        let k = 0.94 + 0.06 * t;
        let _ = self.root.SetOpacity(t.clamp(0.0, 1.0)); let _ = self.root.SetCenterPoint(Vector3 { x: pivot.0 * self.s, y: pivot.1 * self.s, z: 0.0 });
        let _ = self.root.SetScale(Vector3 { x: k, y: k, z: 1.0 });
    }
    pub fn place(&self, x: f32, y: f32) { unsafe { let _ = SetWindowPos(self.hwnd, None, (x * self.s).round() as i32, (y * self.s).round() as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); } }
    pub fn fade(&self, t: f32) { let _ = self.root.SetOpacity(t.clamp(0.0, 1.0)); }
    /// Only this part of the window takes mouse input; clicks elsewhere reach the apps below.
    pub fn set_region(&mut self, r: R) {
        if self.region == Some(r) { return; }
        self.region = Some(r); let s = self.s;
        unsafe {
            let rgn = CreateRectRgn((r.x * s) as i32, (r.y * s) as i32, ((r.x + r.w) * s).ceil() as i32, ((r.y + r.h) * s).ceil() as i32);
            SetWindowRgn(self.hwnd, Some(rgn), false);
        }
    }
    pub fn show(&self, on: bool) { unsafe {
        if IsWindowVisible(self.hwnd).as_bool() != on { let _ = ShowWindow(self.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }); }
    } }
    pub fn draw(&self, g: &Gfx, f: impl FnOnce(&P)) -> Result<()> { unsafe {
        let i: ICompositionDrawingSurfaceInterop = self.surf.cast()?;
        let mut o = POINT::default();
        let dc: ID2D1DeviceContext = i.BeginDraw(None, &mut o)?;
        dc.SetDpi(96.0, 96.0);
        let base = Matrix3x2 { m11: self.s, m12: 0.0, m21: 0.0, m22: self.s, m31: o.x as f32, m32: o.y as f32 };
        dc.SetTransform(&base); dc.Clear(None);
        dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        f(&P { g, dc }); i.EndDraw()
    } }
}

/// Painter handed to every draw callback.
pub struct P<'a> { pub g: &'a Gfx, pub dc: ID2D1DeviceContext }
impl P<'_> {
    fn brush(&self, c: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> { unsafe { self.dc.CreateSolidColorBrush(&c, None).ok() } }
    pub fn grad(&self, a: (f32, f32), b: (f32, f32), stops: &[(f32, D2D1_COLOR_F)]) -> Option<ID2D1LinearGradientBrush> { unsafe {
        let st: Vec<_> = stops.iter().map(|&(position, color)| D2D1_GRADIENT_STOP { position, color }).collect();
        let c = self.dc.cast::<ID2D1RenderTarget>().ok()?.CreateGradientStopCollection(&st, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
        self.dc.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(a.0, a.1), endPoint: v2(b.0, b.1) }, None, &c).ok()
    } }
    pub fn accent(&self, a: f32) -> D2D1_COLOR_F { hex(self.g.accent.get(), a) }
    pub fn clip(&self, r: R) { unsafe { self.dc.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) } }
    /// Limit drawing to a shape until `PopLayer`.
    pub fn layer(&self, g: &impl Interface) { unsafe {
        let mut l = D2D1_LAYER_PARAMETERS1 { contentBounds: D2D_RECT_F { left: -1e6, top: -1e6, right: 1e6, bottom: 1e6 }, geometricMask: std::mem::ManuallyDrop::new(g.cast().ok()),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, maskTransform: Matrix3x2::identity(), opacity: 1.0, ..Default::default() };
        self.dc.PushLayer(&l, None); std::mem::ManuallyDrop::drop(&mut l.geometricMask);
    } }
    pub fn stroke(&self, g: &impl Interface, w: f32, c: D2D1_COLOR_F) { if let Some(b) = self.brush(c) { self.stroke_with(g, w, &b) } }
    pub fn stroke_with(&self, g: &impl Interface, w: f32, b: &ID2D1Brush) { if let Ok(g) = g.cast::<ID2D1Geometry>() { unsafe { self.dc.DrawGeometry(&g, b, w, &self.g.round) } } }
    pub fn unclip(&self) { unsafe { self.dc.PopAxisAlignedClip() } }
    pub fn rr(&self, r: R, k: f32, c: D2D1_COLOR_F) { if let Some(b) = self.brush(c) { self.rr_with(r, k, &b) } }
    pub fn rr_with(&self, r: R, k: f32, b: &ID2D1Brush) { unsafe { self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: k, radiusY: k }, b) } }
    pub fn line_rr(&self, r: R, k: f32, w: f32, c: D2D1_COLOR_F) { if let Some(b) = self.brush(c) { self.line_rr_with(r, k, w, &b) } }
    fn line_rr_with(&self, r: R, k: f32, w: f32, b: &ID2D1Brush) { unsafe { self.dc.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: k, radiusY: k }, b, w, None) } }
    pub fn dot(&self, x: f32, y: f32, r: f32, c: D2D1_COLOR_F) { if let Some(b) = self.brush(c) { unsafe { self.dc.FillEllipse(&D2D1_ELLIPSE { point: v2(x, y), radiusX: r, radiusY: r }, &b) } } }
    pub fn text(&self, s: &str, r: R, size: f32, weight: i32, al: Al, c: D2D1_COLOR_F) { self.put(false, s, r, size, weight, al, c) }
    pub fn glyph(&self, ch: u32, r: R, size: f32, c: D2D1_COLOR_F) { self.put(true, &char::from_u32(ch).unwrap_or(' ').to_string(), r, size, 400, Al::C, c) }
    fn put(&self, icon: bool, s: &str, r: R, size: f32, weight: i32, al: Al, c: D2D1_COLOR_F) {
        let (Some(b), Some(f)) = (self.brush(c), self.g.fmt(icon, size, weight, al)) else { return };
        let t: Vec<u16> = s.encode_utf16().collect();
        unsafe { self.dc.DrawText(&t, &f, &r.d2d(), &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL) }
    }
    pub fn image(&self, b: &Bmp, r: R, a: f32) { unsafe { self.dc.DrawBitmap(b, Some(&r.d2d()), a, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) } }
    /// Image cropped to fill a rounded rectangle.
    pub fn image_rr(&self, b: &Bmp, r: R, k: f32) { unsafe {
        let z = b.GetSize(); let q = (r.w / z.width).max(r.h / z.height);
        let m = Matrix3x2 { m11: q, m12: 0.0, m21: 0.0, m22: q, m31: r.x + (r.w - z.width * q) / 2.0, m32: r.y + (r.h - z.height * q) / 2.0 };
        if let Ok(br) = self.dc.CreateBitmapBrush(b, Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 { interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, ..Default::default() }), None) {
            br.SetTransform(&m); self.rr_with(r, k, &br);
        }
    } }
    pub fn ring(&self, x: f32, y: f32, r: f32, w: f32, t: f32, c: D2D1_COLOR_F) { unsafe {
        let Some(b) = self.brush(D2D1_COLOR_F { a: c.a * 0.22, ..c }) else { return };
        self.dc.DrawEllipse(&D2D1_ELLIPSE { point: v2(x, y), radiusX: r, radiusY: r }, &b, w, None);
        let t = t.clamp(0.012, 0.9995); let a = t * std::f32::consts::TAU;
        let Ok(p) = self.g.factory.CreatePathGeometry() else { return };
        let Ok(k) = p.Open() else { return };
        k.BeginFigure(v2(x, y - r), D2D1_FIGURE_BEGIN_HOLLOW);
        k.AddArc(&D2D1_ARC_SEGMENT { point: v2(x + r * a.sin(), y - r * a.cos()), size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: if t > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL } });
        k.EndFigure(D2D1_FIGURE_END_OPEN); let _ = k.Close();
        if let Some(b) = self.brush(c) { self.dc.DrawGeometry(&p, &b, w, &self.g.round) }
    } }
    /// The Lumen glass look over the live blur: soft shadow, tint, gloss, and a rim that catches light at two corners.
    pub fn glass(&self, r: R, k: f32, dark: f32) {
        for i in 0..16 {
            let f = i as f32; let a = 0.055 * (1.0 - f / 16.0).powi(2);
            let q = r.inset(-0.5 - f); self.line_rr(R { y: q.y + f * 0.30, ..q }, k + 0.5 + f, 1.4, black(a));
        }
        self.rr(r, k, hex(0x0C1220, (dark * self.g.tint.get()).min(0.95)));
        if let Some(b) = self.grad((r.x, r.y), (r.x, r.y + r.h), &[(0.0, white(0.20)), (0.42, white(0.07)), (0.43, white(0.05)), (1.0, white(0.12))]) { self.rr_with(r, k, &b); }
        if let Some(b) = self.grad((r.x, r.y), (r.x + r.w.min(r.h * 4.0), r.y + r.h), &[(0.0, white(0.72)), (0.35, white(0.24)), (0.7, white(0.14)), (1.0, white(0.42))]) { self.line_rr_with(r.inset(0.5), k - 0.5, 1.0, &b); }
        self.line_rr(r.inset(1.5), k - 1.5, 1.0, white(0.05));
    }
}
