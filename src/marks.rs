//! Annotations on screen: highlights, notes and handwriting markers drawn
//! over the laid-out lines, and text selected to annotate.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use lectern::anchor::{self, Found};
use lectern::annotations::{self, Annotation, Annotations, Placed, color_rgb};
use lectern::color::{Theme, mix};
use lectern::model::{Doc, Line, Rgb, Span, Src, Style};
use lectern::pagetext::{is_visible, visible_units};

use crate::render::{push_src, width};

/// The annotations of the open document, and where they are now.
#[derive(Default)]
pub struct Marks {
    pub file: PathBuf,
    pub list: Vec<Annotation>,
    pub found: Vec<Option<Found>>,
    /// Where each piece of handwriting is attached.
    pub ink: Vec<Option<Found>>,
    raw_ink: Vec<Option<anchor::TextAnchor>>,
    stamp: Option<SystemTime>,
    pub error: Option<String>,
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Marks {
    pub fn new(document: &Path) -> Self {
        let mut m = Marks { file: document.to_path_buf(), ..Default::default() };
        m.reload();
        m
    }

    /// Reads the file again.
    pub fn reload(&mut self) {
        self.stamp = modified(&annotations::path_for(&self.file));
        match annotations::load(&self.file) {
            Ok(Annotations { list, ink }) => {
                self.list = list;
                self.raw_ink = ink.into_iter().map(|i| i.anchor).collect();
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        self.found.clear();
        self.ink.clear();
    }

    /// Whether another app changed the file since it was read.
    pub fn changed_on_disk(&self) -> bool {
        modified(&annotations::path_for(&self.file)) != self.stamp
    }

    pub fn resolve(&mut self, doc: &Doc) {
        self.found = self.list.iter().map(|a| anchor::resolve(&a.anchor, &doc.page_text)).collect();
        self.ink = self.raw_ink.iter().map(|a| a.as_ref().and_then(|a| anchor::resolve(a, &doc.page_text))).collect();
    }

    pub fn placed(&self) -> Vec<Placed<'_>> {
        self.list.iter().zip(self.found.iter().map(Option::as_ref).chain(std::iter::repeat(None))).collect()
    }

    /// The annotations that touch `range` of page `page`.
    pub fn touching(&self, page: usize, range: &Range<usize>) -> Vec<usize> {
        (0..self.list.len())
            .filter(|&i| {
                self.found.get(i).and_then(|f| f.as_ref()).is_some_and(|f| f.page == page && f.range.start < range.end && range.start < f.range.end)
            })
            .collect()
    }

    /// The annotation drawn at a place of the text: notes over highlights,
    /// newer over older.
    fn at(&self, pos: Pos) -> Option<usize> {
        let (page, range) = match pos {
            Pos::Unit(p, u) => (p as usize, u as usize..u as usize + 1),
            Pos::Whole(s) => (s.page as usize, s.start as usize..s.end() as usize),
            _ => return None,
        };
        let hits = self.touching(page, &range);
        hits.iter().rev().find(|&&i| self.list[i].has_note()).or(hits.last()).copied()
    }

    /// Applies a change to the file, then reads it again.
    pub fn apply(&mut self, change: &annotations::Change, doc: &Doc) -> Result<(), String> {
        let result = annotations::apply(&self.file, change);
        self.reload();
        self.resolve(doc);
        result
    }
}

// ------------------------------------------------------------------ cells

/// What a character on screen stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pos {
    /// A character of the page text.
    Unit(u32, u32),
    /// Part of a formula, which stands for its whole range.
    Whole(Src),
    /// A space between words.
    Gap,
    /// Not text of the document (borders, page numbers…).
    None,
}

impl Pos {
    pub fn is_text(self) -> bool {
        matches!(self, Pos::Unit(..) | Pos::Whole(_))
    }
}

pub struct Cell {
    pub ch: char,
    pub style: Style,
    pub pos: Pos,
    /// Column where it starts.
    pub col: usize,
}

pub fn cells(line: &Line) -> Vec<Cell> {
    let mut out = Vec::new();
    let mut col = 0;
    for s in line {
        let mut seen = 0u32;
        for c in s.text.chars() {
            let visible = is_visible(c);
            let pos = match s.src {
                _ if !visible => Pos::Gap,
                Some(src) if src.exact => Pos::Unit(src.page, src.start + seen),
                Some(src) => Pos::Whole(src),
                None => Pos::None,
            };
            if visible {
                seen += c.len_utf16() as u32;
            }
            out.push(Cell { ch: c, style: s.style.clone(), pos, col });
            col += width(c.encode_utf8(&mut [0; 4]));
        }
    }
    out
}

/// The words of a line: runs of text characters, as cell indices.
pub fn words(cells: &[Cell]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in cells.iter().enumerate() {
        match (c.pos.is_text(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, cells.len() - 1));
    }
    out
}

/// The parts of the page text the cells `from..=to` stand for, per page.
pub fn ranges(cells: &[Cell], from: usize, to: usize, out: &mut Vec<(usize, Range<usize>)>) {
    for c in cells.iter().take(to + 1).skip(from) {
        let (page, r) = match c.pos {
            Pos::Unit(p, u) => (p as usize, u as usize..u as usize + 1),
            Pos::Whole(s) => (s.page as usize, s.start as usize..s.end() as usize),
            _ => continue,
        };
        match out.iter_mut().find(|(p, _)| *p == page) {
            Some((_, have)) => *have = have.start.min(r.start)..have.end.max(r.end),
            None => out.push((page, r)),
        }
    }
}

/// How a highlight looks in the terminal: the color of a highlighter, with
/// dark text on it, a little softer on a dark background.
pub fn highlight_style(st: &Style, color: Rgb, theme: &Theme, note: bool) -> Style {
    let bg = if theme.dark { mix(theme.bg, color, 0.82) } else { color };
    Style { bg: Some(bg), fg: Some(Rgb(24, 24, 24)), underline: st.underline || note, dim: false, found: false, ..st.clone() }
}

pub fn selection_style(st: &Style, theme: &Theme) -> Style {
    let bg = if theme.dark { Rgb(52, 92, 168) } else { Rgb(176, 206, 250) };
    Style { bg: Some(bg), fg: Some(if theme.dark { Rgb(255, 255, 255) } else { Rgb(16, 16, 16) }), dim: false, found: false, ..st.clone() }
}

/// A line with its annotations drawn, and the cells `selected` marked.
pub fn decorate(line: &Line, marks: &Marks, selected: Option<(usize, usize)>, theme: &Theme) -> Line {
    if !theme.color && selected.is_none() {
        return line.clone();
    }
    let cells = cells(line);
    if !cells.iter().any(|c| c.pos.is_text()) && selected.is_none() {
        return line.clone();
    }
    let marked: Vec<Option<usize>> = cells.iter().map(|c| marks.at(c.pos)).collect();
    let mut out: Line = Vec::new();
    for (i, c) in cells.iter().enumerate() {
        // A space is highlighted when the words on both sides are.
        let mark = match c.pos {
            Pos::Gap => {
                let prev = (0..i).rev().find(|&j| cells[j].pos.is_text()).and_then(|j| marked[j]);
                let next = (i + 1..cells.len()).find(|&j| cells[j].pos.is_text()).and_then(|j| marked[j]);
                if prev.is_some() && prev == next { prev } else { None }
            }
            _ => marked[i],
        };
        let mut st = c.style.clone();
        if let Some(m) = mark {
            let a = &marks.list[m];
            st = highlight_style(&st, color_rgb(&a.color), theme, a.has_note());
        }
        if selected.is_some_and(|(a, b)| a <= i && i <= b) {
            st = selection_style(&st, theme);
        }
        if !theme.color && mark.is_some() {
            st.underline = true;
        }
        push_src(&mut out, c.ch.encode_utf8(&mut [0; 4]), &st, None);
    }
    out
}

/// The marker in the margin of a line: a dot in the note's color where a
/// note starts, a pen where handwriting is attached.
pub fn margin(line: &Line, marks: &Marks, theme: &Theme) -> Option<Span> {
    let spans: Vec<(u32, Range<usize>)> = line
        .iter()
        .filter_map(|s| {
            let src = s.src?;
            let end = if src.exact { src.start + visible_units(&s.text) as u32 } else { src.end() };
            Some((src.page, src.start as usize..end as usize))
        })
        .collect();
    if spans.is_empty() {
        return None;
    }
    let starts_here = |f: &Found| spans.iter().any(|(p, r)| *p as usize == f.page && r.contains(&f.range.start));
    for (a, f) in marks.list.iter().zip(&marks.found) {
        if a.has_note() && f.as_ref().is_some_and(starts_here) {
            let c = if theme.dark { color_rgb(&a.color) } else { mix(color_rgb(&a.color), Rgb(0, 0, 0), 0.35) };
            return Some(Span::new("●", Style { fg: Some(c), ..Default::default() }));
        }
    }
    if marks.ink.iter().flatten().any(starts_here) {
        return Some(Span::new("✎", Style { fg: Some(theme.muted()), ..Default::default() }));
    }
    None
}
