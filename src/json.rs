//! A compact JSON form of a document, for readers on other devices (a
//! watch, for one): blocks of styled text with colors already made readable
//! on a black background, images as small PNGs.
//!
//! Shape (keys kept short, the file travels over Bluetooth):
//!
//! ```text
//! { "v": 1, "pages": 3, "blocks": [block] }
//! block: {"t":"p"|"c", "a":"l"|"c"|"r", "lines":[line]}      paragraph, caption
//!        {"t":"h", "l":1, "lines":[line]}                    heading
//!        {"t":"m", "rows":[line], "lin":line, "n":"(1)"}     displayed formula
//!        {"t":"list", "items":[{"m":line, "b":[block]}]}
//!        {"t":"table", "cols":3, "bord":true, "cells":[{"x","y","w","b":[block]}]}
//!        {"t":"code", "lines":[line]}
//!        {"t":"box", "fill":"#rrggbb", "bar":"#..", "border":"#..", "b":[block]}
//!        {"t":"hr"} | {"t":"img", "png":"<base64>", "w":0.8, "alt":".."}
//!        {"t":"ph", "s":"Drawn figure"} | {"t":"pg", "n":2}
//! line:  [{"s":"text", "f":"bimusd", "c":"#rrggbb", "g":"#rrggbb"}]
//!        f: bold italic mono underline strike dim; c: text color; g: background
//! ```

use serde_json::{Map, Value, json};

use crate::color::Theme;
use crate::model::{Align, Block, Doc, Line, Rgb, Style, TextKind};

/// Widest image sent, in pixels: twice the width of the largest watch.
const IMAGE_PX: u32 = 420;

pub fn export(doc: &Doc) -> String {
    let mut ex = Exporter {
        text: Theme::new(true, true, true).with_bg(Rgb(0, 0, 0)),
        // Fills are tinted from the dark grey of watch panels, not from black.
        fills: Theme::new(true, true, true).with_bg(Rgb(28, 28, 30)),
        text_width: doc.text_width.max(1.0),
    };
    let blocks = ex.blocks(&doc.blocks, None);
    json!({ "v": 1, "pages": doc.pages, "blocks": blocks }).to_string()
}

struct Exporter {
    text: Theme,
    fills: Theme,
    text_width: f64,
}

impl Exporter {
    fn blocks(&mut self, blocks: &[Block], under: Option<Rgb>) -> Vec<Value> {
        blocks.iter().filter_map(|b| self.block(b, under)).collect()
    }

    fn block(&mut self, block: &Block, under: Option<Rgb>) -> Option<Value> {
        Some(match block {
            Block::Text { kind, lines, align } => {
                let lines = self.lines(lines, under);
                match kind {
                    TextKind::Heading(level) => json!({ "t": "h", "l": level, "lines": lines }),
                    TextKind::Para | TextKind::Caption => {
                        let t = if *kind == TextKind::Caption { "c" } else { "p" };
                        let a = match align {
                            Align::Left => "l",
                            Align::Center => "c",
                            Align::Right => "r",
                        };
                        json!({ "t": t, "a": a, "lines": lines })
                    }
                }
            }
            Block::Math { rows, number, linear, .. } => {
                let mut m = Map::new();
                m.insert("t".into(), "m".into());
                m.insert("rows".into(), self.lines(rows, under).into());
                m.insert("lin".into(), self.line(linear, under));
                if let Some(n) = number {
                    m.insert("n".into(), n.clone().into());
                }
                Value::Object(m)
            }
            Block::List { items } => {
                let items: Vec<Value> = items
                    .iter()
                    .map(|i| json!({ "m": self.line(&i.marker, under), "b": self.blocks(&i.blocks, under) }))
                    .collect();
                json!({ "t": "list", "items": items })
            }
            Block::Table { cells, columns, bordered } => {
                let cells: Vec<Value> = cells
                    .iter()
                    .map(|c| json!({ "x": c.x, "y": c.y, "w": c.colspan, "b": self.blocks(&c.blocks, under) }))
                    .collect();
                json!({ "t": "table", "cols": columns, "bord": bordered, "cells": cells })
            }
            Block::Code { lines } => json!({ "t": "code", "lines": self.lines(lines, under) }),
            Block::Boxed { fill, bar, border, blocks } => {
                let tint = fill.map(|f| self.fills.fill(f));
                let mut m = Map::new();
                m.insert("t".into(), "box".into());
                if let Some(c) = tint {
                    m.insert("fill".into(), hex(c).into());
                }
                if let Some(c) = bar {
                    m.insert("bar".into(), hex(self.text.accent(*c)).into());
                }
                if let Some(c) = border {
                    m.insert("border".into(), hex(self.text.accent(*c)).into());
                }
                m.insert("b".into(), self.blocks(blocks, tint.or(under)).into());
                Value::Object(m)
            }
            Block::Rule => json!({ "t": "hr" }),
            Block::Image { pixels, width_pt, alt } => {
                let mut m = Map::new();
                m.insert("t".into(), "img".into());
                m.insert("png".into(), png_base64(pixels)?.into());
                m.insert("w".into(), (width_pt / self.text_width).clamp(0.1, 1.0).into());
                if let Some(a) = alt {
                    m.insert("alt".into(), a.clone().into());
                }
                Value::Object(m)
            }
            Block::Placeholder(s) => json!({ "t": "ph", "s": s }),
            Block::Page(n) => json!({ "t": "pg", "n": n }),
        })
    }

    fn lines(&self, lines: &[Line], under: Option<Rgb>) -> Vec<Value> {
        lines.iter().map(|l| self.line(l, under)).collect()
    }

    fn line(&self, line: &Line, under: Option<Rgb>) -> Value {
        let mut out: Vec<Value> = Vec::new();
        let mut last: Option<(String, Style)> = None;
        // Neighbouring spans with the same look are merged: fewer bytes.
        for span in line {
            match &mut last {
                Some((text, style)) if same_look(style, &span.style) => text.push_str(&span.text),
                _ => {
                    if let Some((text, style)) = last.take() {
                        out.push(self.span(&text, &style, under));
                    }
                    last = Some((span.text.clone(), span.style.clone()));
                }
            }
        }
        if let Some((text, style)) = last {
            out.push(self.span(&text, &style, under));
        }
        Value::Array(out)
    }

    fn span(&self, text: &str, style: &Style, under: Option<Rgb>) -> Value {
        let mut m = Map::new();
        m.insert("s".into(), text.into());
        let flags: String = [
            (style.bold, 'b'),
            (style.italic, 'i'),
            (style.mono, 'm'),
            (style.underline, 'u'),
            (style.strike, 's'),
            (style.dim, 'd'),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, c)| *c)
        .collect();
        if !flags.is_empty() {
            m.insert("f".into(), flags.into());
        }
        let bg = style.bg.map(|c| self.fills.fill(c));
        if let Some(c) = style.fg {
            m.insert("c".into(), hex(self.text.text(c, bg.or(under))).into());
        }
        if let Some(c) = bg {
            m.insert("g".into(), hex(c).into());
        }
        Value::Object(m)
    }
}

fn same_look(a: &Style, b: &Style) -> bool {
    a.fg == b.fg
        && a.bg == b.bg
        && a.bold == b.bold
        && a.italic == b.italic
        && a.mono == b.mono
        && a.underline == b.underline
        && a.strike == b.strike
        && a.dim == b.dim
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

fn png_base64(img: &image::RgbaImage) -> Option<String> {
    let img = if img.width() > IMAGE_PX {
        let h = (img.height() as f64 * IMAGE_PX as f64 / img.width() as f64).round().max(1.0) as u32;
        image::imageops::resize(img, IMAGE_PX, h, image::imageops::FilterType::Triangle)
    } else {
        img.clone()
    };
    let mut bytes = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).ok()?;
    Some(base64(&bytes))
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
    }
}
