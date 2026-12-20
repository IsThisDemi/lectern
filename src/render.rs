//! Blocks laid out for a terminal of a given width.
//!
//! The result is a list of lines whose spans carry final colors: the
//! document's colors adapted to the terminal's background.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use lectern::color::{Theme, mix};
use lectern::model::{Align, Block, Doc, Line, ListItem, Rgb, Span, Src, Style, TableCell, TextKind};
use lectern::pagetext::{is_visible, visible_units};

pub struct Anchor {
    pub line: usize,
    pub level: usize,
    pub title: String,
}

#[derive(Default)]
pub struct Rendered {
    pub lines: Vec<Line>,
    pub headings: Vec<Anchor>,
    /// First line of each page.
    pub pages: Vec<(usize, usize)>,
}

impl Rendered {
    fn blank(&mut self) {
        self.lines.push(Vec::new());
    }

    fn append(&mut self, other: Rendered) {
        let off = self.lines.len();
        self.headings.extend(other.headings.into_iter().map(|mut a| {
            a.line += off;
            a
        }));
        self.pages.extend(other.pages.into_iter().map(|(l, p)| (l + off, p)));
        self.lines.extend(other.lines);
    }

    /// Lines changed one by one, anchors kept.
    fn map_lines(mut self, f: impl FnMut(Line) -> Line) -> Rendered {
        self.lines = self.lines.into_iter().map(f).collect();
        self
    }
}

pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

pub fn line_width(l: &[Span]) -> usize {
    l.iter().map(|s| width(&s.text)).sum()
}

fn push(line: &mut Line, text: &str, style: &Style) {
    push_src(line, text, style, None);
}

/// Adds text to a line, joined to the last span when it looks the same and
/// continues its place in the page text.
pub fn push_src(line: &mut Line, text: &str, style: &Style, src: Option<Src>) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut() {
        if &last.style == style {
            let blank = |t: &str| !t.chars().any(is_visible);
            let joined = match (last.src, src) {
                (None, None) => Some(None),
                (Some(a), None) if blank(text) => Some(Some(a)),
                (None, Some(b)) if blank(&last.text) => Some(Some(b)),
                (Some(a), Some(b)) if !a.exact && a == b => Some(Some(a)),
                (Some(a), Some(b)) if a.exact && b.exact && a.page == b.page && a.start + visible_units(&last.text) as u32 == b.start => {
                    Some(Some(Src { len: (visible_units(&last.text) + visible_units(text)) as u32, ..a }))
                }
                _ => None,
            };
            if let Some(src) = joined {
                last.text.push_str(text);
                last.src = src;
                return;
            }
        }
    }
    line.push(Span::new(text, style.clone()).with_src(src));
}

fn push_span(line: &mut Line, s: &Span) {
    push_src(line, &s.text, &s.style, s.src);
}

fn pad_to(mut line: Line, w: usize, bg: Option<Rgb>) -> Line {
    let lw = line_width(&line);
    if lw < w {
        push(&mut line, &" ".repeat(w - lw), &Style { bg, ..Default::default() });
    }
    line
}

fn prefix(p: Line, mut line: Line) -> Line {
    let mut out = p;
    out.append(&mut line);
    out
}

// ------------------------------------------------------------------ wrapping

struct Tok {
    spans: Vec<Span>,
    width: usize,
    space: bool,
}

fn tokens(line: &[Span]) -> Vec<Tok> {
    let mut toks: Vec<Tok> = Vec::new();
    let word = |toks: &mut Vec<Tok>, text: &str, style: &Style, src: Option<Src>| {
        match toks.last_mut() {
            Some(t) if !t.space => {
                push_src(&mut t.spans, text, style, src);
                t.width += width(text);
            }
            _ => toks.push(Tok { spans: vec![Span::new(text, style.clone()).with_src(src)], width: width(text), space: false }),
        }
    };
    for span in line {
        if span.style.math {
            word(&mut toks, &span.text, &span.style, span.src);
            continue;
        }
        let mut rest = span.text.as_str();
        while !rest.is_empty() {
            let src = span.src.map(|s| s.after(&span.text[..span.text.len() - rest.len()]));
            let ws = rest.chars().next().unwrap().is_whitespace();
            let end = rest.find(|c: char| c.is_whitespace() != ws).unwrap_or(rest.len());
            let (part, tail) = rest.split_at(end);
            if ws {
                if !matches!(toks.last(), Some(t) if t.space) {
                    toks.push(Tok { spans: vec![Span::new(" ", Style { bg: span.style.bg, ..Default::default() })], width: 1, space: true });
                }
            } else {
                word(&mut toks, part, &span.style, src);
            }
            rest = tail;
        }
    }
    toks
}

/// Wraps a line to `w` columns; continuation lines start with `indent` spaces.
pub fn wrap(line: &[Span], w: usize, indent: usize) -> Vec<Line> {
    let w = w.max(4);
    let indent = indent.min(w / 2);
    let mut out: Vec<Line> = Vec::new();
    let mut cur: Line = Vec::new();
    let mut cur_w = 0;
    let mut space: Option<Span> = None;
    for tok in tokens(line) {
        if tok.space {
            if cur_w > 0 {
                space = tok.spans.into_iter().next();
            }
            continue;
        }
        let sw = if space.is_some() { 1 } else { 0 };
        if cur_w + sw + tok.width <= w {
            if let Some(s) = space.take() {
                push(&mut cur, &s.text, &s.style);
                cur_w += 1;
            }
            for s in &tok.spans {
                push_span(&mut cur, s);
            }
            cur_w += tok.width;
            continue;
        }
        space = None;
        let start_w = if out.is_empty() && cur_w == 0 { 0 } else { indent };
        if cur_w > start_w.min(cur_w) && !(cur_w == indent && !out.is_empty()) {
            out.push(std::mem::take(&mut cur));
            cur.push(Span::plain(" ".repeat(indent)));
            cur_w = indent;
        } else if cur_w == 0 && !out.is_empty() {
            cur.push(Span::plain(" ".repeat(indent)));
            cur_w = indent;
        }
        if cur_w + tok.width <= w {
            for s in &tok.spans {
                push_span(&mut cur, s);
            }
            cur_w += tok.width;
            continue;
        }
        // Longer than a line: cut anywhere.
        for s in &tok.spans {
            for (i, g) in s.text.grapheme_indices(true) {
                let gw = width(g);
                if cur_w + gw > w {
                    out.push(std::mem::take(&mut cur));
                    cur.push(Span::plain(" ".repeat(indent)));
                    cur_w = indent;
                }
                push_src(&mut cur, g, &s.style, s.src.map(|src| src.after(&s.text[..i])));
                cur_w += gw;
            }
        }
    }
    if cur_w > 0 || out.is_empty() {
        out.push(cur);
    }
    out
}

// ------------------------------------------------------------------ renderer

pub struct Renderer<'a> {
    pub theme: &'a Theme,
    pub text_width: f64,
    pub images: bool,
}

impl<'a> Renderer<'a> {
    pub fn doc(&self, doc: &Doc, w: usize) -> Rendered {
        let mut r = self.blocks(&doc.blocks, w, None, true);
        // Page 1 starts at the top.
        r.pages.insert(0, (0, 1));
        r
    }

    /// Final colors for a span drawn over `under`.
    fn resolve(&self, s: &Style, under: Option<Rgb>) -> Style {
        let mut out = s.clone();
        if s.raw_color {
            return out;
        }
        let bg = match s.bg {
            Some(c) => Some(self.theme.fill(c)),
            None => under,
        };
        out.bg = bg;
        out.fg = match s.fg {
            Some(c) => Some(self.theme.text(c, bg)),
            None if s.dim => Some(self.theme.muted()),
            None => bg.map(|_| self.theme.fg),
        };
        if !self.theme.color {
            out.fg = None;
            out.bg = None;
        }
        out
    }

    fn resolve_line(&self, line: &[Span], under: Option<Rgb>) -> Line {
        let mut out: Line = Vec::new();
        for s in line {
            let st = self.resolve(&s.style, under);
            push_src(&mut out, &s.text, &st, s.src);
        }
        out
    }

    fn blocks(&self, blocks: &[Block], w: usize, bg: Option<Rgb>, top: bool) -> Rendered {
        let mut r = Rendered::default();
        let mut prev: Option<&Block> = None;
        for b in blocks {
            if let Block::Page(n) = b {
                if top {
                    if !r.lines.is_empty() {
                        r.blank();
                    }
                    r.pages.push((r.lines.len(), *n));
                    r.lines.push(self.page_mark(*n, w));
                    r.blank();
                    prev = None;
                }
                continue;
            }
            let part = self.block(b, w, bg);
            if part.lines.is_empty() {
                continue;
            }
            if let Some(p) = prev {
                let tight = !top && matches!((p, b), (Block::Text { kind: TextKind::Para, .. }, Block::List { .. }));
                if !tight {
                    r.lines.push(pad_bg(Vec::new(), w, bg));
                }
                if matches!(b, Block::Text { kind: TextKind::Heading(1) | TextKind::Heading(0), .. }) && top {
                    r.lines.push(pad_bg(Vec::new(), w, bg));
                }
            }
            r.append(part);
            prev = Some(b);
        }
        r
    }

    fn page_mark(&self, n: usize, w: usize) -> Line {
        let label = format!(" {n} ");
        let side = w.saturating_sub(width(&label)) / 2;
        let st = self.resolve(&Style { fg: Some(self.theme.faint()), ..Default::default() }, None);
        let mut l = Vec::new();
        push(&mut l, &"─".repeat(side), &st);
        push(&mut l, &label, &self.resolve(&Style { fg: Some(self.theme.muted()), ..Default::default() }, None));
        push(&mut l, &"─".repeat(w.saturating_sub(side + width(&label))), &st);
        l
    }

    fn block(&self, b: &Block, w: usize, bg: Option<Rgb>) -> Rendered {
        let mut r = Rendered::default();
        match b {
            Block::Text { kind, lines, align } => {
                let mut style_extra = Style::default();
                let mut indent = 0;
                match kind {
                    TextKind::Heading(_) => style_extra.bold = true,
                    TextKind::Caption => style_extra.dim = true,
                    TextKind::Para => indent = 0,
                }
                let mut out_lines = Vec::new();
                for l in lines {
                    let mut l = l.clone();
                    for s in &mut l {
                        s.style.bold |= style_extra.bold;
                        if style_extra.dim && s.style.fg.is_none() {
                            s.style.dim = true;
                        }
                    }
                    for wl in wrap(&l, w, indent) {
                        out_lines.push(wl);
                    }
                }
                if let TextKind::Heading(level) = kind {
                    let title = lines.iter().map(|l| lectern::model::line_text(l)).collect::<Vec<_>>().join(" ");
                    r.headings.push(Anchor { line: 0, level: *level, title: title.trim().to_string() });
                }
                let underline = matches!(kind, TextKind::Heading(1));
                let max = out_lines.iter().map(|l| line_width(l)).max().unwrap_or(0);
                for l in out_lines {
                    let lw = line_width(&l);
                    let left = match align {
                        Align::Left => 0,
                        Align::Center => w.saturating_sub(lw) / 2,
                        Align::Right => w.saturating_sub(lw),
                    };
                    let mut line = vec![Span::plain(" ".repeat(left))];
                    line.extend(l);
                    r.lines.push(pad_bg(self.resolve_line(&line, bg), w, bg));
                }
                if underline {
                    let color = lines.iter().flatten().find_map(|s| s.style.fg).unwrap_or(self.theme.muted());
                    let left = match align {
                        Align::Left => 0,
                        Align::Center => w.saturating_sub(max) / 2,
                        Align::Right => w.saturating_sub(max),
                    };
                    let rule = vec![
                        Span::plain(" ".repeat(left)),
                        Span::new("━".repeat(max.min(w)), Style { fg: Some(mix(self.theme.bg, color, 0.6)), ..Default::default() }),
                    ];
                    r.lines.push(pad_bg(self.resolve_line(&rule, bg), w, bg));
                }
            }
            Block::Math { rows, baseline, number, linear } => {
                let mw = rows.iter().map(|l| line_width(l)).max().unwrap_or(0);
                let nw = number.as_ref().map(|n| width(n) + 2).unwrap_or(0);
                if mw + 2 * nw > w && mw + nw + 2 > w {
                    // Too wide: the formula on one line, wrapped.
                    let mut lines = wrap(linear, w.saturating_sub(nw + 2).max(10), 2);
                    if let Some(n) = number {
                        if let Some(first) = lines.first_mut() {
                            let lw = line_width(first);
                            let gap = w.saturating_sub(lw + width(n)).max(1);
                            first.push(Span::plain(" ".repeat(gap)));
                            first.push(Span::new(n.clone(), Style { dim: true, ..Default::default() }));
                        }
                    }
                    for l in lines {
                        r.lines.push(pad_bg(self.resolve_line(&l, bg), w, bg));
                    }
                    return r;
                }
                let left = if mw + 2 * nw <= w { (w - mw) / 2 } else { 0 };
                for (i, row) in rows.iter().enumerate() {
                    let mut line = vec![Span::plain(" ".repeat(left))];
                    line.extend(row.iter().cloned());
                    let mut line = pad_to(line, left + mw, None);
                    if i == *baseline {
                        if let Some(n) = number {
                            let gap = w.saturating_sub(left + mw + width(n)).max(1);
                            line.push(Span::plain(" ".repeat(gap)));
                            line.push(Span::new(n.clone(), Style { dim: true, ..Default::default() }));
                        }
                    }
                    r.lines.push(pad_bg(self.resolve_line(&line, bg), w, bg));
                }
            }
            Block::List { items } => return self.list(items, w, bg),
            Block::Table { cells, columns, bordered } => return self.table(cells, *columns, *bordered, w, bg),
            Block::Code { lines } => {
                let panel = self.theme.panel();
                let inner = w.saturating_sub(2).max(4);
                for l in lines {
                    let mut l = l.clone();
                    // Tabs as spaces.
                    for s in &mut l {
                        if s.text.contains('\t') {
                            s.text = s.text.replace('\t', "    ");
                        }
                    }
                    let wrapped = if line_width(&l) <= inner { vec![l] } else { hard_wrap(&l, inner) };
                    for wl in wrapped {
                        let line = prefix(vec![Span::plain(" ")], wl);
                        let line = self.resolve_line(&line, Some(panel));
                        r.lines.push(pad_bg(line, w, Some(panel)));
                    }
                }
                if lines.is_empty() {
                    r.lines.push(pad_bg(Vec::new(), w, Some(panel)));
                }
            }
            Block::Boxed { fill, bar, border, blocks } => return self.boxed(*fill, *bar, *border, blocks, w, bg),
            Block::Rule => {
                let line = vec![Span::new("─".repeat(w), Style { fg: Some(self.theme.faint()), ..Default::default() })];
                r.lines.push(self.resolve_line(&line, bg));
            }
            Block::Image { pixels, width_pt, alt } => {
                if !self.images || !self.theme.color {
                    let text = alt.clone().unwrap_or_else(|| "Image".into());
                    return self.placeholder(&format!("[{text}]"), w, bg);
                }
                let cols = ((width_pt / self.text_width) * w as f64).round() as usize;
                let cols = cols.clamp(6, w).min(pixels.width() as usize * 2).max(6);
                for line in quad_blocks(pixels, cols) {
                    let left = (w - cols) / 2;
                    let line = prefix(vec![Span::plain(" ".repeat(left))], line);
                    let line: Line = line
                        .into_iter()
                        .map(|s| if s.style.raw_color { s } else { Span::new(s.text, self.resolve(&s.style, bg)) })
                        .collect();
                    r.lines.push(pad_bg(line, w, bg));
                }
            }
            Block::Placeholder(text) => return self.placeholder(text, w, bg),
            Block::Page(_) => {}
        }
        r
    }

    fn placeholder(&self, text: &str, w: usize, bg: Option<Rgb>) -> Rendered {
        let mut r = Rendered::default();
        let st = Style { italic: true, dim: true, ..Default::default() };
        for l in wrap(&[Span::new(format!("▢ {text}"), st)], w, 2) {
            let left = w.saturating_sub(line_width(&l)) / 2;
            let line = prefix(vec![Span::plain(" ".repeat(left))], l);
            r.lines.push(pad_bg(self.resolve_line(&line, bg), w, bg));
        }
        r
    }

    fn list(&self, items: &[ListItem], w: usize, bg: Option<Rgb>) -> Rendered {
        let mut r = Rendered::default();
        let mw = items.iter().map(|i| line_width(&i.marker)).max().unwrap_or(1).min(8);
        let indent = mw + 1;
        let inner = w.saturating_sub(indent).max(8);
        for item in items {
            let body = self.blocks(&item.blocks, inner, bg, false);
            let mut marker = item.marker.clone();
            let lw = line_width(&marker);
            // Numbers align right, bullets left.
            if lw < mw {
                marker.insert(0, Span::plain(" ".repeat(mw - lw)));
            }
            marker.push(Span::plain(" "));
            for s in &mut marker {
                if s.style.fg.is_none() && !s.text.trim().is_empty() && !s.text.trim().chars().any(|c| c.is_alphanumeric()) {
                    s.style.dim = true;
                }
            }
            let marker = self.resolve_line(&marker, bg);
            let blank = pad_to(Vec::new(), indent, bg);
            let mut first = true;
            let body = if body.lines.is_empty() {
                let mut e = Rendered::default();
                e.lines.push(Vec::new());
                e
            } else {
                body
            };
            let body = body.map_lines(|l| {
                let p = if first { marker.clone() } else { blank.clone() };
                first = false;
                pad_bg(prefix(p, l), w, bg)
            });
            r.append(body);
        }
        r
    }

    fn boxed(&self, fill: Option<Rgb>, bar: Option<Rgb>, border: Option<Rgb>, blocks: &[Block], w: usize, bg: Option<Rgb>) -> Rendered {
        // Without colors a background becomes a border.
        let (fill, border) = if self.theme.color { (fill, border) } else { (None, border.or(fill)) };
        let tint = fill.map(|f| self.theme.fill(f)).or(bg);
        if let Some(bar_color) = bar {
            let bar_c = self.theme.accent(bar_color);
            let inner = w.saturating_sub(3).max(8);
            let pad_l = if fill.is_some() { 1 } else { 0 };
            let body = self.blocks(blocks, inner - pad_l, tint, false);
            let body = add_vpad(body, fill.is_some(), inner - pad_l, tint);
            return body.map_lines(|l| {
                let mut p = vec![Span::new("▌", Style { fg: Some(bar_c), bg, ..Default::default() })];
                if fill.is_some() {
                    p.push(Span::new(" ", Style { bg: tint, ..Default::default() }));
                } else {
                    p.push(Span::new(" ", Style { bg, ..Default::default() }));
                }
                if pad_l > 0 {
                    p.push(Span::new(" ", Style { bg: tint, ..Default::default() }));
                }
                let mut line = prefix(p, l);
                line = pad_bg(line, w.saturating_sub(1), tint);
                pad_bg(line, w, bg)
            });
        }
        if let Some(border_c) = border.filter(|_| fill.is_none() || self.theme.dark) {
            let c = self.theme.accent(border_c);
            let st = Style { fg: Some(c), bg, ..Default::default() };
            let inner = w.saturating_sub(4).max(8);
            let body = self.blocks(blocks, inner, tint, false);
            let mut r = Rendered::default();
            r.lines.push(vec![Span::new(format!("╭{}╮", "─".repeat(inner + 2)), st.clone())]);
            let body = body.map_lines(|l| {
                let mut line = vec![Span::new("│", st.clone()), Span::new(" ", Style { bg: tint, ..Default::default() })];
                line.extend(pad_to(l, inner, tint));
                line.push(Span::new(" ", Style { bg: tint, ..Default::default() }));
                line.push(Span::new("│", st.clone()));
                line
            });
            r.append(body);
            r.lines.push(vec![Span::new(format!("╰{}╯", "─".repeat(inner + 2)), st)]);
            return r;
        }
        // Background only.
        let inner = w.saturating_sub(4).max(8);
        let body = self.blocks(blocks, inner, tint, false);
        let body = add_vpad(body, true, inner, tint);
        body.map_lines(|l| {
            let mut line = vec![Span::new("  ", Style { bg: tint, ..Default::default() })];
            line.extend(pad_bg(l, inner, tint));
            line.push(Span::new("  ", Style { bg: tint, ..Default::default() }));
            line
        })
    }

    fn table(&self, cells: &[TableCell], columns: usize, bordered: bool, w: usize, bg: Option<Rgb>) -> Rendered {
        let mut r = Rendered::default();
        let rows = cells.iter().map(|c| c.y + 1).max().unwrap_or(0);
        // Natural and minimum widths per column.
        let mut natural = vec![0usize; columns];
        let mut minimum = vec![1usize; columns];
        for c in cells.iter().filter(|c| c.colspan == 1) {
            let rendered = self.blocks(&c.blocks, 400, None, false);
            let nw = rendered.lines.iter().map(|l| line_width(l)).max().unwrap_or(0);
            natural[c.x] = natural[c.x].max(nw);
            minimum[c.x] = minimum[c.x].max(longest_word(&c.blocks).min(nw).min(24));
        }
        let gap = if bordered { 3 } else { 2 };
        let chrome = if bordered { 4 + 3 * (columns - 1) } else { gap * (columns - 1) };
        let avail = w.saturating_sub(chrome).max(columns * 3);
        let total: usize = natural.iter().sum();
        let widths: Vec<usize> = if total <= avail {
            natural.clone()
        } else {
            let min_total: usize = minimum.iter().sum();
            if min_total >= avail {
                minimum.iter().map(|m| (m * avail / min_total.max(1)).max(3)).collect()
            } else {
                let extra = avail - min_total;
                let want: usize = natural.iter().zip(&minimum).map(|(n, m)| n.saturating_sub(*m)).sum();
                natural
                    .iter()
                    .zip(&minimum)
                    .map(|(n, m)| m + if want == 0 { 0 } else { n.saturating_sub(*m) * extra / want })
                    .collect()
            }
        };
        let widths: Vec<usize> = widths.into_iter().map(|x| x.max(1)).collect();
        let line_st = Style { fg: Some(self.theme.faint()), bg, ..Default::default() };
        let border_line = |l: char, m: char, rr: char| -> Line {
            let mut s = String::new();
            s.push(l);
            for (i, cw) in widths.iter().enumerate() {
                s.push_str(&"─".repeat(cw + 2));
                s.push(if i + 1 < widths.len() { m } else { rr });
            }
            vec![Span::new(s, line_st.clone())]
        };
        if bordered {
            r.lines.push(pad_bg(self.resolve_line(&border_line('┌', '┬', '┐'), bg), w, bg));
        }
        for y in 0..rows {
            let mut row: Vec<&TableCell> = cells.iter().filter(|c| c.y == y).collect();
            row.sort_by_key(|c| c.x);
            if row.is_empty() {
                continue;
            }
            // Each cell's lines at its width.
            let mut cols: Vec<(usize, usize, Vec<Line>)> = Vec::new(); // x, width, lines
            let mut x = 0;
            for c in &row {
                while x < c.x {
                    cols.push((x, widths[x], vec![]));
                    x += 1;
                }
                let span = c.colspan.min(columns - c.x).max(1);
                let cw: usize = widths[c.x..c.x + span].iter().sum::<usize>() + gap * (span - 1);
                let lines = self.blocks(&c.blocks, cw, bg, false).lines;
                cols.push((c.x, cw, lines));
                x = c.x + span;
            }
            while x < columns {
                cols.push((x, widths[x], vec![]));
                x += 1;
            }
            let height = cols.iter().map(|c| c.2.len()).max().unwrap_or(1).max(1);
            for i in 0..height {
                let mut line: Line = Vec::new();
                if bordered {
                    line.push(Span::new("│ ", line_st.clone()));
                }
                for (k, (_, cw, lines)) in cols.iter().enumerate() {
                    let l = lines.get(i).cloned().unwrap_or_default();
                    line.extend(pad_to(l, *cw, bg));
                    if k + 1 < cols.len() {
                        if bordered {
                            line.push(Span::new(" │ ", line_st.clone()));
                        } else {
                            line.push(Span::new(" ".repeat(gap), Style { bg, ..Default::default() }));
                        }
                    }
                }
                if bordered {
                    line.push(Span::new(" │", line_st.clone()));
                }
                let line: Line = line
                    .into_iter()
                    .map(|s| if s.style == line_st { Span::new(s.text, self.resolve(&s.style, bg)) } else { s })
                    .collect();
                r.lines.push(pad_bg(line, w, bg));
            }
            if bordered && y + 1 < rows {
                r.lines.push(pad_bg(self.resolve_line(&border_line('├', '┼', '┤'), bg), w, bg));
            } else if !bordered && y + 1 < rows && rows > 1 && false {
                r.blank();
            }
        }
        if bordered {
            r.lines.push(pad_bg(self.resolve_line(&border_line('└', '┴', '┘'), bg), w, bg));
        }
        r
    }
}

fn add_vpad(mut r: Rendered, pad: bool, w: usize, bg: Option<Rgb>) -> Rendered {
    if !pad {
        return r;
    }
    let blank = pad_bg(Vec::new(), w, bg);
    r.lines.insert(0, blank.clone());
    for a in &mut r.headings {
        a.line += 1;
    }
    for p in &mut r.pages {
        p.0 += 1;
    }
    r.lines.push(blank);
    r
}

/// Pads with the container's background, if it has one.
fn pad_bg(line: Line, w: usize, bg: Option<Rgb>) -> Line {
    if bg.is_some() { pad_to(line, w, bg) } else { line }
}

fn hard_wrap(line: &[Span], w: usize) -> Vec<Line> {
    let mut out = vec![Vec::new()];
    let mut cur = 0;
    for s in line {
        for (i, g) in s.text.grapheme_indices(true) {
            let gw = width(g);
            if cur + gw > w {
                out.push(vec![Span::plain("  ")]);
                cur = 2;
            }
            push_src(out.last_mut().unwrap(), g, &s.style, s.src.map(|src| src.after(&s.text[..i])));
            cur += gw;
        }
    }
    out
}

fn longest_word(blocks: &[Block]) -> usize {
    let mut best = 0;
    for b in blocks {
        match b {
            Block::Text { lines, .. } => {
                for l in lines {
                    for t in tokens(l) {
                        if !t.space {
                            best = best.max(t.width);
                        }
                    }
                }
            }
            Block::Math { rows, .. } => best = best.max(rows.iter().map(|r| line_width(r)).max().unwrap_or(0)),
            Block::List { items } => {
                for i in items {
                    best = best.max(longest_word(&i.blocks) + line_width(&i.marker) + 1);
                }
            }
            Block::Boxed { blocks, .. } => best = best.max(longest_word(blocks) + 4),
            Block::Code { lines } => best = best.max(lines.iter().map(|l| line_width(l)).max().unwrap_or(0).min(30)),
            _ => {}
        }
    }
    best
}

/// An image drawn with quadrant blocks: each cell shows a 2×2 grid of
/// pixels in two colors, picked to match the four pixels as closely as
/// possible. Edges come out twice as sharp as with half blocks.
fn quad_blocks(img: &image::RgbaImage, cols: usize) -> Vec<Line> {
    let (iw, ih) = (img.width().max(1) as f64, img.height().max(1) as f64);
    // A cell is about twice as tall as wide: two columns of pixels and
    // two rows of pixels per cell keep the image's proportions.
    let mut rows_px = ((cols as f64) * ih / iw).round().max(2.0) as u32;
    if rows_px % 2 == 1 {
        rows_px += 1;
    }
    let w_px = (cols * 2) as u32;
    let small = image::imageops::resize(img, w_px, rows_px, image::imageops::FilterType::Triangle);
    let px = |x: u32, y: u32| -> [f32; 3] {
        let p = small.get_pixel(x.min(w_px - 1), y.min(rows_px - 1)).0;
        let a = p[3] as f32 / 255.0;
        // Transparent parts show the paper (white), like on the page.
        let f = |c: u8| c as f32 * a + 255.0 * (1.0 - a);
        [f(p[0]), f(p[1]), f(p[2])]
    };
    // Masks over (top left, top right, bottom left, bottom right).
    const GLYPHS: [&str; 8] = [" ", "▘", "▝", "▀", "▖", "▌", "▞", "▛"];
    let mut out = Vec::new();
    for y in (0..rows_px).step_by(2) {
        let mut line: Line = Vec::new();
        for x in 0..cols as u32 {
            let q = [px(2 * x, y), px(2 * x + 1, y), px(2 * x, y + 1), px(2 * x + 1, y + 1)];
            let mut best = (f32::MAX, 3usize, [0f32; 3], [0f32; 3]);
            for mask in 1..8usize {
                let (mut a, mut b, mut na, mut nb) = ([0f32; 3], [0f32; 3], 0f32, 0f32);
                for (i, p) in q.iter().enumerate() {
                    let (acc, n) = if mask & (1 << i) != 0 { (&mut a, &mut na) } else { (&mut b, &mut nb) };
                    for c in 0..3 {
                        acc[c] += p[c];
                    }
                    *n += 1.0;
                }
                for c in 0..3 {
                    a[c] /= na.max(1.0);
                    b[c] /= nb.max(1.0);
                }
                let mut err = 0.0;
                for (i, p) in q.iter().enumerate() {
                    let m = if mask & (1 << i) != 0 { &a } else { &b };
                    err += (0..3).map(|c| (p[c] - m[c]).powi(2)).sum::<f32>();
                }
                // Half blocks win ties: they look the steadiest.
                if mask == 3 {
                    err *= 0.98;
                }
                if err < best.0 {
                    best = (err, mask, a, b);
                }
            }
            let rgb = |c: [f32; 3]| Rgb(c[0].round() as u8, c[1].round() as u8, c[2].round() as u8);
            let (_, mask, fg, bg) = best;
            let style = Style { fg: Some(rgb(fg)), bg: Some(rgb(bg)), raw_color: true, ..Default::default() };
            push(&mut line, GLYPHS[mask], &style);
        }
        out.push(line);
    }
    out
}
