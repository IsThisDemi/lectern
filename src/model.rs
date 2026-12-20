//! What Lectern shows: blocks of styled text, independent of the terminal width.

use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub dim: bool,
    pub mono: bool,
    /// Part of a formula: never broken across lines.
    pub math: bool,
    /// Image pixels: colors are shown exactly as they are.
    pub raw_color: bool,
    /// A search match.
    pub found: bool,
}

/// Where a span's text is in the text of its page (see `pagetext`), in
/// UTF-16 units of the visible characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Src {
    pub page: u32,
    pub start: u32,
    pub len: u32,
    /// Its visible characters are those of the page text from `start`, one
    /// by one. Otherwise (a formula, redrawn) the span as a whole stands for
    /// the range.
    pub exact: bool,
}

impl Src {
    /// The same text after `before`, a leading part of the span's text.
    pub fn after(self, before: &str) -> Src {
        if !self.exact {
            return self;
        }
        let n = crate::pagetext::visible_units(before) as u32;
        Src { start: self.start + n, len: self.len.saturating_sub(n), ..self }
    }

    pub fn end(self) -> u32 {
        self.start + self.len
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    pub src: Option<Src>,
}

impl Span {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self { text: text.into(), style, src: None }
    }
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), style: Style::default(), src: None }
    }
    pub fn with_src(mut self, src: Option<Src>) -> Self {
        self.src = src;
        self
    }
}

pub type Line = Vec<Span>;

pub fn line_text(line: &[Span]) -> String {
    line.iter().map(|s| s.text.as_str()).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Para,
    Heading(usize),
    Caption,
}

#[derive(Clone, Debug)]
pub enum Block {
    /// A paragraph or heading: hard lines, each wrapped to the width.
    Text { kind: TextKind, lines: Vec<Line>, align: Align },
    /// A displayed formula, already laid out in rows of equal width.
    Math { rows: Vec<Line>, baseline: usize, number: Option<String>, linear: Line },
    List { items: Vec<ListItem> },
    Table { cells: Vec<TableCell>, columns: usize, bordered: bool },
    Code { lines: Vec<Line> },
    /// A block with a background, a bar on the left or a border.
    Boxed { fill: Option<Rgb>, bar: Option<Rgb>, border: Option<Rgb>, blocks: Vec<Block> },
    Rule,
    Image { pixels: Arc<image::RgbaImage>, width_pt: f64, alt: Option<String> },
    Placeholder(String),
    /// Where a page of the PDF starts.
    Page(usize),
}

#[derive(Clone, Debug)]
pub struct ListItem {
    pub marker: Line,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug)]
pub struct TableCell {
    pub x: usize,
    pub y: usize,
    pub colspan: usize,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, Default)]
pub struct Doc {
    pub blocks: Vec<Block>,
    pub pages: usize,
    /// Width of the page's text area, in points.
    pub text_width: f64,
    /// The text of each page as annotations see it (see `pagetext`).
    pub page_text: Vec<Vec<u16>>,
}
