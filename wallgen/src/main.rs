//! Renders Lumen's original wallpapers. usage: wallgen <outdir> <width> <height> [name...]
use std::{f32::consts::PI, fs::File, io::BufWriter, ops::*};

#[derive(Clone, Copy)]
struct V(f32, f32, f32);
impl Add for V { type Output = V; fn add(self, o: V) -> V { V(self.0 + o.0, self.1 + o.1, self.2 + o.2) } }
impl Sub for V { type Output = V; fn sub(self, o: V) -> V { V(self.0 - o.0, self.1 - o.1, self.2 - o.2) } }
impl Mul<f32> for V { type Output = V; fn mul(self, k: f32) -> V { V(self.0 * k, self.1 * k, self.2 * k) } }
impl Mul<V> for V { type Output = V; fn mul(self, o: V) -> V { V(self.0 * o.0, self.1 * o.1, self.2 * o.2) } }
impl V {
    fn dot(self, o: V) -> f32 { self.0 * o.0 + self.1 * o.1 + self.2 * o.2 }
    fn norm(self) -> V { self * (1.0 / self.dot(self).sqrt().max(1e-9)) }
    fn cross(self, o: V) -> V { V(self.1 * o.2 - self.2 * o.1, self.2 * o.0 - self.0 * o.2, self.0 * o.1 - self.1 * o.0) }
}
fn mix(a: V, b: V, t: f32) -> V { a * (1.0 - t) + b * t }
fn lerp(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }
fn sm(a: f32, b: f32, x: f32) -> f32 { let t = ((x - a) / (b - a)).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }
fn hex(h: u32) -> V { // sRGB hex -> linear
    let f = |s: u32| (((h >> s) & 255) as f32 / 255.0).powf(2.2);
    V(f(16), f(8), f(0))
}
fn hash(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15; h = h.wrapping_mul(0x2C1B_3C6D); h ^= h >> 12; h = h.wrapping_mul(0x297A_2D39); h ^= h >> 15;
    h as f32 / u32::MAX as f32
}
fn noise(x: f32, y: f32) -> f32 {
    let (ix, iy) = (x.floor(), y.floor());
    let (fx, fy) = (x - ix, y - iy);
    let q = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v, i, j) = (q(fx), q(fy), ix as i32, iy as i32);
    lerp(lerp(hash(i, j), hash(i + 1, j), u), lerp(hash(i, j + 1), hash(i + 1, j + 1), u), v)
}
fn fbm(mut x: f32, mut y: f32, o: i32) -> f32 {
    let (mut s, mut a) = (0.0, 0.5);
    for _ in 0..o { s += a * noise(x, y); (x, y) = (1.6 * x + 1.2 * y + 7.3, -1.2 * x + 1.6 * y + 3.1); a *= 0.5; }
    s
}
fn ridged(mut x: f32, mut y: f32, o: i32) -> f32 {
    let (mut s, mut a, mut w) = (0.0, 0.5, 1.0);
    for _ in 0..o {
        let n = 1.0 - (noise(x, y) * 2.0 - 1.0).abs(); let n = n * n * w;
        s += a * n; w = (n * 1.6).clamp(0.0, 1.0);
        (x, y) = (1.6 * x + 1.2 * y + 5.1, -1.2 * x + 1.6 * y + 9.7); a *= 0.5;
    }
    s
}

// ------------------------------------------------------------------ landscapes
#[derive(Clone, Copy, PartialEq)]
enum Scene { Dune, Coast }
struct Land { s: Scene, sun: V, top: V, mid: V, hor: V, glow: V }

impl Land {
    fn dune(x: f32, z: f32) -> f32 {
        let warp = fbm(x * 0.055, z * 0.075, 3) * 7.0;
        let p = (z * 0.20 + x * 0.055 + warp * 0.55).rem_euclid(1.0);
        let c = 0.74; // long windward slope, short slip face, soft-ish crest
        let r = if p < c { let t = p / c; t * t * (1.9 - 0.9 * t) } else { let t = (p - c) / (1.0 - c); 1.0 - t * t * (3.0 - 2.0 * t) };
        let amp = 0.35 + 1.5 * noise(x * 0.06 + 3.0, z * 0.05);
        r * amp + fbm(x * 0.03 + 9.0, z * 0.03, 2) * 2.0
    }
    fn h(&self, x: f32, z: f32, o: i32) -> f32 {
        match self.s {
            Scene::Dune => {
                let near = if z < 60.0 { Self::dune(x, z) } else { 1.0 };
                let m = sm(34.0, 78.0, z);
                if m <= 0.0 { return near; }
                let k = ridged(x * 0.021 + 4.2, z * 0.024, o) * 15.0 + fbm(x * 0.012, z * 0.01, 2) * 5.0 - 5.0;
                lerp(near, k, m)
            }
            Scene::Coast => {
                // shoreline runs away from the viewer; cliffs on the right, stacks at sea on the left
                let shore = x - 1.0 + (z * 0.055).sin() * 2.6 - z * 0.05 + fbm(z * 0.13, 1.7, 3) * 2.2;
                let beach = shore * 0.055 - 0.05;
                let c = sm(9.0, 24.0, shore + fbm(x * 0.09, z * 0.09, 3) * 9.0 - 3.0) * sm(16.0, 46.0, z);
                let cliff = c * (7.0 + ridged(x * 0.045, z * 0.045, o) * 11.0);
                let mut st = 0.0f32;
                for (sx, sz, r, hh) in [(-25.0, 96.0, 3.1, 11.0), (-31.0, 101.0, 2.2, 7.5), (-20.0, 104.0, 1.6, 5.5)] {
                    let d = ((x - sx).powi(2) + ((z - sz) * 0.8).powi(2)).sqrt() / r + fbm(x * 0.6, z * 0.6, 3) * 0.7 - 0.35;
                    st = st.max((1.0 - d).max(0.0).powf(0.62) * hh);
                }
                beach.max(-0.6) + cliff + st
            }
        }
    }
    fn sky(&self, d: V) -> V {
        let y = d.1.max(0.0);
        let mut c = mix(self.hor, self.mid, sm(0.0, 0.17, y));
        c = mix(c, self.top, sm(0.10, 0.62, y));
        let s = d.dot(self.sun).max(0.0);
        c = c + self.glow * (s.powf(5.0) * 0.30 + s.powf(40.0) * 0.45) * (1.0 - sm(0.0, 0.6, y) * 0.7);
        if y > 0.0 { // thin wind-drawn cirrus
            let (u, v) = (d.0 / (y + 0.12), d.2 / (y + 0.12));
            let n = fbm(u * 0.55 + v * 0.12 + 2.0, v * 1.5 - u * 0.35, 6);
            let a = sm(0.47, 0.80, n) * sm(0.03, 0.22, y) * 0.55;
            c = mix(c, mix(self.glow, V(1.0, 0.96, 0.95), 0.62) * 0.95, a);
        }
        c
    }
    fn march(&self, o: V, d: V, max: f32) -> Option<f32> {
        let (mut t, mut last) = (0.12, 0.0);
        while t < max {
            let p = o + d * t;
            if p.1 > 26.0 && d.1 > 0.0 { return None; }
            let g = p.1 - self.h(p.0, p.2, 5);
            if g < 0.0006 * t {
                let (mut a, mut b) = (last, t);
                for _ in 0..8 { let m = (a + b) * 0.5; let q = o + d * m; if q.1 < self.h(q.0, q.2, 5) { b = m } else { a = m } }
                return Some((a + b) * 0.5);
            }
            last = t;
            t += (g * 0.33).clamp(0.008 + t * 0.0016, 1.3);
        }
        None
    }
    fn shadow(&self, p: V) -> f32 {
        let (mut r, mut t) = (1.0f32, 0.06);
        for _ in 0..46 {
            let q = p + self.sun * t; let g = q.1 - self.h(q.0, q.2, 4);
            r = r.min(0.5 + 9.0 * g / t); if r <= 0.0 { return 0.0; }
            t += (g * 0.6).clamp(0.05 + t * 0.03, 3.0); if t > 60.0 { break; }
        }
        r.clamp(0.0, 1.0)
    }
    fn terrain(&self, o: V, d: V, t: f32) -> V {
        let p = o + d * t; let e = 0.0014 * t + 0.003;
        let f = |x, z| self.h(x, z, 8);
        let mut n = V(f(p.0 - e, p.2) - f(p.0 + e, p.2), 2.0 * e, f(p.0, p.2 - e) - f(p.0, p.2 + e)).norm();
        let flat = n.1;
        let alb = match self.s {
            Scene::Dune => {
                let rock = sm(40.0, 66.0, p.2);
                if rock < 0.9 { // wind ripples, fading before they can alias
                    let w = fbm(p.0 * 0.5, p.2 * 0.5, 3) * 5.0;
                    let a = 0.24 * (1.0 - sm(5.0, 24.0, t)) * sm(0.72, 0.95, flat);
                    let ph = p.2 * 21.0 + p.0 * 6.0 + w * 4.2;
                    n = (n + V(0.3, 0.0, 1.0) * (ph.cos() * a + (ph * 2.0 + 1.0).sin() * a * 0.25)).norm();
                }
                let sand = mix(hex(0xE0925A), hex(0xF2B57E), fbm(p.0 * 0.22, p.2 * 0.22, 3));
                let stone = mix(hex(0x6E3A28), hex(0xB4683E), fbm(p.0 * 0.12, p.1 * 0.8 + p.2 * 0.05, 5));
                mix(sand, stone, rock)
            }
            Scene::Coast => {
                let sand = mix(hex(0x2B2D38), hex(0x4A4752), fbm(p.0 * 1.3, p.2 * 0.5, 5));
                let grass = mix(hex(0x5A5A34), hex(0x8A6E3C), fbm(p.0 * 0.4, p.2 * 0.4, 4));
                let rock = mix(hex(0x33303A), hex(0x6B5A52), fbm(p.0 * 0.2, p.1 * 1.1, 5));
                mix(sand, mix(rock, grass, sm(0.55, 0.8, flat)), sm(0.9, 2.2, p.1))
            }
        };
        let sh = self.shadow(p + n * 0.03);
        let dif = n.dot(self.sun).max(0.0) * sh;
        let amb = 0.5 + 0.5 * n.1;
        let bounce = (n.dot(V(-self.sun.0, 0.0, -self.sun.2).norm())).max(0.0);
        let sunc = mix(self.glow, V(1.0, 0.9, 0.78), 0.45);
        let mut c = alb * (sunc * (dif * 3.1) + mix(self.mid, self.top, 0.45) * (amb * 0.75) + self.hor * (bounce * 0.22));
        if self.s == Scene::Coast && p.1 < 0.9 { // wet black sand mirrors the sky
            let wet = 1.0 - sm(0.02, 0.42, p.1);
            let r = V(d.0, (-d.1).abs(), d.2).norm();
            let fr = 0.05 + 0.95 * (1.0 - d.dot(n).abs()).clamp(0.0, 1.0).powf(4.0);
            c = mix(c, self.sky(V(r.0, r.1 + 0.02, r.2).norm()), fr * wet * 0.85);
        }
        self.fog(c, d, t)
    }
    fn fog(&self, c: V, d: V, t: f32) -> V {
        let k = if self.s == Scene::Dune { 0.0062 } else { 0.0052 };
        let f = 1.0 - (-(t * k).powf(1.5)).exp();
        let h = self.sky(V(d.0, 0.015, d.2).norm());
        mix(c, h, f * 0.93)
    }
    fn water(&self, o: V, d: V, t: f32) -> V {
        let p = o + d * t;
        let depth = -self.h(p.0, p.2, 3);
        let fade = 1.0 / (1.0 + t * 0.045);
        let w = |x: f32, z: f32| {
            let s = fbm(x * 0.25, z * 0.25, 2) * 4.0;
            ((x * 0.85 + z * 0.16) * 1.15 + s).sin() * 0.16 + fbm(x * 1.4, z * 2.6, 4) * 0.42 + fbm(x * 5.0, z * 9.0, 3) * 0.07
        };
        let e = 0.02 + t * 0.002; let w0 = w(p.0, p.2);
        let n = V((w0 - w(p.0 + e, p.2)) / e * fade * 0.55, 1.0, (w0 - w(p.0, p.2 + e)) / e * fade * 0.55).norm();
        let mut r = d - n * (2.0 * d.dot(n)); r.1 = r.1.abs() + 0.01; let r = r.norm();
        let fr = 0.03 + 0.97 * (1.0 - (-d.dot(n)).max(0.0)).powf(5.0);
        let deep = mix(hex(0x10304F), hex(0x2C6C87), (-depth * 3.5).exp().clamp(0.0, 1.0));
        let mut c = mix(deep * 0.9, self.sky(r), fr.clamp(0.0, 1.0));
        c = c + self.glow * (r.dot(self.sun).max(0.0).powf(220.0) * 2.4);
        // foam: broken bands that follow the shoreline
        let lace = fbm(p.0 * 2.3, p.2 * 1.5, 6);
        let mut f = (1.0 - sm(0.0, 0.055, depth)) * sm(0.30, 0.50, lace + 0.12);
        for (at, wd, g) in [(0.14, 0.028, 0.95), (0.29, 0.03, 0.8), (0.47, 0.035, 0.6)] {
            let q = depth - at - (noise(p.2 * 0.16, at * 40.0) - 0.5) * 0.10;
            let front = if q > 0.0 { (-(q / (wd * 0.35)).powi(2)).exp() } else { (q / (wd * 2.6)).exp() };
            f = f.max(front * g * sm(0.36, 0.60, lace + front * 0.22));
        }
        c = mix(c, mix(self.mid, V(1.0, 0.97, 0.95), 0.6) * 0.92, f.clamp(0.0, 1.0) * 0.9);
        self.fog(c, d, t)
    }
    fn px(&self, u: f32, v: f32) -> V {
        let (o, look, fov) = match self.s {
            Scene::Dune => (V(0.0, Self::dune(0.0, 0.0).max(2.2) + 2.7, 0.0), V(0.10, -0.045, 1.0), 0.62),
            Scene::Coast => (V(0.0, 2.7, 0.0), V(-0.02, -0.035, 1.0), 0.60),
        };
        let f = look.norm(); let r = V(0.0, 1.0, 0.0).cross(f).norm(); let up = f.cross(r);
        let d = (f + r * (u * fov) + up * (v * fov)).norm();
        let th = self.march(o, d, 210.0);
        if self.s == Scene::Coast && d.1 < -0.0005 {
            let tw = -o.1 / d.1;
            // decide by depth at the water plane, so the shoreline is exact instead of march-step jagged
            let q = o + d * tw; let depth = -self.h(q.0, q.2, 5);
            let blocked = th.is_some_and(|t| t < tw && (o + d * t).1 > 0.35);
            if depth > 0.0 && !blocked { return self.water(o, d, tw); }
        }
        match th { Some(t) => self.terrain(o, d, t), None => self.sky(d) }
    }
}

// ------------------------------------------------------------------ glossy folded ribbons
struct Silk { bg: [V; 2], cols: &'static [(u32, u32)], seed: f32, tilt: f32, gloss: f32 }
impl Silk {
    fn px(&self, u: f32, v: f32) -> V {
        let (s, c) = self.tilt.sin_cos();
        let (x, y) = (u * c + v * s, -u * s + v * c);
        let mut col = mix(self.bg[1], self.bg[0], sm(-0.9, 0.9, v + 0.18 * (u * 1.2).sin()));
        let n = self.cols.len();
        for (i, &(a, b)) in self.cols.iter().enumerate() {
            let k = i as f32; let t = k / (n as f32 - 1.0); let q = self.seed + k * 1.37;
            let edge = lerp(0.62, -0.80, t) + (0.30 - 0.08 * t) * (x * (0.95 + 0.10 * (q * 2.1).sin()) + q * 0.62).sin()
                + 0.095 * (x * 2.1 - q * 1.1).sin() + 0.02 * (x * 4.3 + q * 3.0).sin();
            let slope = (0.30 - 0.08 * t) * (x * 0.95 + q * 0.62).cos();
            let d = (edge - y) / (1.0 + slope * slope).sqrt(); // >0 is inside the sheet
            if d < 0.0 { col = col * (1.0 - 0.50 * (d * 9.0).exp() * sm(0.0, 0.12, t + 0.12)); continue; } // shadow it casts
            let depth = (d * 1.55).clamp(0.0, 1.0);
            let sheen = 0.5 + 0.5 * (x * 1.55 + d * 3.4 + q * 1.9).sin();
            let mut m = mix(hex(a), hex(b), (depth * 0.72 + sheen * 0.34).clamp(0.0, 1.0));
            m = m * (0.80 + 0.42 * sheen);
            let spec = (-((d - 0.105 - 0.05 * (x * 1.3 + q).sin()) / 0.055).powi(2)).exp() * sheen.powf(1.5);
            m = m + mix(hex(a), V(1.0, 1.0, 1.0), 0.55) * (spec * 0.34 * self.gloss);
            m = m + V(1.0, 1.0, 1.0) * ((-d * 210.0).exp() * (0.16 + 0.55 * sheen) * self.gloss);       // crisp lit rim
            m = m + mix(hex(a), V(1.0, 1.0, 1.0), 0.3) * ((-d * 26.0).exp() * 0.20 * self.gloss);          // light bleeding into the glass
            let alpha = sm(0.0, 0.0022, d) * lerp(0.86, 0.97, t);
            col = mix(col, m, alpha);
        }
        col
    }
}

// ------------------------------------------------------------------ misty ridgelines
fn ridges(u: f32, v: f32) -> V {
    let sky = |v: f32| mix(mix(hex(0xFFD9B8), hex(0xF3A6A0), sm(-0.05, 0.22, v)), hex(0x4B5E9E), sm(0.12, 0.72, v));
    let mut c = sky(v);
    let (sx, sy) = (u - 0.46, v - 0.30); let r = (sx * sx + sy * sy).sqrt();
    c = c + hex(0xFFB07A) * ((-r * 3.6).exp() * 0.42);
    c = mix(c, V(1.0, 0.95, 0.84), 1.0 - sm(0.058, 0.0605, r));
    for i in 0..8 {
        let t = i as f32 / 7.0; let f = 0.8 + 0.5 * t; let k = i as f32;
        let big = fbm(u * f * 1.1 + 31.7 * k + 4.0, k * 5.3, 2) - 0.37;                      // broad massif
        let rock = ridged(u * f * 1.9 + 13.7 * k + 2.0, k * 3.3, 7) - 0.40;                  // crags
        let base = lerp(0.10, -0.66, t.powf(0.92)) + big * lerp(0.62, 0.50, t);
        let e = base + rock * lerp(0.20, 0.17, t);
        let d = e - v; if d < 0.0 { continue; }
        let col = mix(hex(0xC98FA6), hex(0x10142A), t.powf(0.70));
        let mist = mix(hex(0xFFC9AE), hex(0x5A5688), t.powf(0.8));
        let m = mix(col, mist, sm(-0.02, 0.30, base - v) * (0.80 - 0.42 * t));
        c = mix(c, m, sm(0.0, 0.0016, d));
    }
    c
}

fn tone(c: V) -> V { // filmic curve with gentle shoulder
    let f = |x: f32| { let x = x.max(0.0); ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0) };
    V(f(c.0), f(c.1), f(c.2))
}

fn render(out: &str, name: &str, w: usize, h: usize, film: bool, f: &(dyn Fn(f32, f32) -> V + Sync)) {
    let t0 = std::time::Instant::now();
    let mut buf = vec![0u8; w * h * 3];
    let next = std::sync::Mutex::new(buf.chunks_mut(w * 3).enumerate());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(2).max(1));
    std::thread::scope(|s| for _ in 0..threads { s.spawn(|| loop {
        let Some((y, row)) = next.lock().unwrap().next() else { break };
        for x in 0..w {
            let (u, v) = ((2.0 * x as f32 + 1.0 - w as f32) / h as f32, 1.0 - (2.0 * y as f32 + 1.0) / h as f32);
            let mut c = f(u, v);
            let vig = 1.0 - 0.10 * (u * u * 0.32 + v * v * 0.5);
            c = c * vig; if film { c = tone(c * 0.82); }
            for (k, ch) in [c.0, c.1, c.2].into_iter().enumerate() { // dither to kill banding
                let n = hash(x as i32 + k as i32 * 7919, y as i32) + hash(x as i32, y as i32 + k as i32 * 104729) - 1.0;
                row[x * 3 + k] = (ch.max(0.0).powf(1.0 / 2.2) * 255.0 + n * 0.9 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }); });
    let mut e = png::Encoder::new(BufWriter::new(File::create(format!("{out}/{name}.png")).unwrap()), w as u32, h as u32);
    e.set_color(png::ColorType::Rgb); e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(&buf).unwrap();
    println!("{name}: {:.1}s", t0.elapsed().as_secs_f32());
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (out, w, h) = (&a[1], a[2].parse().unwrap(), a[3].parse().unwrap());
    std::fs::create_dir_all(out).unwrap();
    let want = |n: &str| a.len() < 5 || a[4..].iter().any(|x| x == n);
    let dune = Land { s: Scene::Dune, sun: V(-0.86, 0.19, 0.30).norm(), top: hex(0x2560BC), mid: hex(0x86AEE0), hor: hex(0xFFC890), glow: hex(0xFF9A50) };
    let coast = Land { s: Scene::Coast, sun: V(-0.42, 0.085, 0.90).norm(), top: hex(0x1F3F9A), mid: hex(0x6E86CE), hor: hex(0xFFB07A), glow: hex(0xFF8A48) };
    let tide = Silk { bg: [hex(0xBFE6FF), hex(0x3D8BE8)], seed: 0.4, tilt: 0.36, gloss: 1.0, cols: &[
        (0xE6F8FF, 0x7CC8FA), (0x9FE3FF, 0x3AA0F2), (0x63C7FF, 0x1C74E0), (0x3FA2FA, 0x1550BE), (0x2B7BEA, 0x0D3A96), (0x1C58C4, 0x08256A)] };
    let bloom = Silk { bg: [hex(0xFFD9C2), hex(0xF08BA4)], seed: 2.6, tilt: -0.42, gloss: 1.0, cols: &[
        (0xFFE9D6, 0xFFB199), (0xFFC1A1, 0xF9758A), (0xFF8E92, 0xDB4A8E), (0xE7669F, 0x9A3AA6), (0xB054BE, 0x5A2E9C), (0x7446BE, 0x2A1E66)] };
    let night = Silk { bg: [hex(0x10131F), hex(0x05060B)], seed: 4.3, tilt: 0.30, gloss: 0.62, cols: &[
        (0x39415E, 0x121624), (0x4A3F78, 0x15132A), (0x2F5C8E, 0x0D1A30), (0x5A3A74, 0x140F22), (0x263A5E, 0x090D18), (0x1C2438, 0x05070D)] };
    if want("Dune") { render(out, "Dune", w, h, true, &|u, v| dune.px(u, v)); }
    if want("Coast") { render(out, "Coast", w, h, true, &|u, v| coast.px(u, v)); }
    if want("Tide") { render(out, "Tide", w, h, false, &|u, v| tide.px(u, v)); }
    if want("Bloom") { render(out, "Bloom", w, h, false, &|u, v| bloom.px(u, v)); }
    if want("Night") { render(out, "Night", w, h, false, &|u, v| night.px(u, v)); }
    if want("Ridge") { render(out, "Ridge", w, h, false, &|u, v| ridges(u, v)); }
    let _ = PI;
}
