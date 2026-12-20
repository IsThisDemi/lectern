//! From Typst's laid-out pages to Lectern's blocks.
//!
//! The pages are walked in reading order. Typst marks where each element
//! starts and ends (paragraphs, headings, lists, tables, formulas…), the same
//! marks it uses for accessible PDFs. They become a tree; the positioned text
//! inside gives the real colors, weights and numbering. Blocks with a
//! background or a border are recognized from the shapes drawn behind them.

use std::sync::Arc;

use typst::foundations::{Content, StyleChain, Value};
use typst::introspection::{Location, Tag};
use typst::layout::{Frame, FrameItem, Point};
use typst::math::EquationElem;
use typst::model::HeadingElem;
use typst::text::{FontStyle, TextItem};
use typst::visualize::{Geometry, ImageKind, Paint};
use typst_layout::PagedDocument;

use crate::math;
use crate::model::{Align, Block, Doc, Line, ListItem, Rgb, Span, Src, Style, TableCell, TextKind};
use crate::pagetext::{PageText, visible_units};

// ------------------------------------------------------------------ tree

#[derive(Clone, Debug)]
enum Kind {
    Root,
    Par,
    Heading(usize),
    Strong,
    Emph,
    Link,
    Equation { block: bool, body: Content },
    List,
    Marker,
    Table,
    Grid,
    Cell { x: usize, y: usize, colspan: usize },
    Raw { block: bool },
    RawLine,
    Figure,
    Caption,
    Artifact,
    Image { alt: Option<String> },
    Boxed { fill: Option<Rgb>, bar: Option<Rgb>, border: Option<Rgb>, x0: f64, x1: f64 },
    Super,
    Sub,
    Underline,
    Strike,
    Highlight,
    Outline,
}

#[derive(Clone, Debug)]
struct Leaf {
    text: String,
    x: f64,
    y: f64,
    width: f64,
    size: f64,
    color: Option<Rgb>,
    bold: bool,
    italic: bool,
    mono: bool,
    page: usize,
    /// Its place in the page text.
    src: Src,
}

#[derive(Clone, Debug)]
enum Child {
    Node(usize),
    Text(Leaf),
    Image { pixels: Arc<image::RgbaImage>, width_pt: f64 },
    Svg,
    Rule,
    Page(usize),
}

#[derive(Debug)]
struct Node {
    kind: Kind,
    children: Vec<Child>,
    /// Number of lines drawn inside (tables with borders).
    lines: usize,
}

struct Open {
    node: usize,
    loc: Option<Location>,
}

struct Walker {
    nodes: Vec<Node>,
    stack: Vec<Open>,
    /// Text area per page: min and max x of the text.
    extents: Vec<(f64, f64)>,
    /// Characters set at each text size (tenths of a point): the most used
    /// one is the body text.
    sizes: std::collections::HashMap<i64, usize>,
    /// The text of each page, for annotations.
    texts: Vec<PageText>,
}

impl Walker {
    fn top(&self) -> usize {
        self.stack.last().map(|o| o.node).unwrap_or(0)
    }

    fn push(&mut self, kind: Kind, loc: Option<Location>) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node { kind, children: vec![], lines: 0 });
        let parent = self.top();
        self.nodes[parent].children.push(Child::Node(id));
        self.stack.push(Open { node: id, loc });
        id
    }

    /// Opens a tag that doesn't become a node of its own.
    fn transparent(&mut self, loc: Option<Location>) {
        let node = self.top();
        self.stack.push(Open { node, loc });
    }

    fn close(&mut self, loc: Location) {
        if let Some(i) = self.stack.iter().rposition(|o| o.loc == Some(loc)) {
            self.stack.remove(i);
        }
    }

    fn close_node(&mut self, node: usize) {
        if let Some(i) = self.stack.iter().rposition(|o| o.node == node && o.loc.is_none()) {
            self.stack.remove(i);
        }
    }

    fn inside(&self, f: impl Fn(&Kind) -> bool) -> bool {
        self.stack.iter().any(|o| f(&self.nodes[o.node].kind))
    }

    fn add(&mut self, child: Child) {
        let top = self.top();
        self.nodes[top].children.push(child);
    }

    fn walk(&mut self, frame: &Frame, origin: Point, page: usize) {
        for (pos, item) in frame.items() {
            let p = origin + *pos;
            match item {
                FrameItem::Group(group) => {
                    let ts = group.transform;
                    let inner = p + Point::new(ts.tx, ts.ty);
                    let boxed = if self.inside(|k| matches!(k, Kind::Equation { .. } | Kind::Raw { .. })) {
                        None
                    } else {
                        detect_box(&group.frame, inner)
                    };
                    let id = boxed.map(|kind| {
                        let id = self.push(kind, None);
                        self.stack.last_mut().unwrap().loc = None;
                        id
                    });
                    self.walk(&group.frame, inner, page);
                    if let Some(id) = id {
                        self.close_node(id);
                    }
                }
                FrameItem::Text(text) => {
                    let start = self.texts[page].text(&text.text, p.y.to_pt(), text.size.to_pt());
                    if self.inside(|k| matches!(k, Kind::Artifact)) {
                        continue;
                    }
                    let src = Src { page: page as u32, start: start as u32, len: visible_units(&text.text) as u32, exact: true };
                    let leaf = leaf(text, p, page, src);
                    if !self.inside(|k| matches!(k, Kind::Equation { .. })) && page < self.extents.len() {
                        let e = &mut self.extents[page];
                        e.0 = e.0.min(leaf.x);
                        e.1 = e.1.max(leaf.x + leaf.width);
                        *self.sizes.entry((leaf.size * 10.0).round() as i64).or_default() += leaf.text.chars().count();
                    }
                    self.add(Child::Text(leaf));
                }
                FrameItem::Shape(shape, _) => {
                    if self.inside(|k| matches!(k, Kind::Artifact | Kind::Equation { .. })) {
                        continue;
                    }
                    if let Geometry::Line(d) = &shape.geometry {
                        let in_table = self.stack.iter().rev().find(|o| matches!(self.nodes[o.node].kind, Kind::Table | Kind::Grid));
                        if let Some(t) = in_table {
                            let t = t.node;
                            self.nodes[t].lines += 1;
                            continue;
                        }
                        let horizontal = d.y.to_pt().abs() < 0.5 && d.x.to_pt() > 60.0;
                        if horizontal && !self.inside(|k| matches!(k, Kind::Figure | Kind::Par | Kind::Heading(_))) {
                            self.add(Child::Rule);
                        }
                    }
                }
                FrameItem::Image(image, size, _) => {
                    self.texts[page].image();
                    if self.inside(|k| matches!(k, Kind::Artifact)) {
                        continue;
                    }
                    match image.kind() {
                        ImageKind::Raster(raster) => {
                            let img = raster.dynamic();
                            let max = 480u32;
                            let img = if img.width() > max {
                                let h = (img.height() as f64 * max as f64 / img.width() as f64).round().max(1.0) as u32;
                                img.resize(max, h, image::imageops::FilterType::Triangle)
                            } else {
                                (**img).clone()
                            };
                            self.add(Child::Image { pixels: Arc::new(img.to_rgba8()), width_pt: size.x.to_pt() });
                        }
                        _ => self.add(Child::Svg),
                    }
                }
                FrameItem::Link(..) => {}
                FrameItem::Tag(Tag::Start(content, _)) => self.start(content),
                FrameItem::Tag(Tag::End(loc, ..)) => self.close(*loc),
            }
        }
    }

    fn start(&mut self, c: &Content) {
        let loc = c.location();
        let kind = match c.elem().name() {
            "par" => Some(Kind::Par),
            "heading" => {
                let level = c.to_packed::<HeadingElem>().map(|h| h.resolve_level(StyleChain::default()).get()).unwrap_or(1);
                Some(Kind::Heading(level))
            }
            "title" => Some(Kind::Heading(0)),
            "strong" => Some(Kind::Strong),
            "emph" => Some(Kind::Emph),
            "link" => Some(Kind::Link),
            "equation" => c.to_packed::<EquationElem>().map(|eq| Kind::Equation {
                block: eq.block.get(StyleChain::default()),
                body: eq.body.clone(),
            }),
            "list" | "enum" => Some(Kind::List),
            "pdf-marker-tag" => {
                if self.inside(|k| matches!(k, Kind::List)) {
                    Some(Kind::Marker)
                } else {
                    None
                }
            }
            "table" => Some(Kind::Table),
            "grid" => Some(Kind::Grid),
            "cell" => {
                let int = |n: &str| match c.get_by_name(n) {
                    Ok(Value::Int(i)) => Some(i.max(0) as usize),
                    _ => None,
                };
                Some(Kind::Cell { x: int("x").unwrap_or(0), y: int("y").unwrap_or(0), colspan: int("colspan").unwrap_or(1).max(1) })
            }
            "raw" => Some(Kind::Raw { block: matches!(c.get_by_name("block"), Ok(Value::Bool(true))) }),
            "line" if self.inside(|k| matches!(k, Kind::Raw { .. })) => Some(Kind::RawLine),
            "figure" => Some(Kind::Figure),
            "caption" => Some(Kind::Caption),
            "artifact" => Some(Kind::Artifact),
            "image" => Some(Kind::Image {
                alt: match c.get_by_name("alt") {
                    Ok(Value::Str(s)) => Some(s.to_string()),
                    _ => None,
                },
            }),
            "super" => Some(Kind::Super),
            "sub" => Some(Kind::Sub),
            "underline" => Some(Kind::Underline),
            "strike" => Some(Kind::Strike),
            "highlight" => Some(Kind::Highlight),
            "outline" => Some(Kind::Outline),
            _ => None,
        };
        match kind {
            Some(kind) => {
                self.push(kind, loc);
            }
            None => self.transparent(loc),
        }
    }
}

fn color_of(paint: &Paint) -> Option<Rgb> {
    match paint {
        Paint::Solid(color) => {
            let [r, g, b, _] = color.to_vec4_u8();
            Some(Rgb(r, g, b))
        }
        _ => None,
    }
}

/// Black and near-black are the default text color.
fn text_color(paint: &Paint) -> Option<Rgb> {
    let c = color_of(paint)?;
    let max = c.0.max(c.1).max(c.2) as i32;
    let min = c.0.min(c.1).min(c.2) as i32;
    if max < 60 && max - min < 25 { None } else { Some(c) }
}

fn leaf(text: &TextItem, p: Point, page: usize, src: Src) -> Leaf {
    let info = text.font.font().info();
    Leaf {
        text: text.text.to_string(),
        x: p.x.to_pt(),
        y: p.y.to_pt(),
        width: text.width().to_pt(),
        size: text.size.to_pt(),
        color: text_color(&text.fill),
        bold: info.variant.weight.to_number() >= 600,
        italic: info.variant.style != FontStyle::Normal,
        mono: info.flags.contains(typst::text::FontFlags::MONOSPACE) || info.family.to_lowercase().contains("mono"),
        page,
        src,
    }
}

/// A group drawn with a background, a full border or a bar on the left.
fn detect_box(frame: &Frame, origin: Point) -> Option<Kind> {
    let (w, h) = (frame.width().to_pt(), frame.height().to_pt());
    if w < 24.0 || h < 6.0 {
        return None;
    }
    let mut fill = None;
    let mut border = None;
    let mut bar = None;
    for (pos, item) in frame.items().take(6) {
        let FrameItem::Shape(shape, _) = item else { continue };
        let (x, y) = (pos.x.to_pt(), pos.y.to_pt());
        match &shape.geometry {
            Geometry::Rect(size) => {
                if x.abs() < 2.0 && y.abs() < 2.0 && size.x.to_pt() >= 0.9 * w && size.y.to_pt() >= 0.85 * h {
                    fill = shape.fill.as_ref().and_then(color_of).or(fill);
                    border = shape.stroke.as_ref().and_then(|s| color_of(&s.paint)).or(border);
                }
            }
            Geometry::Curve(curve) => {
                let bbox = curve.bbox(None);
                let (bw, bh) = (bbox.size().x.to_pt(), bbox.size().y.to_pt());
                if bw <= 6.0 && bh >= 0.7 * h && x < 3.0 {
                    // A thin stroke on one side, drawn as a shape.
                    bar = shape.fill.as_ref().and_then(color_of).or_else(|| shape.stroke.as_ref().and_then(|s| color_of(&s.paint)));
                    continue;
                }
                if x.abs() < 2.0 && y.abs() < 2.0 && bw >= 0.9 * w && bh >= 0.85 * h {
                    if shape.fill.is_some() {
                        fill = shape.fill.as_ref().and_then(color_of).or(fill);
                    }
                    if let Some(s) = &shape.stroke {
                        if shape.fill.is_none() || border.is_none() {
                            border = color_of(&s.paint).or(border);
                        }
                    }
                }
            }
            Geometry::Line(d) => {
                let vertical = d.x.to_pt().abs() < 0.5 && d.y.to_pt().abs() >= 0.7 * h;
                if vertical && x < 3.0 {
                    bar = shape.stroke.as_ref().and_then(|s| color_of(&s.paint));
                }
            }
        }
    }
    // White on white is no box.
    if let Some(f) = fill {
        if f.0 > 250 && f.1 > 250 && f.2 > 250 && border.is_none() && bar.is_none() {
            fill = None;
        }
    }
    if fill.is_none() && border.is_none() && bar.is_none() {
        return None;
    }
    // A full border plus a separate left bar: keep the bar.
    if bar.is_some() && border.is_some() && fill.is_none() {
        border = None;
    }
    Some(Kind::Boxed { fill, bar, border, x0: origin.x.to_pt(), x1: origin.x.to_pt() + w })
}

// ------------------------------------------------------------------ to blocks

pub fn extract(doc: &PagedDocument) -> Doc {
    let pages = doc.pages();
    let mut w = Walker {
        nodes: vec![Node { kind: Kind::Root, children: vec![], lines: 0 }],
        stack: vec![],
        extents: vec![(f64::MAX, f64::MIN); pages.len()],
        sizes: Default::default(),
        texts: vec![PageText::default(); pages.len()],
    };
    for (i, page) in pages.iter().enumerate() {
        if i > 0 {
            w.nodes[0].children.push(Child::Page(i + 1));
        }
        w.walk(&page.frame, Point::zero(), i);
    }
    // The text area: the page minus its margins, taken as equal on both
    // sides (the left one is where the leftmost text starts).
    let text_width = pages
        .iter()
        .zip(&w.extents)
        .filter(|(_, e)| e.0 < e.1)
        .map(|(page, e)| {
            let page_w = page.frame.width().to_pt();
            let area = page_w - 2.0 * e.0;
            if area > (e.1 - e.0) * 0.98 { area } else { e.1 - e.0 }
        })
        .fold(0.0, f64::max);
    let body_size = w.sizes.iter().max_by_key(|(_, n)| **n).map_or(11.0, |(s, _)| *s as f64 / 10.0);
    let cx = Ctx { nodes: &w.nodes, extents: &w.extents, body_size };
    let blocks = cx.blocks(0, None);
    let page_text = w.texts.into_iter().map(|t| t.units).collect();
    Doc { blocks, pages: pages.len(), text_width: if text_width > 0.0 { text_width } else { 450.0 }, page_text }
}

struct Ctx<'a> {
    nodes: &'a [Node],
    extents: &'a [(f64, f64)],
    /// Size of the body text, in points.
    body_size: f64,
}

/// A piece of inline content with its position, before lines are rebuilt.
#[derive(Clone, Debug)]
struct Piece {
    spans: Vec<Span>,
    x: f64,
    y: f64,
    width: f64,
    size: f64,
    page: usize,
    /// Keep exactly as is (inline formulas, code).
    atomic: bool,
    /// The formula, for an inline equation.
    formula: Option<Content>,
}

#[derive(Clone, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    highlight: bool,
    sup: bool,
    sub: bool,
    mono: bool,
}

impl<'a> Ctx<'a> {
    fn kind(&self, id: usize) -> &Kind {
        &self.nodes[id].kind
    }

    /// Blocks of a container node. `bounds` is the horizontal extent used to
    /// tell centered text (the page's text area when `None`).
    fn blocks(&self, id: usize, bounds: Option<(f64, f64)>) -> Vec<Block> {
        let mut out = Vec::new();
        let mut pending: Vec<Piece> = Vec::new();
        let children = &self.nodes[id].children;
        for (i, child) in children.iter().enumerate() {
            match child {
                Child::Text(leaf) => pending.push(self.piece(leaf, &InlineStyle::default())),
                Child::Node(n) if self.is_inline(*n) || self.inline_box(*n, pending.last(), children.get(i + 1)) => {
                    self.inline(*n, &InlineStyle::default(), &mut pending, &mut out);
                }
                Child::Node(n) => {
                    self.flush(&mut pending, &mut out, bounds, TextKind::Para);
                    self.block(*n, bounds, &mut out);
                }
                Child::Image { pixels, width_pt } => {
                    self.flush(&mut pending, &mut out, bounds, TextKind::Para);
                    out.push(Block::Image { pixels: pixels.clone(), width_pt: *width_pt, alt: self.alt_of(id) });
                }
                Child::Svg => {
                    self.flush(&mut pending, &mut out, bounds, TextKind::Para);
                    out.push(Block::Placeholder(self.alt_of(id).unwrap_or_else(|| "Vector image".into())));
                }
                Child::Rule => {
                    self.flush(&mut pending, &mut out, bounds, TextKind::Para);
                    out.push(Block::Rule);
                }
                Child::Page(n) => {
                    self.flush(&mut pending, &mut out, bounds, TextKind::Para);
                    out.push(Block::Page(*n));
                }
            }
        }
        self.flush(&mut pending, &mut out, bounds, TextKind::Para);
        out
    }

    fn alt_of(&self, id: usize) -> Option<String> {
        match self.kind(id) {
            Kind::Image { alt } => alt.clone(),
            _ => None,
        }
    }

    fn is_inline(&self, id: usize) -> bool {
        match self.kind(id) {
            Kind::Strong | Kind::Emph | Kind::Link | Kind::Super | Kind::Sub | Kind::Underline | Kind::Strike | Kind::Highlight => true,
            Kind::Equation { block, .. } => !block,
            Kind::Raw { block } => !block,
            Kind::Image { .. } => false,
            // Boxes inside a paragraph are handled by `inline`.
            Kind::Boxed { .. } => false,
            _ => false,
        }
    }

    /// A box with a background inside a line of text (a badge, a tag):
    /// one line high, and on the same baseline as the text around it, or small.
    fn inline_box(&self, id: usize, prev: Option<&Piece>, next: Option<&Child>) -> bool {
        let Kind::Boxed { x0, x1, .. } = self.kind(id) else { return false };
        if !self.has_no_blocks(id) {
            return false;
        }
        let leaves = self.leaves(id);
        let Some(first) = leaves.first() else { return false };
        let size = leaves.iter().map(|l| l.size).fold(0.0, f64::max);
        let (ymin, ymax) = leaves.iter().fold((f64::MAX, f64::MIN), |(a, b), l| (a.min(l.y), b.max(l.y)));
        if ymax - ymin > 0.5 * size {
            return false;
        }
        let near = |y: f64, page: usize| page == first.page && (y - first.y).abs() < 0.6 * size.max(4.0);
        if prev.map(|p| near(p.y, p.page)).unwrap_or(false) {
            return true;
        }
        let next_leaf = match next {
            Some(Child::Text(l)) => Some(l),
            Some(Child::Node(n)) => self.leaves(*n).into_iter().next(),
            _ => None,
        };
        if next_leaf.map(|l| near(l.y, l.page)).unwrap_or(false) {
            return true;
        }
        let page_width = self.extents.get(first.page).map(|e| e.1 - e.0).unwrap_or(400.0);
        x1 - x0 < 0.3 * page_width
    }

    fn has_no_blocks(&self, id: usize) -> bool {
        self.nodes[id].children.iter().all(|c| match c {
            Child::Node(n) => self.is_inline(*n) || matches!(self.kind(*n), Kind::Par),
            Child::Text(_) => true,
            _ => false,
        })
    }

    fn leaves(&self, id: usize) -> Vec<&Leaf> {
        let mut out = Vec::new();
        fn go<'b>(cx: &'b Ctx, id: usize, out: &mut Vec<&'b Leaf>) {
            for c in &cx.nodes[id].children {
                match c {
                    Child::Text(l) => out.push(l),
                    Child::Node(n) => go(cx, *n, out),
                    _ => {}
                }
            }
        }
        go(self, id, &mut out);
        out
    }

    fn piece(&self, leaf: &Leaf, st: &InlineStyle) -> Piece {
        let style = Style {
            fg: leaf.color,
            bold: leaf.bold || st.bold,
            italic: leaf.italic || st.italic,
            underline: st.underline,
            strike: st.strike,
            mono: leaf.mono || st.mono,
            bg: if st.highlight { Some(Rgb(255, 236, 140)) } else { None },
            ..Default::default()
        };
        let mut text = leaf.text.clone();
        if st.sup {
            text = math::superscript(&text).unwrap_or_else(|| format!("^{text}"));
        } else if st.sub {
            text = math::subscript(&text).unwrap_or_else(|| format!("_{text}"));
        }
        Piece { spans: vec![Span::new(text, style).with_src(Some(leaf.src))], x: leaf.x, y: leaf.y, width: leaf.width, size: leaf.size, page: leaf.page, atomic: false, formula: None }
    }

    /// Inline content: text, emphasis, links, inline formulas.
    fn inline(&self, id: usize, st: &InlineStyle, pending: &mut Vec<Piece>, out: &mut Vec<Block>) {
        let mut st = st.clone();
        match self.kind(id) {
            Kind::Strong => st.bold = true,
            Kind::Emph => st.italic = true,
            Kind::Link | Kind::Underline => st.underline = true,
            Kind::Strike => st.strike = true,
            Kind::Highlight => st.highlight = true,
            Kind::Super => st.sup = true,
            Kind::Sub => st.sub = true,
            Kind::Raw { .. } => st.mono = true,
            Kind::Equation { body, .. } => {
                let leaves = self.leaves(id);
                if let Some(first) = leaves.iter().max_by(|a, b| a.size.total_cmp(&b.size)) {
                    let x0 = leaves.iter().map(|l| l.x).fold(f64::MAX, f64::min);
                    let x1 = leaves.iter().map(|l| l.x + l.width).fold(f64::MIN, f64::max);
                    let mut spans = math::inline(body);
                    let src = whole(&leaves);
                    for s in &mut spans {
                        s.style.bold |= st.bold;
                        s.src = src;
                    }
                    pending.push(Piece { spans, x: x0, y: first.y, width: x1 - x0, size: first.size, page: first.page, atomic: true, formula: Some(body.clone()) });
                }
                return;
            }
            Kind::Boxed { fill, .. } => {
                let start = pending.len();
                for c in &self.nodes[id].children {
                    self.inline_child(c, &st, pending, out);
                }
                if let Some(f) = fill {
                    for p in &mut pending[start..] {
                        for s in &mut p.spans {
                            s.style.bg = Some(*f);
                        }
                    }
                }
                return;
            }
            _ => {}
        }
        for c in &self.nodes[id].children {
            self.inline_child(c, &st, pending, out);
        }
    }

    fn inline_child(&self, c: &Child, st: &InlineStyle, pending: &mut Vec<Piece>, out: &mut Vec<Block>) {
        match c {
            Child::Text(leaf) => pending.push(self.piece(leaf, st)),
            Child::Node(n) => self.inline(*n, st, pending, out),
            Child::Image { pixels, width_pt } => out.push(Block::Image { pixels: pixels.clone(), width_pt: *width_pt, alt: None }),
            _ => {}
        }
    }

    fn block(&self, id: usize, bounds: Option<(f64, f64)>, out: &mut Vec<Block>) {
        match self.kind(id).clone() {
            Kind::Par => out.extend(self.blocks(id, bounds)),
            Kind::Heading(level) => {
                let mut pending = Vec::new();
                let mut extra = Vec::new();
                for c in &self.nodes[id].children {
                    self.inline_child(c, &InlineStyle::default(), &mut pending, &mut extra);
                }
                let lines = self.lines(&pending, None, Align::Left);
                if !lines.is_empty() {
                    let align = self.alignment(&pending, bounds);
                    out.push(Block::Text { kind: TextKind::Heading(level), lines: vec![join_lines(lines)], align });
                }
                out.extend(extra);
            }
            Kind::Equation { body, block: true } => {
                let (rows, baseline) = math::display(&body);
                let number = self
                    .leaves(id)
                    .iter()
                    .rev()
                    .find(|l| {
                        let t = l.text.trim();
                        t.starts_with('(') && t.ends_with(')') && t.len() <= 12
                    })
                    .map(|l| l.text.trim().to_string());
                let src = whole(&self.leaves(id));
                out.push(Block::Math { rows: with_src(rows, src), baseline, number, linear: with_src(vec![math::inline(&body)], src).remove(0) });
            }
            Kind::List => out.push(self.list(id)),
            Kind::Table | Kind::Grid => {
                let mut cells = Vec::new();
                self.cells(id, &mut cells);
                if cells.is_empty() {
                    out.extend(self.blocks(id, bounds));
                    return;
                }
                let columns = cells.iter().map(|c| c.x + c.colspan).max().unwrap_or(1);
                let bordered = matches!(self.kind(id), Kind::Table) && self.nodes[id].lines > 0;
                if columns == 1 && !bordered {
                    for c in cells {
                        out.extend(c.blocks);
                    }
                } else {
                    out.push(Block::Table { cells, columns, bordered });
                }
            }
            Kind::Raw { .. } => out.push(self.code(id)),
            Kind::Figure => {
                let has_content = self.nodes[id].children.iter().any(|c| match c {
                    Child::Node(n) => !matches!(self.kind(*n), Kind::Caption),
                    Child::Text(_) | Child::Image { .. } | Child::Svg => true,
                    _ => false,
                });
                let blocks = self.blocks(id, bounds);
                if !has_content {
                    out.push(Block::Placeholder("Drawn figure".into()));
                }
                out.extend(blocks);
            }
            Kind::Caption => {
                let mut pending = Vec::new();
                let mut extra = Vec::new();
                for c in &self.nodes[id].children {
                    self.inline_child(c, &InlineStyle::default(), &mut pending, &mut extra);
                }
                let lines = self.lines(&pending, None, Align::Left);
                if !lines.is_empty() {
                    out.push(Block::Text { kind: TextKind::Caption, lines: vec![join_lines(lines)], align: Align::Center });
                }
            }
            Kind::Boxed { fill, bar, border, .. } => {
                let leaves = self.leaves(id);
                let x0 = leaves.iter().map(|l| l.x).fold(f64::MAX, f64::min);
                let x1 = leaves.iter().map(|l| l.x + l.width).fold(f64::MIN, f64::max);
                let blocks = self.blocks(id, if x0 < x1 { Some((x0, x1)) } else { None });
                if blocks.is_empty() {
                    return;
                }
                out.push(Block::Boxed { fill, bar, border, blocks });
            }
            Kind::Image { alt } => {
                let mut blocks = self.blocks(id, bounds);
                for b in &mut blocks {
                    if let Block::Image { alt: a, .. } = b {
                        if a.is_none() {
                            *a = alt.clone();
                        }
                    }
                }
                out.extend(blocks);
            }
            Kind::Artifact => {}
            Kind::Outline => out.extend(self.blocks(id, bounds)),
            _ => out.extend(self.blocks(id, bounds)),
        }
    }

    /// A list: markers and bodies come in pairs.
    fn list(&self, id: usize) -> Block {
        let mut markers: Vec<usize> = Vec::new();
        fn collect(cx: &Ctx, id: usize, out: &mut Vec<usize>) {
            for c in &cx.nodes[id].children {
                if let Child::Node(n) = c {
                    match cx.kind(*n) {
                        Kind::Marker => out.push(*n),
                        Kind::List => {}
                        _ => collect(cx, *n, out),
                    }
                }
            }
        }
        collect(self, id, &mut markers);
        let mut items = Vec::new();
        let mut i = 0;
        while i < markers.len() {
            let label = markers[i];
            let body = markers.get(i + 1).copied();
            let marker: Line = self.leaves(label).iter().map(|l| Span::new(l.text.clone(), Style { fg: l.color, bold: l.bold, ..Default::default() }).with_src(Some(l.src))).collect();
            let blocks = body.map(|b| self.blocks(b, None)).unwrap_or_default();
            items.push(ListItem { marker, blocks });
            i += 2;
        }
        Block::List { items }
    }

    fn cells(&self, id: usize, out: &mut Vec<TableCell>) {
        for c in &self.nodes[id].children {
            if let Child::Node(n) = c {
                match self.kind(*n) {
                    Kind::Cell { x, y, colspan } => {
                        let leaves = self.leaves(*n);
                        let x0 = leaves.iter().map(|l| l.x).fold(f64::MAX, f64::min);
                        let x1 = leaves.iter().map(|l| l.x + l.width).fold(f64::MIN, f64::max);
                        let bounds = if x0 < x1 { Some((x0, x1)) } else { None };
                        out.push(TableCell { x: *x, y: *y, colspan: *colspan, blocks: self.blocks(*n, bounds) })
                    }
                    Kind::Table | Kind::Grid => {}
                    _ => self.cells(*n, out),
                }
            }
        }
    }

    fn code(&self, id: usize) -> Block {
        let mut lines = Vec::new();
        let mut line_nodes = Vec::new();
        fn find(cx: &Ctx, id: usize, out: &mut Vec<usize>) {
            for c in &cx.nodes[id].children {
                if let Child::Node(n) = c {
                    if matches!(cx.kind(*n), Kind::RawLine) {
                        out.push(*n);
                    } else {
                        find(cx, *n, out);
                    }
                }
            }
        }
        find(self, id, &mut line_nodes);
        if line_nodes.is_empty() {
            line_nodes.push(id);
        }
        for n in line_nodes {
            let mut line: Line = Vec::new();
            for l in self.leaves(n) {
                line.push(Span::new(l.text.clone(), Style { fg: l.color, bold: l.bold, italic: l.italic, mono: true, ..Default::default() }).with_src(Some(l.src)));
            }
            lines.push(line);
        }
        Block::Code { lines }
    }

    /// Loose inline pieces become paragraphs: split where the vertical gap
    /// or the text size says a new paragraph starts.
    fn flush(&self, pending: &mut Vec<Piece>, out: &mut Vec<Block>, bounds: Option<(f64, f64)>, kind: TextKind) {
        if pending.is_empty() {
            return;
        }
        let pieces = std::mem::take(pending);
        let mut groups: Vec<Vec<Piece>> = vec![vec![]];
        let mut prev: Option<&Piece> = None;
        for p in &pieces {
            if let Some(q) = prev {
                let new_line = p.page != q.page || (p.y - q.y).abs() > 0.55 * p.size.max(q.size);
                let gap = p.y - q.y;
                let size_jump = (p.size / q.size).max(q.size / p.size) > 1.25 && !p.atomic && !q.atomic;
                if p.page == q.page && new_line && (gap > 1.75 * p.size.max(q.size) || size_jump || gap < -1.0) {
                    groups.push(vec![]);
                }
            }
            groups.last_mut().unwrap().push(p.clone());
            prev = Some(p);
        }
        for g in groups.into_iter().filter(|g| !g.is_empty()) {
            let align = self.alignment(&g, bounds);
            // A formula alone on its line, centered: shown like a displayed one.
            let formulas: Vec<&Piece> = g.iter().filter(|p| p.formula.is_some()).collect();
            let only_formula = formulas.len() == 1
                && g.iter().all(|p| p.formula.is_some() || p.spans.iter().all(|s| s.text.trim().is_empty()));
            if only_formula && align == Align::Center {
                let body = formulas[0].formula.as_ref().unwrap();
                let src = formulas[0].spans.iter().find_map(|s| s.src);
                let (rows, baseline) = math::display(body);
                out.push(Block::Math { rows: with_src(rows, src), baseline, number: None, linear: with_src(vec![math::inline(body)], src).remove(0) });
                continue;
            }
            let lines = self.lines(&g, bounds, align);
            let lines: Vec<Line> = lines.into_iter().filter(|l| !line_text(l).trim().is_empty()).collect();
            if lines.is_empty() {
                continue;
            }
            // Bold text on its own, larger than the body: a heading made by
            // hand (a title, or a "Chapter 3" line set with #text), shown
            // and listed in the contents like a real one.
            let size = g.iter().map(|p| p.size).fold(0.0, f64::max);
            let all_bold = g.iter().all(|p| p.spans.iter().all(|s| s.style.bold || s.text.trim().is_empty()));
            let kind = match kind {
                TextKind::Para if all_bold && lines.len() <= 2 && size >= 13.0 => TextKind::Heading(0),
                // Clearly larger: a section; a little larger: a part of one.
                TextKind::Para if all_bold && lines.len() <= 2 && size >= self.body_size * 1.25 => TextKind::Heading(2),
                TextKind::Para if all_bold && lines.len() <= 2 && size >= self.body_size * 1.15 => TextKind::Heading(3),
                k => k,
            };
            out.push(Block::Text { kind, lines, align });
        }
    }

    /// Visual lines rebuilt from positions, then joined into hard lines.
    /// A line ended by the layout is full: the next line's first word would
    /// not have fit after it. Otherwise the author broke it on purpose.
    fn lines(&self, pieces: &[Piece], bounds: Option<(f64, f64)>, align: Align) -> Vec<Line> {
        struct Visual {
            line: Line,
            x0: f64,
            x1: f64,
            page: usize,
            size: f64,
            first_word: f64,
        }
        let mut visual: Vec<Visual> = Vec::new();
        let mut prev: Option<&Piece> = None;
        for p in pieces {
            let new_line = match prev {
                None => true,
                Some(q) => p.page != q.page || (p.y - q.y).abs() > 0.55 * p.size.max(q.size) || p.x + 1.0 < q.x,
            };
            if new_line {
                visual.push(Visual { line: vec![], x0: p.x, x1: p.x + p.width, page: p.page, size: p.size, first_word: first_word_width(p) });
            } else if let Some(q) = prev {
                let gap = p.x - (q.x + q.width);
                let line = &visual.last().unwrap().line;
                let ends_space = line.last().map(|s| s.text.ends_with(char::is_whitespace)).unwrap_or(true);
                let starts_space = p.spans.first().map(|s| s.text.starts_with(char::is_whitespace)).unwrap_or(false);
                if gap > 0.18 * p.size && !ends_space && !starts_space {
                    visual.last_mut().unwrap().line.push(Span::plain(" "));
                }
            }
            let entry = visual.last_mut().unwrap();
            entry.line.extend(p.spans.iter().cloned());
            entry.x1 = entry.x1.max(p.x + p.width);
            entry.size = entry.size.max(p.size);
            prev = Some(p);
        }
        for v in &mut visual {
            collapse_leaders(&mut v.line);
        }
        let mut out: Vec<Line> = Vec::new();
        let mut current: Line = Vec::new();
        let count = visual.len();
        for i in 0..count {
            let v = &visual[i];
            let line = trim_line(v.line.clone());
            if current.is_empty() {
                current = line;
            } else {
                join_into(&mut current, line);
            }
            if i + 1 < count {
                let next = &visual[i + 1];
                let (left, right) = match bounds {
                    Some(b) => b,
                    None => self.extents.get(v.page).copied().unwrap_or((v.x0, v.x1)),
                };
                let room = match align {
                    Align::Center => (right - left) - (v.x1 - v.x0),
                    Align::Right => v.x0 - left,
                    Align::Left => right - v.x1,
                };
                let needed = 0.25 * v.size + next.first_word;
                let forced = next.page == v.page && room > needed + 1.0;
                if forced {
                    out.push(std::mem::take(&mut current));
                }
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
        out
    }

    fn alignment(&self, pieces: &[Piece], bounds: Option<(f64, f64)>) -> Align {
        let Some(first) = pieces.first() else { return Align::Left };
        let (b0, b1) = bounds.unwrap_or_else(|| self.extents.get(first.page).copied().unwrap_or((0.0, 0.0)));
        if b1 <= b0 {
            return Align::Left;
        }
        let width = b1 - b0;
        // Lines: min x and max x.
        let mut lines: Vec<(f64, f64)> = Vec::new();
        let mut prev: Option<&Piece> = None;
        for p in pieces {
            let new_line = prev.map(|q| (p.y - q.y).abs() > 0.55 * p.size.max(q.size) || p.page != q.page).unwrap_or(true);
            if new_line {
                lines.push((p.x, p.x + p.width));
            } else {
                let l = lines.last_mut().unwrap();
                l.0 = l.0.min(p.x);
                l.1 = l.1.max(p.x + p.width);
            }
            prev = Some(p);
        }
        let center = (b0 + b1) / 2.0;
        let centered = lines.iter().all(|(a, b)| ((a + b) / 2.0 - center).abs() < 0.05 * width + 2.0)
            && lines.iter().any(|(a, _)| a - b0 > 0.08 * width);
        if centered {
            return Align::Center;
        }
        let right = lines.iter().all(|(a, b)| (b1 - b).abs() < 3.0 && a - b0 > 0.3 * width);
        if right {
            return Align::Right;
        }
        Align::Left
    }
}

/// Width of the first word of a piece, in points (estimated from its share of characters).
/// The range of the page text a group of pieces of text covers, as a whole.
fn whole(leaves: &[&Leaf]) -> Option<Src> {
    let first = leaves.first()?;
    let on_page = leaves.iter().filter(|l| l.page == first.page);
    let start = on_page.clone().map(|l| l.src.start).min()?;
    let end = on_page.map(|l| l.src.end()).max()?;
    Some(Src { page: first.src.page, start, len: end - start, exact: false })
}

fn with_src(mut rows: Vec<Line>, src: Option<Src>) -> Vec<Line> {
    for s in rows.iter_mut().flatten() {
        if !s.text.trim().is_empty() {
            s.src = src;
        }
    }
    rows
}

fn first_word_width(p: &Piece) -> f64 {
    if p.atomic {
        return p.width;
    }
    let text: String = p.spans.iter().map(|s| s.text.as_str()).collect();
    let total = text.chars().count().max(1);
    let lead = text.chars().take_while(|c| c.is_whitespace()).count();
    let word = text.chars().skip(lead).take_while(|c| !c.is_whitespace()).count();
    p.width * word as f64 / total as f64
}

fn line_text(line: &[Span]) -> String {
    crate::model::line_text(line)
}

fn trim_line(mut line: Line) -> Line {
    while line.first().map(|s| s.text.trim().is_empty() && !s.style.math).unwrap_or(false) {
        line.remove(0);
    }
    if let Some(first) = line.first_mut() {
        if !first.style.math {
            first.text = first.text.trim_start().to_string();
        }
    }
    while line.last().map(|s| s.text.trim().is_empty() && !s.style.math).unwrap_or(false) {
        line.pop();
    }
    if let Some(last) = line.last_mut() {
        if !last.style.math {
            last.text = last.text.trim_end().to_string();
        }
    }
    line
}

/// Joins the next visual line, undoing hyphenation at the line end.
fn join_into(current: &mut Line, next: Line) {
    let ends_hyphen = current.last().map(|s| s.text.ends_with('-') || s.text.ends_with('\u{2010}') || s.text.ends_with('\u{ad}')).unwrap_or(false);
    let starts_lower = next.first().and_then(|s| s.text.chars().next()).map(|c| c.is_lowercase()).unwrap_or(false);
    if ends_hyphen && starts_lower {
        let last = current.last_mut().unwrap();
        last.text.pop();
    } else {
        current.push(Span::plain(" "));
    }
    current.extend(next);
}

fn join_lines(lines: Vec<Line>) -> Line {
    let mut out = Vec::new();
    for l in lines {
        if out.is_empty() {
            out = l;
        } else {
            join_into(&mut out, l);
        }
    }
    out
}

/// Dot leaders (". . . . ." in a table of contents) become a short ellipsis.
fn collapse_leaders(line: &mut Line) {
    let mut out: Line = Vec::new();
    let mut run: Vec<Span> = Vec::new();
    let flush = |run: &mut Vec<Span>, out: &mut Line| {
        let dots: usize = run.iter().map(|s| s.text.chars().filter(|&c| c == '.').count()).sum();
        if dots >= 4 {
            out.push(Span::new(" … ", Style { dim: true, ..Default::default() }));
        } else {
            out.append(run);
        }
        run.clear();
    };
    for s in line.drain(..) {
        let t = s.text.trim();
        if !t.is_empty() && t.chars().all(|c| c == '.' || c == ' ') && !s.style.math {
            run.push(s);
            continue;
        }
        flush(&mut run, &mut out);
        out.push(s);
    }
    flush(&mut run, &mut out);
    *line = out;
}

