//! Finds where the sky ends in a wallpaper, so the clock can stand behind the mountains.
use crate::apps::{self, Pixels};

/// Height of the skyline for every pixel column of an image `w` x `h`.
pub struct Sky { pub w: f32, pub h: f32, pub y: Vec<f32> }

/// Follows the topmost strong edge from left to right. Returns nothing when there is no clear skyline.
pub fn find(mut p: Pixels) -> Option<Sky> {
    let (w, h) = (p.w as usize, p.h as usize); if w < 64 || h < 64 { return None; }
    apps::blur(&mut p, 1); // hides stars and grain
    let at = |x: usize, y: usize, c: usize| p.px[(y * w + x) * 4 + c] as f32;
    let mut e = vec![0f32; w * h];
    for y in 2..h - 2 { for x in 2..w - 2 {
        let mut s = 0.0;
        for c in 0..3 { let (v, u) = (at(x, y + 2, c) - at(x, y - 2, c), at(x + 2, y, c) - at(x - 2, y, c)); s += v * v + u * u; }
        let warm = |x, y| at(x, y, 2) - at(x, y, 0); // red minus blue: tells sand and rock from sky even at equal brightness
        let (v, u) = (warm(x, y + 2) - warm(x, y - 2), warm(x + 2, y) - warm(x - 2, y));
        e[y * w + x] = (s + 2.0 * (v * v + u * u)).sqrt();
    } }
    for y in 0..h { for x in [0, 1] { e[y * w + x] = e[y * w + 2]; e[y * w + w - 1 - x] = e[y * w + w - 3]; } }
    // cheapest path: stay on strong edges, avoid jumps, and pay for every edge left above
    const REACH: isize = 8; let mut back = vec![0i8; w * h]; let mut cost = vec![0f32; h]; let mut next = vec![0f32; h];
    for x in 0..w {
        let mut above = 0f32; // capped below, so a sun or moon in the sky is not worth a detour
        for y in 0..h {
            let g = e[y * w + x]; let mut best = (f32::MAX, 0i8);
            if x == 0 { best.0 = 0.0; } else {
                for d in -REACH..=REACH { let q = y as isize + d; if q >= 0 && q < h as isize { let c = cost[q as usize] + (d * d) as f32 * 0.025; if c < best.0 { best = (c, d as i8); } } }
            }
            if y >= 4 { let a = e[(y - 4) * w + x]; if a > 9.0 { above += 0.16 * (1.0 - (-(a - 9.0) / 12.0).exp()); } }
            next[y] = best.0 + (-g / 12.0).exp() + above.min(0.5); back[y * w + x] = best.1;
        }
        std::mem::swap(&mut cost, &mut next);
    }
    let mut y = (0..h).min_by(|a, b| cost[*a].total_cmp(&cost[*b]))? as isize; let mut path = vec![0usize; w];
    for x in (0..w).rev() { path[x] = y as usize; y += back[y as usize * w + x] as isize; }
    let mid = &path[w / 5..w * 4 / 5]; let mut power: Vec<f32> = mid.iter().enumerate().map(|(i, y)| e[y * w + w / 5 + i]).collect(); power.sort_by(f32::total_cmp);
    if std::env::var_os("LUMEN_LINE").is_some() { crate::log(&format!("edge q1={} median={} y={}..{} of {h}", power[power.len() / 4], power[power.len() / 2], mid.iter().min()?, mid.iter().max()?)); }
    if power[power.len() / 4] < 4.5 || mid.iter().any(|&y| y < h / 14) || mid.iter().all(|&y| y > h * 9 / 10) { return None; }
    // sub-pixel centre of the edge, nudged into the sky so numerals never spill over the ridge
    let fine: Vec<f32> = path.iter().enumerate().map(|(x, &y)| {
        let (mut a, mut b) = (0.0, 0.0); for q in y.saturating_sub(3)..=(y + 3).min(h - 1) { let g = e[q * w + x].powi(2); a += g * q as f32; b += g; }
        if b > 0.0 { a / b } else { y as f32 }
    }).collect();
    let y = (0..w).map(|x| { let g = |i: usize| fine[i.min(w - 1)]; (g(x.saturating_sub(1)) + 2.0 * g(x) + g(x + 1)) / 4.0 - 0.4 }).collect();
    Some(Sky { w: w as f32, h: h as f32, y })
}
