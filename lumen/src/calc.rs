//! Sums and unit conversions typed into search.

/// (what to show, a short note, the plain value to copy)
pub struct Answer { pub text: String, pub note: String, pub copy: String }

pub fn answer(q: &str) -> Option<Answer> {
    let q = q.trim().to_lowercase(); let q = q.trim_end_matches(['=', '?']).trim();
    convert(q).or_else(|| {
        if !q.contains(|c: char| c.is_ascii_digit() || c == 'p') || q.parse::<f64>().is_ok() { return None; }
        let v = sum(q)?; Some(Answer { text: group(v), note: format!("{q} ="), copy: plain(v) })
    })
}

fn plain(v: f64) -> String {
    if v == 0.0 { return "0".into(); }
    if v.abs() >= 1e15 || v.abs() < 1e-9 { return format!("{v:e}"); }
    let s = format!("{:.*}", (9 - v.abs().log10().floor() as i32).clamp(0, 12) as usize, v);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}
fn group(v: f64) -> String {
    let s = plain(v); if s.contains('e') { return s; }
    let (int, frac) = s.split_once('.').map_or((s.as_str(), None), |(a, b)| (a, Some(b))); let (sign, int) = int.strip_prefix('-').map_or(("", int), |i| ("-", i));
    let mut o = String::new(); for (i, c) in int.chars().enumerate() { if i > 0 && (int.len() - i) % 3 == 0 { o.push(','); } o.push(c); }
    format!("{sign}{o}{}", frac.map(|f| format!(".{f}")).unwrap_or_default())
}

#[derive(Clone, PartialEq, Debug)]
enum T { N(f64), Op(char), F(&'static str) }
fn tokens(q: &str) -> Option<Vec<T>> {
    let c: Vec<char> = q.chars().collect(); let (mut v, mut i) = (vec![], 0);
    while i < c.len() {
        let ch = c[i];
        if ch.is_ascii_digit() || ch == '.' {
            let mut s = String::new();
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.' || (c[i] == ',' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()))) { if c[i] != ',' { s.push(c[i]); } i += 1; }
            v.push(T::N(s.parse().ok()?)); continue;
        }
        if ch.is_alphabetic() {
            let mut s = String::new(); while i < c.len() && c[i].is_alphabetic() { s.push(c[i]); i += 1; }
            v.push(match s.as_str() { "x" | "of" | "times" => T::Op('*'), "plus" => T::Op('+'), "minus" => T::Op('-'), "over" => T::Op('/'), "mod" => T::Op('m'), "pi" => T::N(std::f64::consts::PI),
                "sqrt" => T::F("sqrt"), "abs" => T::F("abs"), "ln" => T::F("ln"), "log" => T::F("log"), "round" => T::F("round"), _ => return None }); continue;
        }
        match ch { ' ' => {} '×' | '*' => v.push(T::Op('*')), '÷' | '/' => v.push(T::Op('/')), '−' | '-' => v.push(T::Op('-')), '+' | '^' | '%' | '(' | ')' => v.push(T::Op(ch)), _ => return None }
        i += 1;
    }
    Some(v)
}
struct Parser { t: Vec<T>, i: usize }
impl Parser {
    fn op(&mut self, c: char) -> bool { let y = self.t.get(self.i) == Some(&T::Op(c)); if y { self.i += 1; } y }
    fn sum(&mut self) -> Option<f64> {
        let mut a = self.product()?.0;
        loop {
            let sign = if self.op('+') { 1.0 } else if self.op('-') { -1.0 } else { return Some(a) };
            let (b, pct) = self.product()?; a += sign * if pct { a * b } else { b }; // 240 + 10% means 10% of 240
        }
    }
    fn product(&mut self) -> Option<(f64, bool)> {
        let (mut a, mut pct) = self.signed()?;
        loop {
            if self.op('*') { a *= self.signed()?.0; } else if self.op('/') { a /= self.signed()?.0; } else if self.op('m') { a = a.rem_euclid(self.signed()?.0); }
            else if self.t.get(self.i) == Some(&T::Op('(')) { a *= self.signed()?.0; } else { return Some((a, pct)); }
            pct = false;
        }
    }
    fn signed(&mut self) -> Option<(f64, bool)> { if self.op('-') { self.signed().map(|(v, p)| (-v, p)) } else if self.op('+') { self.signed() } else { self.power() } }
    fn power(&mut self) -> Option<(f64, bool)> {
        let mut a = self.atom()?; if self.op('^') { a = a.powf(self.signed()?.0); }
        if self.op('%') { Some((a / 100.0, true)) } else { Some((a, false)) }
    }
    fn atom(&mut self) -> Option<f64> {
        let t = self.t.get(self.i)?.clone(); self.i += 1;
        match t {
            T::N(n) => Some(n), T::Op('(') => { let v = self.sum()?; self.op(')'); Some(v) }
            T::F(f) => { let v = self.atom()?; Some(match f { "sqrt" => v.sqrt(), "abs" => v.abs(), "ln" => v.ln(), "log" => v.log10(), _ => v.round() }) }
            _ => None,
        }
    }
}
fn sum(q: &str) -> Option<f64> { let mut p = Parser { t: tokens(q)?, i: 0 }; let v = p.sum()?; (p.i == p.t.len() && v.is_finite()).then_some(v) }

/// Unit names, kind, size in the kind's base unit. The first name is the one shown.
const UNITS: &[(&[&str], u8, f64)] = &[
    (&["mm", "millimeter", "millimetre"], 0, 0.001), (&["cm", "centimeter", "centimetre"], 0, 0.01), (&["m", "meter", "metre"], 0, 1.0), (&["km", "kilometer", "kilometre"], 0, 1000.0),
    (&["in", "inch", "inches", "\""], 0, 0.0254), (&["ft", "foot", "feet", "'"], 0, 0.3048), (&["yd", "yard"], 0, 0.9144), (&["mi", "mile"], 0, 1609.344),
    (&["mg", "milligram"], 1, 1e-6), (&["g", "gram"], 1, 0.001), (&["kg", "kilo", "kilogram"], 1, 1.0), (&["t", "tonne"], 1, 1000.0), (&["oz", "ounce"], 1, 0.028349523125), (&["lb", "pound"], 1, 0.45359237), (&["st", "stone"], 1, 6.35029318),
    (&["ms", "millisecond"], 2, 0.001), (&["s", "sec", "second"], 2, 1.0), (&["min", "minute"], 2, 60.0), (&["h", "hr", "hour"], 2, 3600.0), (&["days", "day", "d"], 2, 86400.0), (&["weeks", "week"], 2, 604800.0),
    (&["ml", "milliliter", "millilitre"], 3, 0.001), (&["l", "liter", "litre"], 3, 1.0), (&["tsp", "teaspoon"], 3, 0.00492892159375), (&["tbsp", "tablespoon"], 3, 0.01478676478125), (&["cups", "cup"], 3, 0.2365882365), (&["gal", "gallon"], 3, 3.785411784),
    (&["B", "b", "byte"], 4, 1.0), (&["KB", "kb", "kilobyte"], 4, 1e3), (&["MB", "mb", "megabyte"], 4, 1e6), (&["GB", "gb", "gigabyte"], 4, 1e9), (&["TB", "tb", "terabyte"], 4, 1e12), (&["GiB", "gib"], 4, 1073741824.0), (&["MiB", "mib"], 4, 1048576.0),
    (&["km/h", "kmh", "kph"], 5, 1.0 / 3.6), (&["mph"], 5, 0.44704), (&["m/s"], 5, 1.0), (&["knots", "knot", "kn"], 5, 0.514444444),
    (&["°C", "c", "°c", "celsius"], 6, 1.0), (&["°F", "f", "°f", "fahrenheit"], 6, 1.0), (&["K", "k", "kelvin"], 6, 1.0),
];
fn unit(s: &str) -> Option<&'static (&'static [&'static str], u8, f64)> {
    let find = |s: &str| UNITS.iter().find(|u| u.0.contains(&s)); let s = s.trim();
    find(s).or_else(|| s.strip_suffix('s').filter(|s| s.len() > 1).and_then(find))
}
fn convert(q: &str) -> Option<Answer> {
    let (a, to) = [" to ", " in ", " as "].iter().find_map(|w| q.rsplit_once(w))?; let to = unit(to)?; let a = a.trim();
    // the amount ends where the unit begins; try the longest unit name first
    let (n, from) = a.char_indices().map(|(i, _)| i).skip(1).find_map(|i| { let u = unit(&a[i..])?; let n = sum(a[..i].trim())?; Some((n, u)) })?;
    if from.1 != to.1 { return None; }
    let v = if from.1 == 6 {
        let c = match from.0[0] { "°F" => (n - 32.0) / 1.8, "K" => n - 273.15, _ => n }; match to.0[0] { "°F" => c * 1.8 + 32.0, "K" => c + 273.15, _ => c }
    } else { n * from.2 / to.2 };
    let v = if v == 0.0 { v } else { let d = 10f64.powi(5 - v.abs().log10().floor() as i32); (v * d).round() / d };
    Some(Answer { text: format!("{} {}", group(v), to.0[0]), note: format!("{} {} =", group(n), from.0[0]), copy: plain(v) })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(q: &str) -> String { answer(q).map(|a| a.text).unwrap_or("-".into()) }
    #[test] fn sums() {
        for (q, w) in [("2+2", "4"), ("2+3*4", "14"), ("(2+3)*4", "20"), ("2^3^2", "512"), ("-2^2", "-4"), ("10/4", "2.5"), ("0.1+0.2", "0.3"), ("1,200*3", "3,600"), ("15% of 240", "36"), ("240 + 10%", "264"), ("200 - 25%", "150"),
            ("50%", "0.5"), ("sqrt(144)", "12"), ("sqrt 81 + 1", "10"), ("3 x 4", "12"), ("7 mod 4", "3"), ("2(3+4)", "14"), ("1000000*2", "2,000,000"), ("2+2=", "4"), ("1/3", "0.3333333333"), ("(2+3", "5"), ("-5+3", "-2")] { assert_eq!(a(q), w, "{q}"); }
    }
    #[test] fn not_sums() { for q in ["chrome", "2", "7zip", "paint", "1/0", "2+", "", "photoshop 2024", "c++", "pip", "3.5", "report-2024 final"] { assert_eq!(a(q), "-", "{q}"); } }
    #[test] fn units() {
        for (q, w) in [("10 km to miles", "6.21371 mi"), ("10km in mi", "6.21371 mi"), ("100 f to c", "37.7778 °C"), ("0 c to f", "32 °F"), ("5 ft in cm", "152.4 cm"), ("2 hours in min", "120 min"), ("1 gb to mb", "1,000 MB"),
            ("70 kg to lbs", "154.324 lb"), ("60 mph to km/h", "96.5606 km/h"), ("5 kg to km", "-"), ("12 in to cm", "30.48 cm"), ("2*3 m to cm", "600 cm"), ("notes to self", "-"), ("é to c", "-")] { assert_eq!(a(q), w, "{q}"); }
    }
}
