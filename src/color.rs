//! Colors: the document's colors made readable on the terminal's background.

use crate::model::Rgb;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub truecolor: bool,
    pub color: bool,
    pub bg: Rgb,
    pub fg: Rgb,
}

impl Theme {
    pub fn new(dark: bool, truecolor: bool, color: bool) -> Self {
        let (bg, fg) = if dark { (Rgb(30, 30, 30), Rgb(225, 225, 225)) } else { (Rgb(255, 255, 255), Rgb(30, 30, 30)) };
        Self { dark, truecolor, color, bg, fg }
    }

    pub fn with_bg(mut self, bg: Rgb) -> Self {
        self.bg = bg;
        self.dark = luminance(bg) < 0.35;
        self.fg = if self.dark { Rgb(225, 225, 225) } else { Rgb(30, 30, 30) };
        self
    }

    /// Subtle panel color for code and tables.
    pub fn panel(&self) -> Rgb {
        mix(self.bg, if self.dark { Rgb(255, 255, 255) } else { Rgb(0, 0, 0) }, if self.dark { 0.07 } else { 0.045 })
    }

    pub fn muted(&self) -> Rgb {
        mix(self.bg, self.fg, 0.55)
    }

    pub fn faint(&self) -> Rgb {
        mix(self.bg, self.fg, 0.28)
    }

    /// Text color with enough contrast on `under` (or the terminal's background).
    pub fn text(&self, c: Rgb, under: Option<Rgb>) -> Rgb {
        let bg = under.unwrap_or(self.bg);
        if contrast(c, bg) >= 4.5 {
            return c;
        }
        let (l, a, b) = oklab(c);
        let darker = luminance(bg) > 0.35;
        let mut best = c;
        for i in 1..=20 {
            let t = i as f64 / 20.0;
            let nl = if darker { l * (1.0 - t) } else { l + (1.0 - l) * t };
            let cand = from_oklab(nl, a * (1.0 - t * 0.3), b * (1.0 - t * 0.3));
            best = cand;
            if contrast(cand, bg) >= 4.5 {
                break;
            }
        }
        best
    }

    /// A document's background fill (a light tint, usually) made into a
    /// gentle tint of the terminal's background with the same hue.
    pub fn fill(&self, c: Rgb) -> Rgb {
        let (l, a, b) = oklab(c);
        let (bl, _, _) = oklab(self.bg);
        if self.dark {
            let target = (bl + 0.09).min(0.42);
            let k = 0.55;
            from_oklab(target, (a * k).clamp(-0.06, 0.06), (b * k).clamp(-0.06, 0.06))
        } else if l > 0.82 {
            c
        } else {
            from_oklab(0.93, a * 0.5, b * 0.5)
        }
    }

    /// A strong accent (bars, headings) readable on the background.
    pub fn accent(&self, c: Rgb) -> Rgb {
        self.text(c, None)
    }
}

pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let f = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    Rgb(f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

fn lin(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn unlin(c: f64) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

pub fn luminance(c: Rgb) -> f64 {
    0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
}

pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn oklab(c: Rgb) -> (f64, f64, f64) {
    let (r, g, b) = (lin(c.0), lin(c.1), lin(c.2));
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    (
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    )
}

fn from_oklab(l: f64, a: f64, b: f64) -> Rgb {
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    Rgb(
        unlin(4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3),
        unlin(-1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3),
        unlin(-0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3),
    )
}

/// The nearest color of the xterm 256-color palette.
pub fn ansi256(c: Rgb) -> u8 {
    let level = |v: u8| -> u8 { if v < 48 { 0 } else if v < 115 { 1 } else { ((v as u16 - 35) / 40) as u8 } };
    let steps = [0u8, 95, 135, 175, 215, 255];
    let (r, g, b) = (level(c.0), level(c.1), level(c.2));
    let cube = Rgb(steps[r as usize], steps[g as usize], steps[b as usize]);
    let avg = (c.0 as u16 + c.1 as u16 + c.2 as u16) / 3;
    let gi = if avg > 238 { 23 } else { (avg.saturating_sub(3)) / 10 } as u8;
    let gray = 8 + gi * 10;
    let d = |x: Rgb| {
        let (dr, dg, db) = (x.0 as i32 - c.0 as i32, x.1 as i32 - c.1 as i32, x.2 as i32 - c.2 as i32);
        dr * dr + dg * dg + db * db
    };
    if d(Rgb(gray, gray, gray)) < d(cube) { 232 + gi } else { 16 + 36 * r + 6 * g + b }
}
