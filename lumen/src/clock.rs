//! The wallpaper clock: tall glass numerals standing behind the skyline.
use crate::{gfx::*, sky::Sky, sys};
use windows::{Win32::Graphics::{Direct2D::{Common::*, *}, DirectWrite::*}, core::*};
use windows_numerics::Matrix3x2;

const SIZE: f32 = 214.0; const TALL: f32 = 1.32; const CAP: f32 = 0.712; const GAP: f32 = 56.0; const ROUND: f32 = 13.0;
/// Distance from the top of the date line to the top of the numerals, and the numerals' height.
const HEAD: f32 = 50.0; const DIGITS: f32 = SIZE * CAP * TALL + ROUND;
const TOP: f32 = 72.0;

pub struct Face<'a> { pub screen: (f32, f32), pub origin: (f32, f32), pub width: f32, pub time: &'a str, pub blur: Option<&'a Bmp>, pub sky: Option<&'a Sky>, pub top: Option<f32>, pub solid: bool }

fn cover(img: (f32, f32), screen: (f32, f32)) -> (f32, f32, f32) { let q = (screen.0 / img.0).max(screen.1 / img.1); (q, (screen.0 - img.0 * q) / 2.0, (screen.1 - img.1 * q) / 2.0) }
fn cut(g: &Gfx, s: &str) -> Option<(ID2D1PathGeometry, f32)> { g.outline(s, w!("Bahnschrift"), SIZE, 480, DWRITE_FONT_STRETCH_SEMI_CONDENSED, 15.0) }

/// Where the date line starts so the ridge hides the foot of the numerals but the time stays readable.
/// None: this wallpaper has no skyline that works, so the clock stays in front.
pub fn place(g: &Gfx, sky: &Sky, screen: (f32, f32)) -> Option<f32> {
    let (_, w) = cut(g, "00")?; let (q, ox, oy) = cover((sky.w, sky.h), screen); let x0 = (screen.0 - 2.0 * w - GAP) / 2.0;
    let hidden = |x: f32, top: f32| -> f32 { // share of one numeral behind the ridge
        let foot = top + HEAD + DIGITS; let n = 24;
        (0..n).map(|i| { let c = ((x + w / 2.0 * i as f32 / n as f32 - ox) / q).clamp(0.0, sky.w - 1.0); ((foot - (sky.y[c as usize] * q + oy)) / DIGITS).clamp(0.0, 1.0) }).sum::<f32>() / n as f32
    };
    let mut best: Option<(f32, f32)> = None; let mut top = 44.0;
    while top <= screen.1 * 0.30 {
        let v = [x0, x0 + w / 2.0, x0 + w + GAP, x0 + 1.5 * w + GAP].map(|x| hidden(x, top)); let mean = v.iter().sum::<f32>() / 4.0;
        let score = (mean - 0.20).abs() * 200.0 + (top - TOP).abs() * 0.05;
        if v.iter().all(|v| *v <= 0.45) && best.is_none_or(|b| score < b.0) { best = Some((score, top)); }
        top += 2.0;
    }
    best.map(|b| b.1)
}

pub fn draw(p: &P, f: &Face) { let _ = paint(p, f); }
fn paint(p: &P, f: &Face) -> Result<()> { unsafe {
    let (fac, dc) = (&p.g.factory, &p.dc); let top = f.top.unwrap_or(TOP) - f.origin.1; let sky = f.sky.filter(|_| f.top.is_some());
    if let Some(s) = sky { // everything below stays behind the ridge
        let (q, ox, oy) = cover((s.w, s.h), f.screen); let path = fac.CreatePathGeometry()?; let k = path.Open()?;
        k.BeginFigure(v2(-20.0, -20.0), D2D1_FIGURE_BEGIN_FILLED);
        for (i, y) in s.y.iter().enumerate() { let x = (i as f32 + 0.5) * q + ox - f.origin.0; if x > -20.0 && x < f.width + 20.0 { k.AddLine(v2(x, (y + 0.5) * q + oy - f.origin.1)); } }
        k.AddLine(v2(f.width + 20.0, -20.0)); k.EndFigure(D2D1_FIGURE_END_CLOSED); k.Close()?;
        p.layer(&path);
    }
    let date = sys::date(w!("dddd, d MMMM"));
    p.text(&date, R::new(0.0, top + 1.5, f.width, 34.0), 23.0, 600, Al::C, black(0.18)); p.text(&date, R::new(0.0, top, f.width, 34.0), 23.0, 600, Al::C, white(0.94));
    let r = numerals(p, f, top); if sky.is_some() { dc.PopLayer(); } r
} }
fn numerals(p: &P, f: &Face, top: f32) -> Result<()> { unsafe {
    let (fac, dc) = (&p.g.factory, &p.dc);
    let (hh, mm) = f.time.split_once([':', '.']).unwrap_or((f.time, ""));
    let (Some((h, hw)), Some((m, mw))) = (cut(p.g, hh), cut(p.g, mm)) else { return Ok(()) };
    let tw = hw + GAP + mw; let x = (f.width - tw) / 2.0; let t0 = top + HEAD; let foot = t0 + DIGITS - ROUND / 2.0;
    let glyphs = |g: &ID2D1PathGeometry, x: f32| p.g.soften(g, &Matrix3x2 { m11: 1.0, m12: 0.0, m21: 0.0, m22: TALL, m31: x, m32: foot }, ROUND);
    let dot = |k: f32| fac.CreateEllipseGeometry(&D2D1_ELLIPSE { point: v2(x + hw + GAP / 2.0, t0 + DIGITS * k), radiusX: 14.0, radiusY: 14.0 });
    let t = fac.CreateGeometryGroup(D2D1_FILL_MODE_WINDING, &[Some(glyphs(&h, x)?.cast()?), Some(glyphs(&m, x + hw + GAP)?.cast()?), Some(dot(0.34)?.cast()?), Some(dot(0.66)?.cast()?)])?;
    // soft shadow lifts the glass off the sky
    for i in 1..=7 { let i = i as f32; let s = fac.CreateTransformedGeometry(&t, &Matrix3x2::translation(0.0, 2.0 + i))?; p.stroke(&s, i * 2.6, black(0.022)); }
    if f.solid { if let Some(b) = p.grad((0.0, t0), (0.0, t0 + DIGITS), &[(0.0, white(0.97)), (1.0, white(0.84))]) { dc.FillGeometry(&t, &b, None); } return Ok(()); }
    p.layer(&t);
    let wall = |zoom: f32, dy: f32, a: f32| -> Option<ID2D1BitmapBrush1> { // the wallpaper seen through the glass, bent by zoom and shift
        let b = f.blur?; let z = b.GetSize(); let (q, ox, oy) = cover((z.width, z.height), f.screen); let (cx, cy) = (f.width / 2.0, t0 + DIGITS / 2.0);
        let br = dc.CreateBitmapBrush(b, Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 { interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR, ..Default::default() }), None).ok()?;
        br.SetTransform(&Matrix3x2 { m11: q * zoom, m12: 0.0, m21: 0.0, m22: q * zoom, m31: (ox - f.origin.0 - cx) * zoom + cx, m32: (oy - f.origin.1 - cy) * zoom + cy + dy }); br.SetOpacity(a); Some(br)
    };
    if let Some(b) = wall(1.06, -8.0, 1.0) { dc.FillGeometry(&t, &b, None); }
    if let Some(b) = p.grad((0.0, t0), (0.0, t0 + DIGITS), &[(0.0, white(0.40)), (0.5, white(0.20)), (1.0, white(0.30))]) { dc.FillGeometry(&t, &b, None); }
    // thick edge: strongly bent light, then a bright inner glow that fades towards the middle
    if let Some(b) = wall(1.35, 60.0, 0.16) { for w in [20.0, 16.0, 12.0, 8.0] { p.stroke_with(&t, w, &b); } }
    for i in 1..=12 { p.stroke(&t, i as f32 * 1.7, white(0.026)); }
    if let Some(b) = p.grad((x, t0), (x + tw * 0.35, t0 + DIGITS), &[(0.0, white(1.0)), (0.4, white(0.50)), (0.65, white(0.30)), (1.0, white(0.85))]) { p.stroke_with(&t, 3.0, &b); }
    dc.PopLayer(); Ok(())
} }

/// `--clock-preview <wallpaper> <out.bgra> <w> <h> <scale> [HH:MM]`: render wallpaper and clock to raw pixels, away from the desktop.
pub fn preview(a: &[String]) -> Option<()> {
    let (pw, ph, s): (u32, u32, f32) = (a.get(2)?.parse().ok()?, a.get(3)?.parse().ok()?, a.get(4)?.parse().ok()?);
    let g = Gfx::new().ok()?; let file: &std::path::Path = a[0].as_ref(); let screen = (pw as f32 / s, ph as f32 / s);
    let t = std::time::Instant::now(); let (blur, sky) = backdrop(file, screen); let blur = blur.and_then(|p| g.bitmap(&p.px, p.w, p.h)); let took = t.elapsed();
    let top = sky.as_ref().and_then(|s| place(&g, s, screen));
    crate::log(&format!("preview {}: skyline={} top={top:?} in {took:?}", a[0], sky.is_some()));
    let full = crate::apps::image(file, pw, ph).and_then(|p| g.bitmap(&p.px, p.w, p.h))?; let time = a.get(5).cloned().unwrap_or_else(sys::time);
    let px = g.offscreen(pw, ph, s, |p| { p.image_rr(&full, R::new(0.0, 0.0, screen.0, screen.1), 0.0); draw(p, &Face { screen, origin: (0.0, 0.0), width: screen.0, time: &time, blur: blur.as_ref(), sky: sky.as_ref(), top, solid: false });
        if let (Some(s), true) = (&sky, std::env::var_os("LUMEN_LINE").is_some()) { let (q, ox, oy) = cover((s.w, s.h), screen); for (i, y) in s.y.iter().enumerate() { p.dot((i as f32 + 0.5) * q + ox, (y + 0.5) * q + oy, 0.9, hex(0xFF2020, 1.0)); } } }).ok()?;
    std::fs::write(&a[1], px).ok()
}
/// Softened wallpaper for the glass, and its skyline.
pub fn backdrop(file: &std::path::Path, screen: (f32, f32)) -> (Option<crate::apps::Pixels>, Option<Sky>) {
    let (w, h) = (screen.0 as u32, screen.1 as u32);
    (crate::apps::image(file, w / 2, h / 2).map(|mut p| { crate::apps::blur(&mut p, 3); p }), crate::apps::image(file, w, h).and_then(crate::sky::find))
}
