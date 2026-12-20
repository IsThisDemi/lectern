//! The text of each page as Postilla sees it: the visible characters only,
//! in the order they are drawn, so annotations made in either app point at
//! the same text.
//!
//! It is what PDFKit reads from the PDF Typst writes: the text of each
//! piece of text in drawing order, without spaces and line breaks, without
//! the hyphens that split words at the end of a line, and with an object
//! replacement character for each image.

use typst::layout::{Frame, FrameItem, Point};
use typst_layout::PagedDocument;

/// UTF-16 units left out of a page's text: spaces, line breaks and the like.
pub const IGNORED: [u16; 9] = [0x20, 0x09, 0x0A, 0x0D, 0xA0, 0x202F, 0x200B, 0xAD, 0xFEFF];
const HYPHENS: [u16; 2] = [0x2D, 0x2010];
const IMAGE: u16 = 0xFFFC;

pub fn is_visible(c: char) -> bool {
    let mut buf = [0u16; 2];
    !c.encode_utf16(&mut buf).iter().all(|u| IGNORED.contains(u))
}

/// How many units of the page text `s` stands for.
pub fn visible_units(s: &str) -> usize {
    s.encode_utf16().filter(|u| !IGNORED.contains(u)).count()
}

pub fn page_texts(doc: &PagedDocument) -> Vec<Vec<u16>> {
    doc.pages()
        .iter()
        .map(|p| {
            let mut t = PageText::default();
            t.walk(&p.frame, Point::zero());
            t.units
        })
        .collect()
}

/// A page's text, built piece by piece in drawing order.
#[derive(Default, Clone, Debug)]
pub struct PageText {
    pub units: Vec<u16>,
    /// Baseline and size of the last piece of text.
    last: Option<(f64, f64)>,
}

impl PageText {
    /// Adds a piece of text drawn at baseline `y`; returns where it starts.
    pub fn text(&mut self, text: &str, y: f64, size: f64) -> usize {
        // A hyphen ending a line splits a word for the layout only.
        if let Some((ly, ls)) = self.last {
            if (y - ly).abs() > 0.5 * size.max(ls) && self.units.last().is_some_and(|u| HYPHENS.contains(u)) {
                self.units.pop();
            }
        }
        let start = self.units.len();
        self.units.extend(text.encode_utf16().filter(|u| !IGNORED.contains(u)));
        if self.units.len() > start {
            self.last = Some((y, size));
        }
        start
    }

    pub fn image(&mut self) {
        self.units.push(IMAGE);
    }

    fn walk(&mut self, frame: &Frame, origin: Point) {
        for (pos, item) in frame.items() {
            let p = origin + *pos;
            match item {
                FrameItem::Group(g) => self.walk(&g.frame, p + Point::new(g.transform.tx, g.transform.ty)),
                FrameItem::Text(t) => {
                    self.text(&t.text, p.y.to_pt(), t.size.to_pt());
                }
                FrameItem::Image(..) => self.image(),
                _ => {}
            }
        }
    }
}
