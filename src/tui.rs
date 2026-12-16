//! The reader: a full-screen view that follows the file as it changes.

use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, terminal};

use lectern::color::{Theme, mix};
use lectern::model::{Doc, Line, Rgb, Span, Style};
use crate::render::{self, Rendered, Renderer, line_width, width};
use crate::world::LecternWorld;
use crate::{Options, ansi};
use lectern::extract;

// ------------------------------------------------------------------ compiling in the background

struct Update {
    doc: Option<Doc>,
    errors: Vec<String>,
    millis: f64,
}

fn worker(opts: &Options, updates: Sender<Update>, reload: Receiver<()>) -> Result<(), String> {
    let mut world = LecternWorld::new(&opts.root, &opts.file)?;
    let main = opts.file.clone();
    std::thread::Builder::new()
        .name("compile".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            loop {
                let out = world.compile();
                let errors = out
                    .errors
                    .iter()
                    .map(|e| match world.locate(e) {
                        Some(at) => format!("{at}: {}", e.message),
                        None => e.message.to_string(),
                    })
                    .collect();
                let doc = out.document.as_ref().map(extract::extract);
                if updates.send(Update { doc, errors, millis: out.millis }).is_err() {
                    return;
                }
                let mut deps = world.dependencies();
                if !deps.contains(&main) {
                    deps.push(main.clone());
                }
                let stamps: HashMap<PathBuf, Option<SystemTime>> = deps.into_iter().map(|p| {
                    let t = modified(&p);
                    (p, t)
                }).collect();
                // Wait for a change on disk or a reload request.
                loop {
                    match reload.recv_timeout(Duration::from_millis(250)) {
                        Ok(()) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    if stamps.iter().any(|(p, t)| modified(p) != *t) {
                        // Let the editor finish writing.
                        std::thread::sleep(Duration::from_millis(40));
                        break;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn modified(p: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

// ------------------------------------------------------------------ the terminal's background

/// Asks the terminal for its background color (OSC 11).
fn query_background() -> Option<Rgb> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let mut out = std::io::stdout();
    out.write_all(b"\x1b]11;?\x07").ok()?;
    out.flush().ok()?;
    let deadline = Instant::now() + Duration::from_millis(180);
    let mut buf = Vec::new();
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
        let mut fds = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let n = unsafe { libc::poll(&mut fds, 1, left.max(1)) };
        if n <= 0 {
            break;
        }
        let mut chunk = [0u8; 64];
        let r = unsafe { libc::read(0, chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
        if r <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..r as usize]);
        if buf.ends_with(b"\x07") || buf.ends_with(b"\x1b\\") {
            break;
        }
    }
    parse_osc11(&String::from_utf8_lossy(&buf))
}

fn parse_osc11(s: &str) -> Option<Rgb> {
    let rgb = s.split("rgb:").nth(1)?;
    let parts: Vec<u8> = rgb
        .split(['/', '\x07', '\x1b'])
        .take(3)
        .map(|h| {
            let digits = h.len().min(4);
            let v = u32::from_str_radix(h.get(..digits)?, 16).ok()?;
            let max = (1u32 << (4 * digits as u32)) - 1;
            Some((v * 255 / max.max(1)) as u8)
        })
        .collect::<Option<_>>()?;
    (parts.len() == 3).then(|| Rgb(parts[0], parts[1], parts[2]))
}

// ------------------------------------------------------------------ app

enum Mode {
    Read,
    Search(String),
    Outline(usize),
    Help,
    Errors,
}

struct App<'a> {
    opts: &'a Options,
    theme: Theme,
    doc: Option<Doc>,
    errors: Vec<String>,
    millis: f64,
    compiles: usize,
    view: Rendered,
    /// Width the view was laid out for.
    laid_out: usize,
    top: usize,
    cols: usize,
    rows: usize,
    cap: usize,
    mode: Mode,
    search: Option<String>,
    note: Option<(String, Instant)>,
    images: bool,
}

const CAPS: [usize; 4] = [72, 96, 120, 10_000];

impl<'a> App<'a> {
    fn text_width(&self) -> usize {
        let room = self.cols.saturating_sub(4).max(20);
        self.cap.min(room)
    }

    fn margin(&self) -> usize {
        self.cols.saturating_sub(self.text_width()) / 2
    }

    fn page_rows(&self) -> usize {
        self.rows.saturating_sub(1).max(1)
    }

    fn max_top(&self) -> usize {
        self.view.lines.len().saturating_sub(self.page_rows().saturating_sub(2).max(1))
    }

    fn relayout(&mut self) {
        let w = self.text_width();
        let old_len = self.view.lines.len().max(1);
        let old_w = self.laid_out;
        if let Some(doc) = &self.doc {
            let r = Renderer { theme: &self.theme, text_width: doc.text_width, images: self.images };
            self.view = r.doc(doc, w);
        } else {
            self.view = Rendered::default();
        }
        if old_w != 0 && old_w != w {
            // Same place in the document, roughly.
            self.top = self.top * self.view.lines.len() / old_len;
        }
        self.laid_out = w;
        self.top = self.top.min(self.max_top());
    }

    fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now()));
    }

    fn scroll(&mut self, delta: isize) {
        let top = self.top as isize + delta;
        self.top = top.clamp(0, self.max_top() as isize) as usize;
    }

    fn current_page(&self) -> usize {
        let probe = self.top + self.page_rows() / 3;
        self.view.pages.iter().rev().find(|(l, _)| *l <= probe).map(|p| p.1).unwrap_or(1)
    }

    fn goto_line(&mut self, line: usize) {
        self.top = line.saturating_sub(1).min(self.max_top());
    }

    fn matches(&self, q: &str) -> Vec<usize> {
        let q = lower(q);
        if q.is_empty() {
            return vec![];
        }
        self.view
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| find_all(&lower(&lectern::model::line_text(l)), &q).next().is_some())
            .map(|(i, _)| i)
            .collect()
    }

    fn next_match(&mut self, forward: bool) {
        let Some(q) = self.search.clone() else { return };
        let m = self.matches(&q);
        if m.is_empty() {
            self.say(format!("No results for “{q}”"));
            return;
        }
        let anchor = self.top + self.page_rows() / 3;
        let found = if forward {
            m.iter().find(|&&l| l > anchor).or(m.first())
        } else {
            m.iter().rev().find(|&&l| l < anchor).or(m.last())
        };
        if let Some(&l) = found {
            self.top = l.saturating_sub(self.page_rows() / 3).min(self.max_top());
            let pos = m.iter().position(|&x| x == l).unwrap_or(0) + 1;
            self.say(format!("“{q}”: {pos} of {}", m.len()));
        }
    }

    fn heading(&mut self, forward: bool) {
        let here = self.top + 1;
        let target = if forward {
            self.view.headings.iter().find(|a| a.line > here).map(|a| a.line)
        } else {
            self.view.headings.iter().rev().find(|a| a.line + 1 < here).map(|a| a.line)
        };
        match target {
            Some(l) => self.goto_line(l),
            None if forward => self.top = self.max_top(),
            None => self.top = 0,
        }
    }

    fn page(&mut self, forward: bool) {
        let here = self.top;
        let target = if forward {
            self.view.pages.iter().find(|(l, _)| *l > here).map(|p| p.0)
        } else {
            self.view.pages.iter().rev().find(|(l, _)| *l < here).map(|p| p.0)
        };
        if let Some(l) = target {
            self.top = l.min(self.max_top());
        }
    }

    fn set_width(&mut self, cap: usize) {
        self.cap = cap;
        self.relayout();
        let w = self.text_width();
        self.say(format!("Width: {w} columns"));
    }

    /// Handles a key. `None` asks for a recompile, `Some(false)` to quit.
    fn key(&mut self, k: KeyEvent) -> Option<bool> {
        if k.kind == KeyEventKind::Release {
            return Some(true);
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(k.code, KeyCode::Char('c')) {
            return Some(false);
        }
        let page = self.page_rows() as isize;
        match &mut self.mode {
            Mode::Search(input) => {
                match k.code {
                    KeyCode::Esc => self.mode = Mode::Read,
                    KeyCode::Enter => {
                        let q = input.trim().to_string();
                        self.mode = Mode::Read;
                        if q.is_empty() {
                            self.search = None;
                        } else {
                            self.search = Some(q);
                            self.top = self.top.saturating_sub(self.page_rows() / 3 + 1);
                            self.next_match(true);
                        }
                    }
                    KeyCode::Backspace => {
                        if input.pop().is_none() {
                            self.mode = Mode::Read;
                        }
                    }
                    KeyCode::Char(c) if !ctrl => input.push(c),
                    _ => {}
                }
                return Some(true);
            }
            Mode::Outline(sel) => {
                let n = self.view.headings.len();
                match k.code {
                    KeyCode::Esc | KeyCode::Char('o') | KeyCode::Char('q') | KeyCode::Tab => self.mode = Mode::Read,
                    KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(n.saturating_sub(1)),
                    KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                    KeyCode::Home | KeyCode::Char('g') => *sel = 0,
                    KeyCode::End | KeyCode::Char('G') => *sel = n.saturating_sub(1),
                    KeyCode::PageDown | KeyCode::Char(' ') => *sel = (*sel + 10).min(n.saturating_sub(1)),
                    KeyCode::PageUp | KeyCode::Char('b') => *sel = sel.saturating_sub(10),
                    KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                        let line = self.view.headings.get(*sel).map(|a| a.line);
                        self.mode = Mode::Read;
                        if let Some(l) = line {
                            self.goto_line(l);
                        }
                    }
                    _ => {}
                }
                return Some(true);
            }
            Mode::Help | Mode::Errors => {
                self.mode = Mode::Read;
                return Some(true);
            }
            Mode::Read => {}
        }
        match k.code {
            KeyCode::Char('q') => return Some(false),
            KeyCode::Esc => self.search = None,
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Enter => self.scroll(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll(-1),
            KeyCode::Char('d') => self.scroll(page / 2),
            KeyCode::Char('u') => self.scroll(-page / 2),
            KeyCode::PageDown | KeyCode::Char(' ') | KeyCode::Char('f') => self.scroll(page - 2),
            KeyCode::PageUp | KeyCode::Char('b') => self.scroll(-(page - 2)),
            KeyCode::Home | KeyCode::Char('g') => self.top = 0,
            KeyCode::End | KeyCode::Char('G') => self.top = self.max_top(),
            KeyCode::Char(']') | KeyCode::Right | KeyCode::Char('l') => self.heading(true),
            KeyCode::Char('[') | KeyCode::Left | KeyCode::Char('h') => self.heading(false),
            KeyCode::Char('}') | KeyCode::Char('J') => self.page(true),
            KeyCode::Char('{') | KeyCode::Char('K') => self.page(false),
            KeyCode::Char('/') => self.mode = Mode::Search(String::new()),
            KeyCode::Char('n') => self.next_match(true),
            KeyCode::Char('N') => self.next_match(false),
            KeyCode::Char('o') | KeyCode::Tab => {
                if self.view.headings.is_empty() {
                    self.say("The document has no headings");
                } else {
                    let here = self.top + 1;
                    let sel = self.view.headings.iter().rposition(|a| a.line <= here).unwrap_or(0);
                    self.mode = Mode::Outline(sel);
                }
            }
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('e') => {
                if self.errors.is_empty() {
                    self.say("No errors");
                } else {
                    self.mode = Mode::Errors;
                }
            }
            KeyCode::Char('t') => {
                let dark = !self.theme.dark;
                self.theme = Theme::new(dark, self.theme.truecolor, self.theme.color);
                self.laid_out = 0;
                self.relayout();
                self.say(if dark { "Dark theme" } else { "Light theme" });
            }
            KeyCode::Char('w') => {
                let i = CAPS.iter().position(|&c| c == self.cap).map(|i| (i + 1) % CAPS.len()).unwrap_or(1);
                self.set_width(CAPS[i]);
            }
            KeyCode::Char('+') | KeyCode::Char('=') => self.set_width(self.text_width() + 8),
            KeyCode::Char('-') => self.set_width(self.text_width().saturating_sub(8).max(30)),
            KeyCode::Char('i') => {
                self.images = !self.images;
                self.relayout();
                self.say(if self.images { "Images shown" } else { "Images hidden" });
            }
            KeyCode::Char('r') => return None,
            _ => {}
        }
        Some(true)
    }

    // ------------------------------------------------------------------ drawing

    fn draw(&mut self, out: &mut String) {
        out.clear();
        out.push_str("\x1b[?2026h");
        let pad = " ".repeat(self.margin());
        let rows = self.page_rows();
        let q: Option<Vec<char>> = self.search.as_deref().map(lower);
        let mut screen: Vec<Line> = Vec::with_capacity(rows);
        if self.doc.is_none() {
            screen = self.waiting();
        } else {
            for i in 0..rows {
                let line = self.view.lines.get(self.top + i).cloned().unwrap_or_default();
                screen.push(match &q {
                    Some(q) => highlight(&line, q),
                    None => line,
                });
            }
        }
        match &self.mode {
            Mode::Outline(sel) => self.overlay_outline(&mut screen, *sel),
            Mode::Help => overlay(&mut screen, &self.theme, "Keys", &help_lines(), self.text_width()),
            Mode::Errors => {
                let w = self.text_width().saturating_sub(4);
                let lines: Vec<Line> =
                    self.errors.iter().flat_map(|e| render::wrap(&[Span::plain(e.clone())], w, 2)).collect();
                overlay(&mut screen, &self.theme, "Compile errors", &lines, self.text_width())
            }
            _ => {}
        }
        screen.resize(rows, Vec::new());
        for (i, line) in screen.iter().enumerate() {
            out.push_str(&format!("\x1b[{};1H", i + 1));
            out.push_str(&pad);
            ansi::line(line, &self.theme, out);
            out.push_str("\x1b[K");
        }
        out.push_str(&format!("\x1b[{};1H", rows + 1));
        let status = self.status();
        ansi::line(&status, &self.theme, out);
        out.push_str("\x1b[K\x1b[?2026l");
    }

    fn waiting(&self) -> Vec<Line> {
        let rows = self.page_rows();
        let w = self.text_width();
        let mut lines = vec![Vec::new(); rows / 3];
        let muted = Style { fg: Some(self.theme.muted()), ..Default::default() };
        if self.compiles == 0 {
            lines.push(center(vec![Span::new("Compiling…", muted)], w));
        } else {
            let red = Style { fg: Some(self.theme.text(Rgb(220, 50, 47), None)), bold: true, ..Default::default() };
            lines.push(center(vec![Span::new("The document doesn’t compile", red)], w));
            lines.push(Vec::new());
            for e in &self.errors {
                lines.extend(render::wrap(&[Span::plain(e.clone())], w, 2));
            }
            lines.push(Vec::new());
            lines.push(center(vec![Span::new("It updates by itself as soon as you save.", muted)], w));
        }
        lines.truncate(rows);
        lines
    }

    fn status(&self) -> Line {
        let bar = self.theme.panel();
        let base = Style { bg: Some(bar), fg: Some(self.theme.muted()), ..Default::default() };
        let strong = Style { bg: Some(bar), fg: Some(self.theme.fg), bold: true, ..Default::default() };
        let mut left: Line = Vec::new();
        // Right side, most important first: dropped from the end when it doesn't fit.
        let mut right: Vec<Span> = Vec::new();
        if let Mode::Search(input) = &self.mode {
            left.push(Span::new(" Search: ", strong));
            left.push(Span::new(format!("{input}▏"), Style { bg: Some(bar), fg: Some(self.theme.fg), ..Default::default() }));
            right.push(Span::new("Return to search, Esc to cancel ", base.clone()));
        } else {
            let name = self.opts.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            left.push(Span::new(format!(" {name}"), strong));
            if let Some((note, at)) = &self.note {
                if at.elapsed() < Duration::from_secs(3) {
                    left.push(Span::new(format!("   {note}"), base.clone()));
                }
            }
            if !self.errors.is_empty() && self.doc.is_some() {
                let red = Style { bg: Some(bar), fg: Some(self.theme.text(Rgb(220, 50, 47), Some(bar))), bold: true, ..Default::default() };
                let n = self.errors.len();
                let text = if n == 1 { "1 error, press e".to_string() } else { format!("{n} errors, press e") };
                right.push(Span::new(format!("   {text}"), red));
            }
            if let Some(doc) = &self.doc {
                let total = self.view.lines.len().max(1);
                let pct = if self.top >= self.max_top() { 100 } else { ((self.top + self.page_rows()) * 100 / total).min(100) };
                right.push(Span::new(format!("   page {} of {}", self.current_page(), doc.pages), base.clone()));
                right.push(Span::new(format!("   {pct}%"), base.clone()));
            }
            if self.compiles > 0 {
                right.push(Span::new(format!("   {:.0} ms", self.millis), base.clone()));
            }
            right.push(Span::new("   ? keys ", base.clone()));
        }
        while !right.is_empty() && line_width(&left) + line_width(&right) > self.cols {
            right.pop();
        }
        let mut line: Line = left;
        let lw = line_width(&line);
        if lw > self.cols {
            let text = truncate(&lectern::model::line_text(&line), self.cols);
            line = vec![Span::new(text, base.clone())];
        }
        let used = line_width(&line) + line_width(&right);
        line.push(Span::new(" ".repeat(self.cols.saturating_sub(used)), base));
        line.extend(right);
        line
    }

    fn overlay_outline(&self, screen: &mut [Line], sel: usize) {
        let h = screen.len().saturating_sub(4).max(3);
        let n = self.view.headings.len();
        let start = sel.saturating_sub(h / 2).min(n.saturating_sub(h));
        let inner = self.text_width().saturating_sub(6).max(20);
        let mut lines: Vec<Line> = Vec::new();
        for (i, a) in self.view.headings.iter().enumerate().skip(start).take(h) {
            let indent = "  ".repeat(a.level.saturating_sub(1).min(4));
            let mut title = format!("{indent}{}", a.title);
            if width(&title) > inner {
                title = truncate(&title, inner.saturating_sub(1)) + "…";
            }
            let st = if i == sel {
                let bg = mix(self.theme.panel(), self.theme.fg, 0.2);
                Style { bg: Some(bg), fg: Some(self.theme.fg), bold: true, ..Default::default() }
            } else if a.level <= 1 {
                Style { bold: true, ..Default::default() }
            } else {
                Style::default()
            };
            let mut line = vec![Span::new(title, st.clone())];
            if i == sel {
                line = pad_line(line, inner, st.bg);
            }
            lines.push(line);
        }
        overlay(screen, &self.theme, "Contents", &lines, self.text_width());
    }
}

fn pad_line(mut line: Line, w: usize, bg: Option<Rgb>) -> Line {
    let lw = line_width(&line);
    if lw < w {
        line.push(Span::new(" ".repeat(w - lw), Style { bg, ..Default::default() }));
    }
    line
}

fn truncate(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut cur = 0;
    for c in s.chars() {
        let cw = width(c.encode_utf8(&mut [0; 4]));
        if cur + cw > w {
            break;
        }
        out.push(c);
        cur += cw;
    }
    out
}

fn center(line: Line, w: usize) -> Line {
    let lw = line_width(&line);
    let mut out = vec![Span::plain(" ".repeat(w.saturating_sub(lw) / 2))];
    out.extend(line);
    out
}

fn help_lines() -> Vec<Line> {
    let keys = [
        ("j k  ↑ ↓", "one line"),
        ("space  b", "one screen down, up"),
        ("d u", "half a screen"),
        ("g G", "top, bottom"),
        ("] [  → ←", "next, previous heading"),
        ("} {", "next, previous page"),
        ("o", "table of contents"),
        ("/  n N", "search, next, previous match"),
        ("w  + -", "text width"),
        ("t", "light or dark theme"),
        ("i", "show or hide images"),
        ("e", "compile errors"),
        ("r", "recompile now"),
        ("q", "quit"),
    ];
    let mut lines = Vec::new();
    for (k, v) in keys {
        lines.push(vec![Span::new(format!("{k:<12}"), Style { bold: true, ..Default::default() }), Span::plain(v)]);
    }
    lines.push(Vec::new());
    lines.push(vec![Span::new("The document updates by itself when you save.", Style { dim: true, ..Default::default() })]);
    lines
}

/// A panel drawn over the text, centered.
fn overlay(screen: &mut [Line], theme: &Theme, title: &str, body: &[Line], w: usize) {
    let inner = body.iter().map(|l| line_width(l)).max().unwrap_or(0).max(width(title) + 4).min(w.saturating_sub(4)).max(10);
    let bg = theme.panel();
    let border = Style { fg: Some(theme.faint()), bg: Some(bg), ..Default::default() };
    let h = (body.len() + 2).min(screen.len());
    let top = screen.len().saturating_sub(h) / 2;
    let left = w.saturating_sub(inner + 4) / 2;
    let resolve = |l: &Line| -> Line {
        l.iter()
            .map(|s| {
                let mut st = s.style.clone();
                if st.bg.is_none() {
                    st.bg = Some(bg);
                }
                if st.fg.is_none() {
                    st.fg = Some(if st.dim { theme.muted() } else { theme.fg });
                }
                Span::new(s.text.clone(), st)
            })
            .collect()
    };
    let title_st = Style { fg: Some(theme.fg), bg: Some(bg), bold: true, ..Default::default() };
    let mut rows: Vec<Line> = Vec::new();
    let t = format!(" {title} ");
    rows.push(vec![
        Span::new("╭─", border.clone()),
        Span::new(t.clone(), title_st),
        Span::new(format!("{}╮", "─".repeat((inner + 1).saturating_sub(width(&t)))), border.clone()),
    ]);
    for l in body.iter().take(h.saturating_sub(2)) {
        let mut l = l.clone();
        if line_width(&l) > inner {
            let text = truncate(&lectern::model::line_text(&l), inner);
            l = vec![Span::new(text, l.first().map(|s| s.style.clone()).unwrap_or_default())];
        }
        let mut row = vec![Span::new("│ ", border.clone())];
        let body = resolve(&l);
        let bw = line_width(&body);
        row.extend(body);
        row.push(Span::new(" ".repeat(inner.saturating_sub(bw)), Style { bg: Some(bg), ..Default::default() }));
        row.push(Span::new(" │", border.clone()));
        rows.push(row);
    }
    rows.push(vec![Span::new(format!("╰{}╯", "─".repeat(inner + 2)), border)]);
    for (i, row) in rows.into_iter().enumerate() {
        if let Some(target) = screen.get_mut(top + i) {
            let mut l = cut(target, left);
            let rest = skip(target, left + line_width(&row));
            l.extend(row);
            l.extend(rest);
            *target = l;
        }
    }
}

/// The first `w` columns of a line, padded.
fn cut(line: &[Span], w: usize) -> Line {
    let mut out = Vec::new();
    let mut cur = 0;
    'outer: for s in line {
        let mut text = String::new();
        for c in s.text.chars() {
            let cw = width(c.encode_utf8(&mut [0; 4]));
            if cur + cw > w {
                out.push(Span::new(text, s.style.clone()));
                break 'outer;
            }
            text.push(c);
            cur += cw;
        }
        out.push(Span::new(text, s.style.clone()));
    }
    if cur < w {
        out.push(Span::plain(" ".repeat(w - cur)));
    }
    out
}

/// A line without its first `w` columns.
fn skip(line: &[Span], w: usize) -> Line {
    let mut out = Vec::new();
    let mut cur = 0;
    for s in line {
        let mut text = String::new();
        for c in s.text.chars() {
            if cur >= w {
                text.push(c);
            }
            cur += width(c.encode_utf8(&mut [0; 4]));
        }
        if !text.is_empty() {
            out.push(Span::new(text, s.style.clone()));
        }
    }
    out
}

fn lower(s: &str) -> Vec<char> {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

fn find_all<'b>(hay: &'b [char], needle: &'b [char]) -> impl Iterator<Item = usize> + 'b {
    let n = needle.len();
    (0..hay.len().saturating_sub(n.saturating_sub(1))).filter(move |&i| n > 0 && i + n <= hay.len() && hay[i..i + n] == *needle)
}

/// Marks the matches of the search in a line.
fn highlight(line: &[Span], q: &[char]) -> Line {
    let hay = lower(&lectern::model::line_text(line));
    let mut marked = vec![false; hay.len()];
    let starts: Vec<usize> = find_all(&hay, q).collect();
    if starts.is_empty() {
        return line.to_vec();
    }
    for i in starts {
        for m in marked.iter_mut().skip(i).take(q.len()) {
            *m = true;
        }
    }
    let mut out: Line = Vec::new();
    let mut idx = 0;
    for s in line {
        for c in s.text.chars() {
            let mut st = s.style.clone();
            st.found = marked.get(idx).copied().unwrap_or(false);
            match out.last_mut() {
                Some(last) if last.style == st => last.text.push(c),
                _ => out.push(Span::new(c.to_string(), st)),
            }
            idx += 1;
        }
    }
    out
}

// ------------------------------------------------------------------ main loop

pub fn run(opts: &Options) -> Result<(), String> {
    let (tx, updates) = mpsc::channel();
    let (reload, reload_rx) = mpsc::channel();
    worker(opts, tx, reload_rx)?;

    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(|e| e.to_string())?;
    let bg = if opts.light.is_none() { query_background() } else { None };
    let dark = match opts.light {
        Some(light) => !light,
        None => bg.map(|c| lectern::color::luminance(c) < 0.35).unwrap_or(true),
    };
    let mut theme = Theme::new(dark, opts.truecolor, !opts.plain);
    if let Some(bg) = bg {
        theme = theme.with_bg(bg);
    }
    execute!(stdout, terminal::EnterAlternateScreen, cursor::Hide).map_err(|e| e.to_string())?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(std::io::stdout(), terminal::LeaveAlternateScreen, cursor::Show);
        let _ = terminal::disable_raw_mode();
        default_hook(info);
    }));

    let (cols, rows) = terminal::size().map(|(c, r)| (c as usize, r as usize)).unwrap_or((80, 24));
    let mut app = App {
        opts,
        theme,
        doc: None,
        errors: vec![],
        millis: 0.0,
        compiles: 0,
        view: Rendered::default(),
        laid_out: 0,
        top: 0,
        cols,
        rows,
        cap: opts.width,
        mode: Mode::Read,
        search: None,
        note: None,
        images: opts.images,
    };
    let result = event_loop(&mut app, &updates, &reload);
    let _ = execute!(stdout, terminal::LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
    result
}

fn event_loop(app: &mut App, updates: &Receiver<Update>, reload: &Sender<()>) -> Result<(), String> {
    let mut stdout = std::io::stdout();
    let mut buf = String::new();
    let mut dirty = true;
    let mut note_shown = false;
    loop {
        while let Ok(u) = updates.try_recv() {
            app.compiles += 1;
            app.errors = u.errors;
            app.millis = u.millis;
            if let Some(doc) = u.doc {
                let first = app.doc.is_none();
                app.doc = Some(doc);
                app.relayout();
                if !first {
                    app.say("Updated");
                }
            } else if app.doc.is_some() {
                app.say("Doesn’t compile: showing the last good version");
            }
            dirty = true;
        }
        if let Some((_, at)) = &app.note {
            let visible = at.elapsed() < Duration::from_secs(3);
            if visible != note_shown {
                note_shown = visible;
                dirty = true;
            }
        }
        if dirty {
            app.draw(&mut buf);
            stdout.write_all(buf.as_bytes()).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
            dirty = false;
        }
        if !event::poll(Duration::from_millis(100)).map_err(|e| e.to_string())? {
            continue;
        }
        match event::read().map_err(|e| e.to_string())? {
            Event::Key(k) => match app.key(k) {
                Some(true) => dirty = true,
                Some(false) => return Ok(()),
                None => {
                    let _ = reload.send(());
                    app.say("Recompiling…");
                    dirty = true;
                }
            },
            Event::Resize(c, r) => {
                app.cols = c as usize;
                app.rows = r as usize;
                app.relayout();
                dirty = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_terminal_background() {
        assert_eq!(parse_osc11("\x1b]11;rgb:1e1e/1e1e/1e1e\x07"), Some(Rgb(30, 30, 30)));
        assert_eq!(parse_osc11("\x1b]11;rgb:ff/ff/ff\x1b\\"), Some(Rgb(255, 255, 255)));
    }
}
