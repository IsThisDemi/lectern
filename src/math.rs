//! Formulas as text.
//!
//! Inline formulas become one line of Unicode (`xₖ₊₁ = xₖ − f(xₖ)/f′(xₖ)`).
//! Displayed formulas are laid out in two dimensions on a grid of cells:
//! fractions stacked over a rule, limits above and below sums, tall
//! brackets around matrices.
//!
//! The formula is read from the equation's content (what Typst evaluated),
//! not from the positioned glyphs, so it keeps its structure.

use typst::foundations::{Content, SequenceElem, StyledElem, Value};
use unicode_width::UnicodeWidthStr;

use crate::model::{Line, Span, Style};

// ------------------------------------------------------------------ boxes

/// One cell of the grid: usually one character (plus combining marks).
/// A wide character is followed by an empty cell.
#[derive(Clone, Debug)]
struct Cell {
    text: String,
    style: Style,
}

impl Cell {
    fn blank() -> Self {
        Cell { text: " ".into(), style: Style { math: true, ..Default::default() } }
    }
}

#[derive(Clone, Debug)]
struct MBox {
    rows: Vec<Vec<Cell>>,
    /// Row of the baseline.
    base: usize,
    /// What kind of atom this is, for spacing.
    class: Class,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Ord,
    Bin,
    Rel,
    Op,
    Open,
    Close,
    Punct,
    Space,
    /// A piece of text ("quoted" in the formula).
    Text,
}

impl MBox {
    fn empty() -> Self {
        MBox { rows: vec![vec![]], base: 0, class: Class::Ord }
    }

    fn text(s: &str, style: &Style) -> Self {
        let mut row: Vec<Cell> = Vec::new();
        for g in unicode_segmentation::UnicodeSegmentation::graphemes(s, true) {
            let w = UnicodeWidthStr::width(g);
            if w == 0 {
                if let Some(last) = row.last_mut() {
                    last.text.push_str(g);
                    continue;
                }
            }
            row.push(Cell { text: g.to_string(), style: style.clone() });
            if w == 2 {
                row.push(Cell { text: String::new(), style: style.clone() });
            }
        }
        MBox { rows: vec![row], base: 0, class: Class::Ord }
    }

    fn with_class(mut self, class: Class) -> Self {
        self.class = class;
        self
    }

    fn width(&self) -> usize {
        self.rows.iter().map(|r| r.len()).max().unwrap_or(0)
    }

    fn height(&self) -> usize {
        self.rows.len()
    }

    fn is_flat(&self) -> bool {
        self.rows.len() == 1
    }

    fn is_empty(&self) -> bool {
        self.width() == 0
    }

    /// Pads every row to the same width.
    fn square(mut self) -> Self {
        let w = self.width();
        for r in &mut self.rows {
            while r.len() < w {
                r.push(Cell::blank());
            }
        }
        self
    }

    fn plain(&self) -> String {
        self.rows[self.base].iter().map(|c| c.text.as_str()).collect::<String>()
    }

    /// Side by side, aligned on the baseline.
    fn hcat(boxes: Vec<MBox>) -> MBox {
        let boxes: Vec<MBox> = boxes.into_iter().filter(|b| !b.is_empty()).map(|b| b.square()).collect();
        if boxes.is_empty() {
            return MBox::empty();
        }
        let above = boxes.iter().map(|b| b.base).max().unwrap();
        let below = boxes.iter().map(|b| b.height() - b.base - 1).max().unwrap();
        let mut rows = vec![Vec::new(); above + below + 1];
        for b in &boxes {
            let w = b.width();
            for (i, row) in rows.iter_mut().enumerate() {
                let src = i as isize - (above as isize - b.base as isize);
                if src >= 0 && (src as usize) < b.height() {
                    row.extend(b.rows[src as usize].iter().cloned());
                } else {
                    row.extend(std::iter::repeat_n(Cell::blank(), w));
                }
            }
        }
        let class = if boxes.len() == 1 { boxes[0].class } else { Class::Ord };
        MBox { rows, base: above, class }
    }

    /// Stacked and centered; `base` is the index of the box whose baseline
    /// becomes the result's baseline.
    fn vstack(boxes: Vec<MBox>, base: usize) -> MBox {
        let w = boxes.iter().map(|b| b.width()).max().unwrap_or(0);
        let mut rows = Vec::new();
        let mut baseline = 0;
        for (i, b) in boxes.into_iter().enumerate() {
            let b = b.square();
            let left = (w - b.width()) / 2;
            if i == base {
                baseline = rows.len() + b.base;
            }
            for r in b.rows {
                let mut row = vec![Cell::blank(); left];
                row.extend(r);
                while row.len() < w {
                    row.push(Cell::blank());
                }
                rows.push(row);
            }
        }
        MBox { rows, base: baseline, class: Class::Ord }
    }

    fn rule(w: usize, ch: &str, style: &Style) -> MBox {
        MBox::text(&ch.repeat(w), style)
    }

    fn pad(self, left: usize, right: usize) -> MBox {
        let class = self.class;
        let mut b = MBox::hcat(vec![MBox::text(&" ".repeat(left), &mstyle()), self, MBox::text(&" ".repeat(right), &mstyle())]);
        b.class = class;
        b
    }
}

fn mstyle() -> Style {
    Style { math: true, ..Default::default() }
}

// ------------------------------------------------------------------ context

#[derive(Clone)]
struct Cx {
    display: bool,
    style: Style,
    /// Letters drawn upright (inside `upright`, operators, text).
    upright: bool,
    /// Blackboard bold letters (`bb`).
    bb: bool,
    /// Calligraphic letters (`cal`, `scr`).
    script: bool,
    /// Fraktur letters (`frak`).
    frak: bool,
    /// Inside scripts: no spaces around operators.
    tight: bool,
}

impl Cx {
    fn inline(&self) -> Cx {
        Cx { display: false, ..self.clone() }
    }

    fn script(&self) -> Cx {
        Cx { display: false, tight: true, ..self.clone() }
    }
}

// ------------------------------------------------------------------ entry points

/// An inline formula as one line.
pub fn inline(body: &Content) -> Vec<Span> {
    let cx = Cx { display: false, style: mstyle(), upright: false, bb: false, script: false, frak: false, tight: false };
    let b = build(body, &cx);
    to_lines(&flatten(b)).into_iter().next().unwrap_or_default()
}

/// A displayed formula: rows of equal width, and the baseline row.
pub fn display(body: &Content) -> (Vec<Line>, usize) {
    let cx = Cx { display: true, style: mstyle(), upright: false, bb: false, script: false, frak: false, tight: false };
    let b = lines_and_columns(body, &cx);
    let base = b.base;
    (to_lines(&b.square()), base)
}

fn to_lines(b: &MBox) -> Vec<Line> {
    b.rows
        .iter()
        .map(|row| {
            let mut line: Line = Vec::new();
            for c in row {
                match line.last_mut() {
                    Some(last) if last.style == c.style => last.text.push_str(&c.text),
                    _ => line.push(Span::new(c.text.clone(), c.style.clone())),
                }
            }
            line
        })
        .collect()
}

/// A tall box made into one line, for places where only one line fits.
fn flatten(b: MBox) -> MBox {
    if b.is_flat() {
        return b;
    }
    let base = b.base;
    MBox { rows: vec![b.rows[base].clone()], base: 0, class: b.class }
}

// ------------------------------------------------------------------ multi-line, aligned

/// `a &= b \ &= c`: rows split at `\`, columns at `&`, alternating right
/// and left alignment like Typst.
fn lines_and_columns(body: &Content, cx: &Cx) -> MBox {
    let items = flat_children(body);
    let has_structure = items.iter().any(|c| matches!(c.elem().name(), "linebreak" | "align-point"));
    if !has_structure {
        return build(body, cx);
    }
    let mut lines: Vec<Vec<Vec<Content>>> = vec![vec![vec![]]];
    for c in items {
        match c.elem().name() {
            "linebreak" => lines.push(vec![vec![]]),
            "align-point" => lines.last_mut().unwrap().push(vec![]),
            _ => lines.last_mut().unwrap().last_mut().unwrap().push(c),
        }
    }
    let rendered: Vec<Vec<MBox>> = lines
        .iter()
        .map(|segs| segs.iter().map(|seg| sequence(seg, cx)).collect())
        .collect();
    let cols = rendered.iter().map(|l| l.len()).max().unwrap_or(1);
    let widths: Vec<usize> = (0..cols)
        .map(|i| rendered.iter().filter_map(|l| l.get(i)).map(|b| b.width()).max().unwrap_or(0))
        .collect();
    let mut rows = Vec::new();
    for line in rendered {
        let mut parts = Vec::new();
        for (i, w) in widths.iter().enumerate() {
            let b = line.get(i).cloned().unwrap_or_else(MBox::empty);
            let gap = w - b.width();
            // Odd columns (1st, 3rd…) align right, even ones left.
            let b = if i % 2 == 0 { b.pad(gap, 0) } else { b.pad(0, gap) };
            parts.push(b);
        }
        rows.push(MBox::hcat(parts));
    }
    let mut out = Vec::new();
    for r in rows {
        out.push(r);
    }
    let n = out.len();
    let mut stacked = MBox::vstack_left(out);
    stacked.base = stacked.base.min(stacked.height().saturating_sub(1));
    let _ = n;
    stacked
}

impl MBox {
    fn vstack_left(boxes: Vec<MBox>) -> MBox {
        let w = boxes.iter().map(|b| b.width()).max().unwrap_or(0);
        let mut rows = Vec::new();
        let mut base = 0;
        let count = boxes.len();
        for (i, b) in boxes.into_iter().enumerate() {
            let b = b.square();
            if i == count / 2 {
                base = rows.len() + b.base;
            }
            for mut r in b.rows {
                while r.len() < w {
                    r.push(Cell::blank());
                }
                rows.push(r);
            }
        }
        MBox { rows, base, class: Class::Ord }
    }
}

// ------------------------------------------------------------------ building

fn field(c: &Content, name: &str) -> Option<Content> {
    match c.get_by_name(name) {
        Ok(Value::Content(c)) => Some(c),
        Ok(Value::Str(s)) => Some(typst::text::TextElem::packed(s.as_str())),
        Ok(Value::Symbol(s)) => Some(typst::text::TextElem::packed(s.get())),
        _ => None,
    }
}

fn field_int(c: &Content, name: &str) -> Option<i64> {
    match c.get_by_name(name) {
        Ok(Value::Int(i)) => Some(i),
        _ => None,
    }
}

fn field_contents(c: &Content, name: &str) -> Vec<Content> {
    match c.get_by_name(name) {
        Ok(Value::Array(a)) => a
            .iter()
            .filter_map(|v| match v {
                Value::Content(c) => Some(c.clone()),
                Value::Str(s) => Some(typst::text::TextElem::packed(s.as_str())),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// Children of a sequence, with nested sequences flattened.
fn flat_children(c: &Content) -> Vec<Content> {
    let mut out = Vec::new();
    fn go(c: &Content, out: &mut Vec<Content>) {
        if let Some(seq) = c.to_packed::<SequenceElem>() {
            for child in &seq.children {
                go(child, out);
            }
        } else {
            out.push(c.clone());
        }
    }
    go(c, &mut out);
    out
}

fn build(c: &Content, cx: &Cx) -> MBox {
    if c.to_packed::<SequenceElem>().is_some() {
        return sequence(&flat_children(c), cx);
    }
    if let Some(styled) = c.to_packed::<StyledElem>() {
        let s = format!("{:?}", styled.styles);
        let mut cx = cx.clone();
        if s.contains("bold: true") {
            cx.style.bold = true;
        }
        if s.contains("italic: Some(false)") || s.contains("Plain") {
            cx.upright = true;
        }
        if s.contains("italic: Some(true)") {
            cx.upright = false;
        }
        if s.contains("DoubleStruck") {
            cx.bb = true;
        }
        if s.contains("Chancery") || s.contains("Roundhand") {
            cx.script = true;
        }
        if s.contains("Fraktur") {
            cx.frak = true;
        }
        return build(&styled.child, &cx);
    }
    let name = c.elem().name();
    match name {
        "space" => MBox::text(" ", &cx.style).with_class(Class::Space),
        "symbol" | "text" => {
            let text = match c.get_by_name("text") {
                Ok(Value::Str(s)) => s.to_string(),
                _ => c.plain_text().to_string(),
            };
            let b = atom(&text, cx);
            let is_text = name == "text" && text.chars().count() > 1 && !text.chars().all(|c| c.is_ascii_digit() || c == '.');
            if is_text { b.with_class(Class::Text) } else { b }
        }
        "linebreak" => MBox::text(" ", &cx.style).with_class(Class::Space),
        "align-point" => MBox::empty(),
        "h" => {
            let s = format!("{:?}", c.get_by_name("amount"));
            let wide = s.contains("1em") || s.contains("2em") || s.contains("Fr");
            if wide {
                MBox::text("  ", &cx.style)
            } else {
                MBox::text(" ", &cx.style).with_class(Class::Space)
            }
        }
        "primes" => {
            let n = field_int(c, "count").unwrap_or(1).max(1) as usize;
            MBox::text(&primes(n), &cx.style)
        }
        "frac" => frac(c, cx),
        "binom" => binom(c, cx),
        "attach" => attach(c, cx),
        "root" => root(c, cx),
        "lr" => lr(c, cx),
        "mid" => build(&field(c, "body").unwrap_or_default(), cx).with_class(Class::Rel),
        "mat" => matrix(c, cx),
        "vec" => vector(c, cx),
        "cases" => cases(c, cx),
        "accent" => accent(c, cx),
        "op" => {
            let text = field(c, "text").map(|t| t.plain_text().to_string()).unwrap_or_default();
            let mut s = cx.style.clone();
            s.italic = false;
            MBox::text(&text, &s).with_class(Class::Op)
        }
        "underline" | "overline" => {
            let body = build(&field(c, "body").unwrap_or_default(), cx);
            line_over(body, name == "overline", cx)
        }
        "underbrace" | "overbrace" | "underbracket" | "overbracket" | "underparen" | "overparen" | "undershell"
        | "overshell" => brace(c, name.starts_with("over"), cx),
        "cancel" => {
            let mut cx = cx.clone();
            cx.style.strike = true;
            build(&field(c, "body").unwrap_or_default(), &cx)
        }
        "class" => {
            let body = build(&field(c, "body").unwrap_or_default(), cx);
            let class = match format!("{:?}", c.get_by_name("class")).to_lowercase() {
                s if s.contains("relation") => Class::Rel,
                s if s.contains("binary") => Class::Bin,
                s if s.contains("large") => Class::Op,
                s if s.contains("punct") => Class::Punct,
                s if s.contains("opening") => Class::Open,
                s if s.contains("closing") => Class::Close,
                _ => Class::Ord,
            };
            body.with_class(class)
        }
        "equation" | "scripts" | "limits" | "stretch" | "box" | "block" | "styled" | "hide" | "align" => {
            match field(c, "body") {
                Some(body) => build(&body, cx),
                None => MBox::empty(),
            }
        }
        "math.text" => MBox::text(&c.plain_text(), &cx.style),
        _ => {
            if let Some(body) = field(c, "body") {
                return build(&body, cx);
            }
            let mut s = cx.style.clone();
            s.italic = false;
            MBox::text(&c.plain_text(), &s)
        }
    }
}

fn primes(n: usize) -> String {
    match n {
        1 => "′".into(),
        2 => "″".into(),
        3 => "‴".into(),
        _ => "′".repeat(n),
    }
}

/// A symbol or a piece of text, with its class and letter styling.
fn atom(text: &str, cx: &Cx) -> MBox {
    let mut style = cx.style.clone();
    let chars: Vec<char> = text.chars().collect();
    let class = if chars.len() == 1 { class_of(chars[0]) } else { Class::Ord };
    let mut shown = text.to_string();
    if chars.len() == 1 && chars[0].is_alphabetic() {
        if cx.bb {
            shown = double_struck(chars[0]).map(String::from).unwrap_or(shown);
        } else if cx.script && chars[0].is_ascii_uppercase() {
            shown = script_letter(chars[0]).to_string();
        } else if cx.frak && chars[0].is_ascii_alphabetic() {
            shown = fraktur_letter(chars[0]).to_string();
        } else if !cx.upright && (chars[0].is_ascii_alphabetic() || is_greek_lower(chars[0])) {
            style.italic = true;
        }
    }
    if chars.len() > 1 && chars.iter().all(|c| c.is_alphabetic()) && !cx.upright {
        // Quoted text in a formula: upright.
        style.italic = false;
    }
    MBox::text(&shown, &style).with_class(class)
}

fn is_greek_lower(c: char) -> bool {
    ('α'..='ω').contains(&c) || matches!(c, 'ϑ' | 'ϕ' | 'ϵ' | 'ϱ' | 'ϖ')
}

fn double_struck(c: char) -> Option<char> {
    Some(match c {
        'C' => 'ℂ',
        'H' => 'ℍ',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        'E' => '𝔼',
        '1' => '𝟙',
        _ => return None,
    })
}

fn script_letter(c: char) -> char {
    match c {
        'B' => 'ℬ',
        'E' => 'ℰ',
        'F' => 'ℱ',
        'H' => 'ℋ',
        'I' => 'ℐ',
        'L' => 'ℒ',
        'M' => 'ℳ',
        'R' => 'ℛ',
        _ => char::from_u32(0x1D49C + (c as u32 - 'A' as u32)).unwrap_or(c),
    }
}

fn fraktur_letter(c: char) -> char {
    match c {
        'C' => 'ℭ',
        'H' => 'ℌ',
        'I' => 'ℑ',
        'R' => 'ℜ',
        'Z' => 'ℨ',
        'A'..='Z' => char::from_u32(0x1D504 + (c as u32 - 'A' as u32)).unwrap_or(c),
        _ => char::from_u32(0x1D51E + (c as u32 - 'a' as u32)).unwrap_or(c),
    }
}

fn class_of(c: char) -> Class {
    match c {
        '=' | '≠' | '<' | '>' | '≤' | '≥' | '≈' | '≡' | '∼' | '≃' | '≅' | '∝' | '→' | '←' | '↔' | '⇒' | '⇐' | '⇔'
        | '⟹' | '⟸' | '⟺' | '↦' | '⟼' | '∈' | '∉' | '∋' | '⊂' | '⊃' | '⊆' | '⊇' | '⊄' | '≪' | '≫' | '⊥' | '∥'
        | ':' | '⊢' | '⊨' | '≺' | '≻' | '≲' | '≳' | '⟶' | '⟵' | '↑' | '↓' | '≔' | '≝' | '⩽' | '⩾' | '≐' | '≍'
        | '≟' | '∣' | '⇝' | '↪' | '⇀' => Class::Rel,
        '+' | '−' | '-' | '±' | '∓' | '×' | '·' | '⋅' | '∘' | '∗' | '∪' | '∩' | '∖' | '⊕' | '⊗' | '∧' | '∨' | '÷'
        | '⊙' | '*' | '⋆' | '⊖' | '⊎' | '⊓' | '⊔' => Class::Bin,
        '∑' | '∏' | '∐' | '∫' | '∬' | '∭' | '∮' | '⋃' | '⋂' | '⨁' | '⨂' | '⋁' | '⋀' => Class::Op,
        '(' | '[' | '{' | '⟨' | '⌊' | '⌈' | '⟦' => Class::Open,
        ')' | ']' | '}' | '⟩' | '⌋' | '⌉' | '⟧' => Class::Close,
        ',' | ';' => Class::Punct,
        _ => Class::Ord,
    }
}

/// A row of atoms with math spacing: spaces around relations and binary
/// operators, after commas; explicit spaces only between ordinary atoms.
fn sequence(items: &[Content], cx: &Cx) -> MBox {
    let boxes: Vec<MBox> = items.iter().map(|c| build(c, cx)).filter(|b| !b.is_empty()).collect();
    let mut out: Vec<MBox> = Vec::new();
    let mut prev: Option<Class> = None;
    let n = boxes.len();
    let ends_blank = |out: &Vec<MBox>| -> bool {
        match out.last() {
            None => true,
            Some(l) => l.class == Class::Space || l.plain().ends_with(' '),
        }
    };
    let sp = |out: &mut Vec<MBox>| {
        if !ends_blank(out) {
            out.push(MBox::text(" ", &mstyle()).with_class(Class::Space));
        }
    };
    for (i, b) in boxes.iter().enumerate() {
        let class = b.class;
        let next = boxes[i + 1..].iter().find(|b| b.class != Class::Space).map(|b| b.class);
        if class == Class::Space {
            // Typst shows a space in a formula only next to a piece of text.
            if !cx.tight && prev.is_some() && (prev == Some(Class::Text) || next == Some(Class::Text)) {
                sp(&mut out);
            }
            continue;
        }
        let unary = class == Class::Bin && matches!(prev, None | Some(Class::Open | Class::Rel | Class::Bin | Class::Punct | Class::Op));
        let spaced = !cx.tight && (matches!(class, Class::Rel) || (class == Class::Bin && !unary));
        if spaced && prev.is_some() {
            sp(&mut out);
        }
        // A thin space after operators like lim and sum.
        if !cx.tight && prev == Some(Class::Op) && matches!(class, Class::Ord | Class::Text | Class::Open | Class::Op) {
            sp(&mut out);
        }
        if class == Class::Text && b.plain().starts_with(' ') && out.last().map(|l| l.class) == Some(Class::Space) {
            out.pop();
        }
        out.push(b.clone());
        let last = i + 1 == n;
        if (spaced || (class == Class::Punct && !cx.tight)) && !last {
            sp(&mut out);
        }
        prev = Some(if unary { Class::Ord } else { class });
    }
    while out.last().map(|l| l.class) == Some(Class::Space) {
        out.pop();
    }
    let mut r = MBox::hcat(out);
    if items.len() == 1 {
        r.class = build(&items[0], cx).class;
    }
    r
}

/// Whether a linear piece needs parentheses after `/`.
fn needs_parens(s: &str) -> bool {
    let s = s.trim();
    if s.chars().count() <= 1 {
        return false;
    }
    if (s.starts_with('(') && s.ends_with(')')) || (s.starts_with('[') && s.ends_with(']')) {
        // Only if it's one group.
        let mut depth = 0;
        for (i, ch) in s.char_indices() {
            match ch {
                '(' | '[' => depth += 1,
                ')' | ']' => {
                    depth -= 1;
                    if depth == 0 && i + ch.len_utf8() < s.len() {
                        return true;
                    }
                }
                _ => {}
            }
        }
        return false;
    }
    s.chars().any(|c| c == ' ' || matches!(class_of(c), Class::Bin | Class::Rel) || c == '/')
}

fn parens(b: MBox, cx: &Cx) -> MBox {
    if needs_parens(&b.plain()) {
        MBox::hcat(vec![MBox::text("(", &cx.style), b, MBox::text(")", &cx.style)])
    } else {
        b
    }
}

fn frac(c: &Content, cx: &Cx) -> MBox {
    let num = field(c, "num").unwrap_or_default();
    let den = field(c, "denom").unwrap_or_default();
    let vertical = !format!("{:?}", c.get_by_name("style")).to_lowercase().contains("horizontal")
        && !format!("{:?}", c.get_by_name("style")).to_lowercase().contains("skewed");
    if cx.display && vertical {
        let n = build(&num, cx);
        let d = build(&den, cx);
        let w = n.width().max(d.width()) + 2;
        let rule = MBox::rule(w, "─", &cx.style);
        return MBox::vstack(vec![n, rule, d], 1);
    }
    let icx = cx.inline();
    let n = parens(flatten(build(&num, &icx)), cx);
    let d = parens(flatten(build(&den, &icx)), cx);
    MBox::hcat(vec![n, MBox::text("/", &cx.style), d])
}

fn binom(c: &Content, cx: &Cx) -> MBox {
    let upper = field(c, "upper").unwrap_or_default();
    let lower = field_contents(c, "lower");
    if cx.display {
        let u = build(&upper, cx);
        let l = MBox::hcat(lower.iter().map(|x| build(x, cx)).collect());
        let inner = MBox::vstack(vec![u, l], 0);
        return delimit(inner, '(', ')', cx);
    }
    let icx = cx.inline();
    let mut parts = vec![MBox::text("C(", &cx.style), flatten(build(&upper, &icx)), MBox::text(", ", &cx.style)];
    parts.extend(lower.iter().map(|x| flatten(build(x, &icx))));
    parts.push(MBox::text(")", &cx.style));
    MBox::hcat(parts)
}

const SUPERS: &[(char, char)] = &[
    ('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'), ('7', '⁷'), ('8', '⁸'), ('9', '⁹'),
    ('+', '⁺'), ('−', '⁻'), ('-', '⁻'), ('=', '⁼'), ('(', '⁽'), (')', '⁾'), ('n', 'ⁿ'), ('i', 'ⁱ'), ('a', 'ᵃ'), ('b', 'ᵇ'),
    ('c', 'ᶜ'), ('d', 'ᵈ'), ('e', 'ᵉ'), ('f', 'ᶠ'), ('g', 'ᵍ'), ('h', 'ʰ'), ('j', 'ʲ'), ('k', 'ᵏ'), ('l', 'ˡ'), ('m', 'ᵐ'),
    ('o', 'ᵒ'), ('p', 'ᵖ'), ('r', 'ʳ'), ('s', 'ˢ'), ('t', 'ᵗ'), ('u', 'ᵘ'), ('v', 'ᵛ'), ('w', 'ʷ'), ('x', 'ˣ'), ('y', 'ʸ'),
    ('z', 'ᶻ'), ('T', 'ᵀ'), ('A', 'ᴬ'), ('B', 'ᴮ'), ('D', 'ᴰ'), ('E', 'ᴱ'), ('G', 'ᴳ'), ('H', 'ᴴ'), ('I', 'ᴵ'), ('J', 'ᴶ'),
    ('K', 'ᴷ'), ('L', 'ᴸ'), ('M', 'ᴹ'), ('N', 'ᴺ'), ('O', 'ᴼ'), ('P', 'ᴾ'), ('R', 'ᴿ'), ('U', 'ᵁ'), ('V', 'ⱽ'), ('W', 'ᵂ'),
    ('α', 'ᵅ'), ('β', 'ᵝ'), ('γ', 'ᵞ'), ('δ', 'ᵟ'), ('θ', 'ᶿ'), ('φ', 'ᵠ'), ('χ', 'ᵡ'), ('∗', '*'), ('*', '*'), (' ', ' '),
    ('′', '′'), ('∞', '∞'),
];

const SUBS: &[(char, char)] = &[
    ('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'), ('7', '₇'), ('8', '₈'), ('9', '₉'),
    ('+', '₊'), ('−', '₋'), ('-', '₋'), ('=', '₌'), ('(', '₍'), (')', '₎'), ('a', 'ₐ'), ('e', 'ₑ'), ('h', 'ₕ'), ('i', 'ᵢ'),
    ('j', 'ⱼ'), ('k', 'ₖ'), ('l', 'ₗ'), ('m', 'ₘ'), ('n', 'ₙ'), ('o', 'ₒ'), ('p', 'ₚ'), ('r', 'ᵣ'), ('s', 'ₛ'), ('t', 'ₜ'),
    ('u', 'ᵤ'), ('v', 'ᵥ'), ('x', 'ₓ'), ('β', 'ᵦ'), ('γ', 'ᵧ'), ('ρ', 'ᵨ'), ('φ', 'ᵩ'), ('χ', 'ᵪ'), (' ', ' '),
];

fn map_script(s: &str, table: &[(char, char)]) -> Option<String> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 6 {
        return None;
    }
    s.chars().map(|c| table.iter().find(|(a, _)| *a == c).map(|(_, b)| *b)).collect()
}

/// Unicode superscript of a piece of text, if every character has one.
pub fn superscript(s: &str) -> Option<String> {
    map_script(s, SUPERS)
}

pub fn subscript(s: &str) -> Option<String> {
    map_script(s, SUBS)
}

fn is_large_op(b: &MBox) -> bool {
    let p = b.plain();
    let t = p.trim();
    b.class == Class::Op && (t.chars().count() == 1 || matches!(t, "lim" | "max" | "min" | "sup" | "inf" | "lim sup" | "lim inf" | "argmax" | "argmin" | "det" | "Pr"))
}

fn attach(c: &Content, cx: &Cx) -> MBox {
    let base_c = field(c, "base").unwrap_or_default();
    let base = build(&base_c, cx);
    let get = |n: &str| field(c, n);
    let (t, b) = (get("t"), get("b"));
    let (tr, br) = (get("tr"), get("br"));
    let (tl, bl) = (get("tl"), get("bl"));
    let class = base.class;
    let integral = base.plain().trim().starts_with('∫') || base.plain().trim().starts_with('∮');

    // Limits above and below big operators in displayed formulas.
    let stacked = cx.display && is_large_op(&base) && !integral && (t.is_some() || b.is_some());
    if stacked {
        let small = cx.script();
        let mut parts = Vec::new();
        let mut base_index = 0;
        if let Some(t) = &t {
            parts.push(build(t, &small));
            base_index = 1;
        }
        parts.push(base.clone());
        if let Some(b) = &b {
            parts.push(build(b, &small));
        }
        let mut r = MBox::vstack(parts, base_index);
        r.class = Class::Op;
        // Scripts on the right of a stacked operator, if any.
        if tr.is_some() || br.is_some() {
            r = side_scripts(r, tr, br, cx);
        }
        return r;
    }

    let sup = t.or(tr);
    let sub = b.or(br);
    let mut r = side_scripts(base, sup, sub, cx);
    if tl.is_some() || bl.is_some() {
        let pre = side_scripts(MBox::empty(), tl, bl, cx);
        r = MBox::hcat(vec![pre, r]);
    }
    r.class = if class == Class::Op { Class::Op } else { Class::Ord };
    r
}

fn side_scripts(base: MBox, sup: Option<Content>, sub: Option<Content>, cx: &Cx) -> MBox {
    if sup.is_none() && sub.is_none() {
        return base;
    }
    let icx = cx.script();
    let sup_b = sup.as_ref().map(|s| flatten(build(s, &icx)));
    let sub_b = sub.as_ref().map(|s| flatten(build(s, &icx)));
    // Primes stay primes.
    let sup_txt = sup_b.as_ref().map(|b| b.plain());
    let sub_txt = sub_b.as_ref().map(|b| b.plain());
    let sup_u = match &sup_txt {
        Some(s) if s.chars().all(|c| matches!(c, '′' | '″' | '‴')) => Some(s.clone()),
        Some(s) => superscript(s),
        None => Some(String::new()),
    };
    let sub_u = match &sub_txt {
        Some(s) => subscript(s),
        None => Some(String::new()),
    };
    if let (Some(su), Some(sb)) = (&sup_u, &sub_u) {
        let mut parts = vec![base];
        if !sb.is_empty() {
            parts.push(MBox::text(sb, &cx.style));
        }
        if !su.is_empty() {
            parts.push(MBox::text(su, &cx.style));
        }
        return MBox::hcat(parts);
    }
    if cx.display {
        // Scripts above and below the baseline, to the right of the base.
        let sup_box = sup.as_ref().map(|s| build(s, &icx));
        let sub_box = sub.as_ref().map(|s| build(s, &icx));
        let w = sup_box.as_ref().map(|b| b.width()).unwrap_or(0).max(sub_box.as_ref().map(|b| b.width()).unwrap_or(0));
        let mut col = Vec::new();
        let mut base_idx = 0;
        if let Some(s) = sup_box {
            col.push(s.pad(0, w));
            base_idx = 1;
        }
        col.push(MBox::text(&" ".repeat(w.max(1)), &mstyle()));
        if let Some(s) = sub_box {
            col.push(s);
        }
        let scripts = MBox::vstack_left_base(col, base_idx);
        return MBox::hcat(vec![base, scripts]);
    }
    // Linear: x_(k+1)^(2).
    let mut parts = vec![base];
    if let Some(s) = sub_b {
        parts.push(MBox::text("_", &cx.style));
        parts.push(paren_script(s, cx));
    }
    if let Some(s) = sup_b {
        parts.push(MBox::text("^", &cx.style));
        parts.push(paren_script(s, cx));
    }
    MBox::hcat(parts)
}

fn paren_script(b: MBox, cx: &Cx) -> MBox {
    if b.plain().chars().count() > 1 {
        MBox::hcat(vec![MBox::text("(", &cx.style), b, MBox::text(")", &cx.style)])
    } else {
        b
    }
}

impl MBox {
    /// Left-aligned stack with a chosen baseline box.
    fn vstack_left_base(boxes: Vec<MBox>, base_idx: usize) -> MBox {
        let w = boxes.iter().map(|b| b.width()).max().unwrap_or(0);
        let mut rows = Vec::new();
        let mut base = 0;
        for (i, b) in boxes.into_iter().enumerate() {
            let b = b.square();
            if i == base_idx {
                base = rows.len() + b.base;
            }
            for mut r in b.rows {
                while r.len() < w {
                    r.push(Cell::blank());
                }
                rows.push(r);
            }
        }
        MBox { rows, base, class: Class::Ord }
    }
}

fn root(c: &Content, cx: &Cx) -> MBox {
    let radicand = build(&field(c, "radicand").unwrap_or_default(), cx);
    let index = field(c, "index").map(|i| flatten(build(&i, &cx.inline())).plain());
    let sign = match index.as_deref().map(str::trim) {
        None | Some("") => "√".to_string(),
        Some("3") => "∛".to_string(),
        Some("4") => "∜".to_string(),
        Some(i) => format!("{}√", superscript(i).unwrap_or_else(|| format!("{i}"))),
    };
    if cx.display && radicand.is_flat() {
        let w = radicand.width();
        let bar = MBox::rule(w, "_", &cx.style);
        let inner = MBox::vstack(vec![bar, radicand], 1);
        let mut r = MBox::hcat(vec![MBox::text(&sign, &cx.style), inner]);
        r.class = Class::Ord;
        return r;
    }
    if !radicand.is_flat() {
        let d = delimit(radicand, '(', ')', cx);
        return MBox::hcat(vec![MBox::text(&sign, &cx.style), d]);
    }
    MBox::hcat(vec![MBox::text(&sign, &cx.style), parens(radicand, cx)])
}

fn lr(c: &Content, cx: &Cx) -> MBox {
    let body = field(c, "body").unwrap_or_default();
    let items = flat_children(&body);
    if items.len() >= 2 {
        let first = items[0].plain_text().to_string();
        let last = items[items.len() - 1].plain_text().to_string();
        let open = first.chars().next().filter(|_| first.chars().count() == 1);
        let close = last.chars().next().filter(|_| last.chars().count() == 1);
        if let (Some(o), Some(cl)) = (open, close) {
            if is_delim(o) && is_delim(cl) {
                let inner = sequence(&items[1..items.len() - 1], cx);
                if inner.height() > 1 {
                    return delimit(inner, o, cl, cx);
                }
                let mut r = MBox::hcat(vec![MBox::text(&first, &cx.style), inner, MBox::text(&last, &cx.style)]);
                r.class = Class::Ord;
                return r;
            }
        }
    }
    let mut r = sequence(&items, cx);
    r.class = Class::Ord;
    r
}

fn is_delim(c: char) -> bool {
    matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '|' | '‖' | '⟨' | '⟩' | '⌊' | '⌋' | '⌈' | '⌉' | '.' | '⟦' | '⟧')
}

/// Brackets as tall as the content, drawn with bracket pieces.
fn delimit(inner: MBox, open: char, close: char, cx: &Cx) -> MBox {
    let h = inner.height();
    let left = tall(open, h, inner.base, true, cx);
    let right = tall(close, h, inner.base, false, cx);
    let mut r = MBox::hcat(vec![left, inner, right]);
    r.class = Class::Ord;
    r
}

fn tall(d: char, h: usize, base: usize, _left: bool, cx: &Cx) -> MBox {
    let pieces: Option<(&str, &str, &str, &str)> = match d {
        '(' => Some(("⎛", "⎜", "⎝", "⎜")),
        ')' => Some(("⎞", "⎟", "⎠", "⎟")),
        '[' => Some(("⎡", "⎢", "⎣", "⎢")),
        ']' => Some(("⎤", "⎥", "⎦", "⎥")),
        '{' => Some(("⎧", "⎪", "⎩", "⎨")),
        '}' => Some(("⎫", "⎪", "⎭", "⎬")),
        '⌈' => Some(("⎡", "⎢", "⎢", "⎢")),
        '⌉' => Some(("⎤", "⎥", "⎥", "⎥")),
        '⌊' => Some(("⎢", "⎢", "⎣", "⎢")),
        '⌋' => Some(("⎥", "⎥", "⎦", "⎥")),
        '|' | '∣' => Some(("│", "│", "│", "│")),
        '‖' => Some(("‖", "‖", "‖", "‖")),
        '⟨' => Some(("╱", "⟨", "╲", "⟨")),
        '⟩' => Some(("╲", "⟩", "╱", "⟩")),
        '.' => Some((" ", " ", " ", " ")),
        _ => None,
    };
    let rows: Vec<Vec<Cell>> = if h <= 1 {
        vec![vec![Cell { text: if d == '.' { String::new() } else { d.to_string() }, style: cx.style.clone() }]]
    } else {
        let (top, mid, bot, center) = pieces.unwrap_or(("│", "│", "│", "│"));
        (0..h)
            .map(|i| {
                let t = if i == 0 {
                    top
                } else if i == h - 1 {
                    bot
                } else if i == h / 2 && matches!(d, '{' | '}') {
                    center
                } else {
                    mid
                };
                vec![Cell { text: t.to_string(), style: cx.style.clone() }]
            })
            .collect()
    };
    MBox { rows, base: if h <= 1 { 0 } else { base }, class: Class::Ord }
}

fn delims_of(c: &Content, default: (char, char)) -> (char, char) {
    let s = format!("{:?}", c.get_by_name("delim"));
    let pick = |s: &str| -> Option<(char, char)> {
        for (o, cl) in [('(', ')'), ('[', ']'), ('{', '}'), ('|', '|'), ('‖', '‖'), ('⟨', '⟩')] {
            if s.contains(&format!("'{o}'")) || s.contains(&format!("\"{o}\"")) {
                return Some((o, cl));
            }
        }
        if s.contains("None") && !s.contains("Some") {
            return Some(('.', '.'));
        }
        None
    };
    pick(&s).unwrap_or(default)
}

fn grid(rows: Vec<Vec<MBox>>, gap: usize) -> MBox {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|i| rows.iter().filter_map(|r| r.get(i)).map(|b| b.width()).max().unwrap_or(0))
        .collect();
    let mut lines = Vec::new();
    for r in rows {
        let mut parts = Vec::new();
        for (i, w) in widths.iter().enumerate() {
            let b = r.get(i).cloned().unwrap_or_else(MBox::empty);
            let extra = w - b.width();
            let mut b = b.pad(extra / 2, extra - extra / 2);
            if i + 1 < cols {
                b = b.pad(0, gap);
            }
            parts.push(b);
        }
        lines.push(MBox::hcat(parts));
    }
    let n = lines.len();
    let mut out = MBox::vstack_left(lines);
    // Baseline in the middle of the grid.
    if n > 0 {
        let h = out.height();
        out.base = h / 2;
    }
    out
}

fn matrix(c: &Content, cx: &Cx) -> MBox {
    let rows: Vec<Vec<Content>> = match c.get_by_name("rows") {
        Ok(Value::Array(a)) => a
            .iter()
            .map(|r| match r {
                Value::Array(cells) => cells
                    .iter()
                    .filter_map(|v| match v {
                        Value::Content(c) => Some(c.clone()),
                        _ => None,
                    })
                    .collect(),
                Value::Content(c) => vec![c.clone()],
                _ => vec![],
            })
            .collect(),
        _ => vec![],
    };
    let (o, cl) = delims_of(c, ('(', ')'));
    if !cx.display {
        let icx = cx.inline();
        let mut parts = vec![MBox::text(&o.to_string().replace('.', ""), &cx.style)];
        for (i, r) in rows.iter().enumerate() {
            if i > 0 {
                parts.push(MBox::text("; ", &cx.style));
            }
            for (j, cell) in r.iter().enumerate() {
                if j > 0 {
                    parts.push(MBox::text(", ", &cx.style));
                }
                parts.push(flatten(build(cell, &icx)));
            }
        }
        parts.push(MBox::text(&cl.to_string().replace('.', ""), &cx.style));
        return MBox::hcat(parts);
    }
    let boxes: Vec<Vec<MBox>> = rows.iter().map(|r| r.iter().map(|x| build(x, cx)).collect()).collect();
    let g = grid(boxes, 2).pad(1, 1);
    delimit(g, o, cl, cx)
}

fn vector(c: &Content, cx: &Cx) -> MBox {
    let children = field_contents(c, "children");
    let (o, cl) = delims_of(c, ('(', ')'));
    if !cx.display {
        let icx = cx.inline();
        let mut parts = vec![MBox::text(&o.to_string(), &cx.style)];
        for (i, x) in children.iter().enumerate() {
            if i > 0 {
                parts.push(MBox::text(", ", &cx.style));
            }
            parts.push(flatten(build(x, &icx)));
        }
        parts.push(MBox::text(&cl.to_string(), &cx.style));
        return MBox::hcat(parts);
    }
    let boxes: Vec<Vec<MBox>> = children.iter().map(|x| vec![build(x, cx)]).collect();
    let g = grid(boxes, 0).pad(1, 1);
    delimit(g, o, cl, cx)
}

fn cases(c: &Content, cx: &Cx) -> MBox {
    let children = field_contents(c, "children");
    if !cx.display {
        let icx = cx.inline();
        let mut parts = vec![MBox::text("{ ", &cx.style)];
        for (i, x) in children.iter().enumerate() {
            if i > 0 {
                parts.push(MBox::text("; ", &cx.style));
            }
            parts.push(flatten(build(x, &icx)));
        }
        return MBox::hcat(parts);
    }
    // Each case may have `&`: split into columns, left-aligned.
    let rows: Vec<Vec<MBox>> = children
        .iter()
        .map(|x| {
            let mut segs: Vec<Vec<Content>> = vec![vec![]];
            for item in flat_children(x) {
                if item.elem().name() == "align-point" {
                    segs.push(vec![]);
                } else {
                    segs.last_mut().unwrap().push(item);
                }
            }
            segs.iter().map(|s| sequence(s, cx)).collect()
        })
        .collect();
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1);
    let widths: Vec<usize> = (0..cols)
        .map(|i| rows.iter().filter_map(|r| r.get(i)).map(|b| b.width()).max().unwrap_or(0))
        .collect();
    let lines: Vec<MBox> = rows
        .into_iter()
        .map(|r| {
            let parts: Vec<MBox> = widths
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    let b = r.get(i).cloned().unwrap_or_else(MBox::empty);
                    let extra = w - b.width();
                    b.pad(0, extra + if i + 1 < cols { 3 } else { 0 })
                })
                .collect();
            MBox::hcat(parts)
        })
        .collect();
    let mut g = MBox::vstack_left(lines);
    g.base = g.height() / 2;
    let g = g.pad(1, 0);
    let left = tall('{', g.height(), g.base, true, cx);
    MBox::hcat(vec![left, g])
}

/// The accent's character from its debug form, e.g. `Accent('\u{304}')`.
fn accent_char(s: &str) -> Option<char> {
    if let Some(i) = s.find("\\u{") {
        let hex: String = s[i + 3..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        return u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
    }
    let inner = s.split('\'').nth(1)?;
    inner.chars().next()
}

fn accent(c: &Content, cx: &Cx) -> MBox {
    let base_c = field(c, "base").unwrap_or_default();
    let base = build(&base_c, cx);
    let mark = match c.get_by_name("accent") {
        Ok(v) => accent_char(&format!("{v:?}")).unwrap_or('\u{302}'),
        Err(_) => '\u{302}',
    };
    let combining = match mark {
        '\u{300}'..='\u{36F}' | '\u{20D0}'..='\u{20FF}' => mark,
        '^' | 'ˆ' => '\u{302}',
        '~' | '˜' => '\u{303}',
        '¯' | '‾' | '−' => '\u{304}',
        '˙' | '.' => '\u{307}',
        '¨' => '\u{308}',
        '→' => '\u{20D7}',
        '´' | '\'' => '\u{301}',
        '`' => '\u{300}',
        '˘' => '\u{306}',
        'ˇ' => '\u{30C}',
        _ => '\u{302}',
    };
    if base.is_flat() && base.width() == 1 {
        let mut b = base;
        b.rows[0][0].text.push(combining);
        return b;
    }
    let above = match combining {
        '\u{303}' => "~",
        '\u{304}' | '\u{305}' => "‾",
        '\u{20D7}' => "→",
        '\u{307}' => "˙",
        _ => "^",
    };
    let w = base.width();
    let top = if above == "→" {
        MBox::text(&format!("{}→", "─".repeat(w.saturating_sub(1))), &cx.style)
    } else if above == "‾" {
        MBox::rule(w, "_", &cx.style)
    } else {
        MBox::text(above, &cx.style)
    };
    if !cx.display {
        // One line only: mark after the base.
        return MBox::hcat(vec![base, MBox::text(&combining.to_string().replace(combining, above), &cx.style)]);
    }
    MBox::vstack(vec![top, base], 1)
}

fn line_over(body: MBox, over: bool, cx: &Cx) -> MBox {
    if !cx.display {
        let mut b = flatten(body);
        for cell in &mut b.rows[0] {
            cell.text.push(if over { '\u{305}' } else { '\u{332}' });
        }
        return b;
    }
    let w = body.width();
    if over {
        MBox::vstack(vec![MBox::rule(w, "_", &cx.style), body], 1)
    } else {
        MBox::vstack(vec![body, MBox::rule(w, "‾", &cx.style)], 0)
    }
}

fn brace(c: &Content, over: bool, cx: &Cx) -> MBox {
    let body = build(&field(c, "body").unwrap_or_default(), cx);
    let note = field(c, "annotation").map(|a| build(&a, &cx.inline()));
    if !cx.display {
        let mut parts = vec![body];
        if let Some(n) = note {
            parts.push(MBox::text(if over { "^(" } else { "_(" }, &cx.style));
            parts.push(flatten(n));
            parts.push(MBox::text(")", &cx.style));
        }
        return MBox::hcat(parts);
    }
    let w = body.width().max(3);
    let mid = w / 2;
    let line: String = (0..w)
        .map(|i| {
            if i == 0 {
                if over { '╭' } else { '╰' }
            } else if i == w - 1 {
                if over { '╮' } else { '╯' }
            } else if i == mid {
                if over { '┴' } else { '┬' }
            } else {
                '─'
            }
        })
        .collect();
    let mut faint = cx.style.clone();
    faint.dim = true;
    let rule = MBox::text(&line, &faint);
    let mut parts = Vec::new();
    if over {
        if let Some(n) = note {
            parts.push(n);
        }
        parts.push(rule);
        let base_idx = parts.len();
        parts.push(body);
        MBox::vstack(parts, base_idx)
    } else {
        parts.push(body);
        parts.push(rule);
        if let Some(n) = note {
            parts.push(n);
        }
        MBox::vstack(parts, 0)
    }
}
