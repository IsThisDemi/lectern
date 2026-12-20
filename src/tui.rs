//! The reader: a full-screen view that follows the file as it changes.

use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use std::ops::Range;

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use crossterm::{cursor, execute, terminal};

use lectern::annotations::{self, COLORS, Change, color_rgb};
use lectern::color::{Theme, mix};
use lectern::model::{Doc, Line, Rgb, Span, Style};
use crate::marks::{self, Marks};
use crate::render::{self, Rendered, Renderer, line_width, width};
use crate::world::{LecternWorld, SourceMap};
use crate::{Options, ansi};
use lectern::extract;

// ------------------------------------------------------------------ compiling in the background

struct Update {
    doc: Option<Doc>,
    errors: Vec<String>,
    millis: f64,
    sources: Option<SourceMap>,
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
                let sources = out.document.as_ref().map(|d| world.source_map(d));
                if updates.send(Update { doc, errors, millis: out.millis, sources }).is_err() {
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
    /// Choosing text to annotate (the selection is in `App::sel`).
    Select,
    /// Writing a note.
    Note { target: NoteTarget, input: String },
    /// The list of annotations: the one chosen, and the list.
    Marks { sel: usize, items: Vec<Item> },
}

enum NoteTarget {
    New(Vec<(usize, Range<usize>)>),
    Edit(String),
}

/// An annotation in the list: its index and the text it covers.
struct Item {
    index: usize,
    excerpt: String,
}

/// A word (or, with the mouse, a character) on a line of the view, as cells.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Spot {
    line: usize,
    start: usize,
    end: usize,
}

/// Selected text: from where it started to the cursor. Without a start,
/// just the word at the cursor.
#[derive(Clone, Copy)]
struct Sel {
    anchor: Option<Spot>,
    cursor: Spot,
}

impl Sel {
    /// First and last cell, as (line, cell).
    fn bounds(&self) -> ((usize, usize), (usize, usize)) {
        let c = self.cursor;
        match self.anchor {
            None => ((c.line, c.start), (c.line, c.end)),
            Some(a) => ((a.line, a.start).min((c.line, c.start)), (a.line, a.end).max((c.line, c.end))),
        }
    }

    /// The cells selected on `line`.
    fn on(&self, line: usize) -> Option<(usize, usize)> {
        let ((l0, c0), (l1, c1)) = self.bounds();
        if line < l0 || line > l1 {
            return None;
        }
        Some((if line == l0 { c0 } else { 0 }, if line == l1 { c1 } else { usize::MAX }))
    }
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
    marks: Marks,
    sources: SourceMap,
    /// Highlight color, as Postilla names it.
    color: String,
    sel: Option<Sel>,
    /// Where the mouse button went down.
    pressed: Option<Spot>,
    /// File and line to open in the editor.
    edit: Option<(PathBuf, u32)>,
    /// Page text each line of the view shows: page and lowest and highest unit.
    line_text: Vec<Option<(u32, u32, u32)>>,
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
        self.line_text = self
            .view
            .lines
            .iter()
            .map(|l| {
                let mut out: Option<(u32, u32, u32)> = None;
                for s in l {
                    let Some(src) = s.src else { continue };
                    let end = if src.exact { src.start + lectern::pagetext::visible_units(&s.text) as u32 } else { src.end() };
                    out = match out {
                        None => Some((src.page, src.start, end)),
                        Some((p, lo, hi)) if p == src.page => Some((p, lo.min(src.start), hi.max(end))),
                        o => o,
                    };
                }
                out
            })
            .collect();
        if self.sel.is_some() {
            self.sel = None;
            if matches!(self.mode, Mode::Select) {
                self.mode = Mode::Read;
            }
        }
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
        if matches!(self.mode, Mode::Select) {
            self.select_key(k);
            return Some(true);
        }
        if matches!(self.mode, Mode::Note { .. }) {
            self.note_key(k);
            return Some(true);
        }
        if matches!(self.mode, Mode::Marks { .. }) {
            self.marks_key(k);
            return Some(true);
        }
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
            Mode::Read | Mode::Select | Mode::Note { .. } | Mode::Marks { .. } => {}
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
            KeyCode::Char('v') => self.start_selecting(),
            KeyCode::Char('a') => self.open_marks(None),
            KeyCode::Char('e') => self.edit_source(),
            KeyCode::Char('E') => {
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

    fn select_key(&mut self, k: KeyEvent) {
        let Some(mut sel) = self.sel else {
            self.mode = Mode::Read;
            return;
        };
        let moved = match k.code {
            KeyCode::Esc | KeyCode::Char('q') => return self.done_selecting(),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('w') => self.next_word(sel.cursor, true),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Char('b') => self.next_word(sel.cursor, false),
            KeyCode::Down | KeyCode::Char('j') => self.word_below(sel.cursor, true),
            KeyCode::Up | KeyCode::Char('k') => self.word_below(sel.cursor, false),
            KeyCode::Char('0') | KeyCode::Home => {
                marks::words(&self.cells(sel.cursor.line)).first().map(|&(start, end)| Spot { line: sel.cursor.line, start, end })
            }
            KeyCode::Char('$') | KeyCode::End => {
                marks::words(&self.cells(sel.cursor.line)).last().map(|&(start, end)| Spot { line: sel.cursor.line, start, end })
            }
            KeyCode::Char('v') | KeyCode::Char(' ') => {
                sel.anchor = if sel.anchor.is_some() && k.code == KeyCode::Char(' ') { None } else { Some(sel.cursor) };
                self.sel = Some(sel);
                return;
            }
            KeyCode::Enter => return self.highlight(&self.color.clone()),
            KeyCode::Char(c @ '1'..='6') => return self.highlight(COLORS[c as usize - '1' as usize]),
            KeyCode::Char('n') => return self.note(),
            KeyCode::Char('x') | KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace => return self.remove(),
            KeyCode::Char('e') => return self.edit_source(),
            _ => return,
        };
        if let Some(spot) = moved {
            sel.cursor = spot;
            self.sel = Some(sel);
            self.reveal(spot.line);
        }
    }

    fn note_key(&mut self, k: KeyEvent) {
        let Mode::Note { input, .. } = &mut self.mode else { return };
        let newline = k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        match k.code {
            KeyCode::Esc => self.mode = Mode::Read,
            KeyCode::Enter if newline => input.push('\n'),
            KeyCode::Char('j') if k.modifiers.contains(KeyModifiers::CONTROL) => input.push('\n'),
            KeyCode::Enter => {
                let Mode::Note { target, input } = std::mem::replace(&mut self.mode, Mode::Read) else { return };
                self.save_note(target, input.trim_end().to_string());
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => input.clear(),
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => {}
        }
    }

    fn marks_key(&mut self, k: KeyEvent) {
        let Mode::Marks { sel, items } = &mut self.mode else { return };
        let n = items.len();
        let current = items.get(*sel).map(|it| it.index);
        match k.code {
            KeyCode::Esc | KeyCode::Char('a') | KeyCode::Char('q') => self.mode = Mode::Read,
            KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(n.saturating_sub(1)),
            KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
            KeyCode::Home | KeyCode::Char('g') => *sel = 0,
            KeyCode::End | KeyCode::Char('G') => *sel = n.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => *sel = (*sel + 8).min(n.saturating_sub(1)),
            KeyCode::PageUp | KeyCode::Char('b') => *sel = sel.saturating_sub(8),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                self.mode = Mode::Read;
                if let Some(i) = current {
                    self.jump_to(i);
                }
            }
            KeyCode::Char('n') | KeyCode::Char('e') => {
                if let Some(i) = current {
                    let a = &self.marks.list[i];
                    self.mode = Mode::Note { target: NoteTarget::Edit(a.id.clone()), input: a.body.clone() };
                }
            }
            KeyCode::Char(c @ '1'..='6') => {
                if let Some(i) = current {
                    self.recolor(i, COLORS[c as usize - '1' as usize]);
                    self.open_marks(Some(i));
                }
            }
            KeyCode::Char('x') | KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace => {
                if let Some(i) = current {
                    let id = self.marks.list[i].id.clone();
                    let keep = *sel;
                    self.save(&Change { removed: vec![id], saved: vec![] }, "Removed");
                    if self.marks.list.is_empty() {
                        self.mode = Mode::Read;
                    } else {
                        self.open_marks(None);
                        if let Mode::Marks { sel, items } = &mut self.mode {
                            *sel = keep.min(items.len() - 1);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------ annotations

    fn cells(&self, line: usize) -> Vec<marks::Cell> {
        self.view.lines.get(line).map(marks::cells).unwrap_or_default()
    }

    /// The word on `line` closest to column `col`.
    fn word_near(&self, line: usize, col: usize) -> Option<Spot> {
        let cells = self.cells(line);
        marks::words(&cells)
            .into_iter()
            .min_by_key(|&(a, b)| if col < cells[a].col { cells[a].col - col } else { col.saturating_sub(cells[b].col) })
            .map(|(start, end)| Spot { line, start, end })
    }

    /// The next (or previous) word in reading order.
    fn next_word(&self, from: Spot, forward: bool) -> Option<Spot> {
        let here = marks::words(&self.cells(from.line));
        let found = if forward {
            here.iter().find(|w| w.0 > from.end).copied()
        } else {
            here.iter().rev().find(|w| w.1 < from.start).copied()
        };
        if let Some((start, end)) = found {
            return Some(Spot { line: from.line, start, end });
        }
        let mut line = from.line;
        loop {
            line = if forward { line + 1 } else { line.checked_sub(1)? };
            if line >= self.view.lines.len() {
                return None;
            }
            let w = marks::words(&self.cells(line));
            let pick = if forward { w.first() } else { w.last() };
            if let Some(&(start, end)) = pick {
                return Some(Spot { line, start, end });
            }
        }
    }

    /// The word in the next (or previous) line with text, below (or above) this one.
    fn word_below(&self, from: Spot, down: bool) -> Option<Spot> {
        let col = self.cells(from.line).get(from.start).map(|c| c.col).unwrap_or(0);
        let mut line = from.line;
        loop {
            line = if down { line + 1 } else { line.checked_sub(1)? };
            if line >= self.view.lines.len() {
                return None;
            }
            if let Some(s) = self.word_near(line, col) {
                return Some(s);
            }
        }
    }

    /// Scrolls so that `line` is on screen.
    fn reveal(&mut self, line: usize) {
        let rows = self.page_rows();
        if line < self.top {
            self.top = line.saturating_sub(2);
        } else if line + 2 >= self.top + rows {
            self.top = (line + 3).saturating_sub(rows).min(self.max_top());
        }
    }

    /// Starts choosing text, at the first word on screen.
    fn start_selecting(&mut self) {
        let rows = self.page_rows();
        let spot = (self.top..(self.top + rows).min(self.view.lines.len())).find_map(|l| {
            marks::words(&self.cells(l)).first().map(|&(start, end)| Spot { line: l, start, end })
        });
        match spot {
            Some(cursor) => {
                self.sel = Some(Sel { anchor: None, cursor });
                self.mode = Mode::Select;
            }
            None => self.say("No text on screen to select"),
        }
    }

    /// What the selection covers in the page text, per page.
    fn selected(&self) -> Vec<(usize, Range<usize>)> {
        let mut out = Vec::new();
        let Some(sel) = self.sel else { return out };
        let ((l0, _), (l1, _)) = sel.bounds();
        for line in l0..=l1 {
            if let Some((a, b)) = sel.on(line) {
                let cells = self.cells(line);
                if !cells.is_empty() {
                    marks::ranges(&cells, a, b.min(cells.len() - 1), &mut out);
                }
            }
        }
        out
    }

    fn done_selecting(&mut self) {
        self.sel = None;
        self.mode = Mode::Read;
    }

    fn save(&mut self, change: &Change, done: &str) {
        let Some(doc) = &self.doc else { return };
        match self.marks.apply(change, doc) {
            Ok(()) => self.say(done),
            Err(e) => self.say(format!("Not saved: {e}")),
        }
    }

    /// Highlights the selection.
    fn highlight(&mut self, color: &str) {
        let ranges = self.selected();
        self.done_selecting();
        let Some(doc) = &self.doc else { return };
        if ranges.is_empty() {
            return self.say("Nothing selected");
        }
        self.color = color.to_string();
        let (change, _) = annotations::annotate(&doc.page_text, &self.marks.placed(), &ranges, color, "");
        self.save(&change, "Highlighted");
    }

    /// Writes a note on the selection, or changes the one already there.
    fn note(&mut self) {
        let ranges = self.selected();
        self.done_selecting();
        if ranges.is_empty() {
            return self.say("Nothing selected");
        }
        let existing = ranges.iter().flat_map(|(p, r)| self.marks.touching(*p, r)).find(|&i| self.marks.list[i].has_note());
        self.mode = match existing {
            Some(i) => Mode::Note { target: NoteTarget::Edit(self.marks.list[i].id.clone()), input: self.marks.list[i].body.clone() },
            None => Mode::Note { target: NoteTarget::New(ranges), input: String::new() },
        };
    }

    fn save_note(&mut self, target: NoteTarget, body: String) {
        let Some(doc) = &self.doc else { return };
        match target {
            NoteTarget::New(ranges) => {
                if body.trim().is_empty() {
                    return self.say("Empty note: nothing saved");
                }
                let (change, _) = annotations::annotate(&doc.page_text, &self.marks.placed(), &ranges, &self.color.clone(), &body);
                self.save(&change, "Note saved");
            }
            NoteTarget::Edit(id) => {
                let Some(i) = self.marks.list.iter().position(|a| a.id == id) else { return };
                let mut a = self.marks.list[i].clone();
                a.body = body;
                let page = self.marks.found.get(i).cloned().flatten().map(|f| f.page);
                let done = if a.has_note() { "Note saved" } else { "Note removed: the highlight stays" };
                self.save(&Change { removed: vec![], saved: vec![(a, page)] }, done);
            }
        }
    }

    /// Removes the annotations the selection touches.
    fn remove(&mut self) {
        let ranges = self.selected();
        self.done_selecting();
        let mut ids: Vec<String> = ranges.iter().flat_map(|(p, r)| self.marks.touching(*p, r)).map(|i| self.marks.list[i].id.clone()).collect();
        ids.dedup();
        if ids.is_empty() {
            return self.say("No highlights there");
        }
        let n = ids.len();
        self.save(&Change { removed: ids, saved: vec![] }, if n == 1 { "Removed" } else { "Removed them" });
    }

    fn recolor(&mut self, index: usize, color: &str) {
        let Some(a) = self.marks.list.get(index) else { return };
        let mut a = a.clone();
        a.color = color.to_string();
        self.color = color.to_string();
        let page = self.marks.found.get(index).cloned().flatten().map(|f| f.page);
        self.save(&Change { removed: vec![], saved: vec![(a, page)] }, "Color changed");
    }

    /// The first line of the view showing unit `unit` of page `page`.
    fn line_of(&self, page: usize, unit: usize) -> Option<usize> {
        let u = unit as u32;
        self.line_text.iter().position(|t| t.is_some_and(|(p, lo, hi)| p as usize == page && lo <= u && u < hi.max(lo + 1)))
    }

    /// The text of an annotation as it reads now, with its spaces.
    fn excerpt(&self, index: usize) -> String {
        let a = &self.marks.list[index];
        let Some(Some(f)) = self.marks.found.get(index) else { return format!("(not found) {}", a.anchor.text) };
        let Some(first) = self.line_of(f.page, f.range.start) else { return a.anchor.text.clone() };
        let mut out = String::new();
        for line in first..self.view.lines.len() {
            match self.line_text[line] {
                None => continue,
                Some((p, lo, _)) if p as usize != f.page || lo as usize >= f.range.end => break,
                _ => {}
            }
            if out.chars().count() > 400 {
                break;
            }
            // A new line: a space before what follows.
            let mut gap = true;
            for c in self.cells(line) {
                let inside = match c.pos {
                    marks::Pos::Unit(_, u) => f.range.contains(&(u as usize)),
                    marks::Pos::Whole(s) => (s.start as usize) < f.range.end && f.range.start < s.end() as usize,
                    marks::Pos::Gap => {
                        gap = true;
                        continue;
                    }
                    marks::Pos::None => continue,
                };
                if inside {
                    if gap && !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    out.push(c.ch);
                }
                gap = false;
            }
        }
        if out.is_empty() { a.anchor.text.clone() } else { out }
    }

    fn open_marks(&mut self, select: Option<usize>) {
        if self.marks.list.is_empty() {
            return self.say("No highlights yet: press v to select some text");
        }
        let mut order: Vec<usize> = (0..self.marks.list.len()).collect();
        order.sort_by_key(|&i| match self.marks.found.get(i).cloned().flatten() {
            Some(f) => (0, f.page, f.range.start),
            None => (1, 0, i),
        });
        let items: Vec<Item> = order.into_iter().map(|index| Item { index, excerpt: self.excerpt(index) }).collect();
        let sel = select.and_then(|s| items.iter().position(|it| it.index == s)).unwrap_or_else(|| {
            // The first one on screen or below.
            let here = self.top;
            items
                .iter()
                .position(|it| self.marks.found[it.index].as_ref().and_then(|f| self.line_of(f.page, f.range.start)).is_some_and(|l| l >= here))
                .unwrap_or(0)
        });
        self.mode = Mode::Marks { sel, items };
    }

    fn jump_to(&mut self, index: usize) {
        match self.marks.found.get(index).cloned().flatten().and_then(|f| self.line_of(f.page, f.range.start)) {
            Some(l) => self.top = l.saturating_sub(self.page_rows() / 3).min(self.max_top()),
            None => self.say("That text isn't in the document anymore"),
        }
    }

    /// Asks to edit the source where the screen (or the selection) is.
    fn edit_source(&mut self) {
        let at = match self.sel {
            Some(sel) => self.line_text.get(sel.cursor.line).cloned().flatten(),
            None => (self.top..self.view.lines.len()).find_map(|l| self.line_text[l]),
        };
        let target = at.and_then(|(p, lo, _)| self.sources.locate(p as usize, lo));
        self.edit = Some(target.unwrap_or((self.opts.file.clone(), 1)));
    }

    /// The spot under the mouse.
    fn spot_at(&self, column: u16, row: u16) -> Option<Spot> {
        let row = row as usize;
        if row >= self.page_rows() {
            return None;
        }
        let line = self.top + row;
        let cells = self.cells(line);
        if cells.is_empty() {
            return None;
        }
        let col = (column as usize).saturating_sub(self.margin());
        let i = cells.iter().rposition(|c| c.col <= col).unwrap_or(0);
        // The whole word under the mouse.
        let (start, end) = marks::words(&cells).into_iter().find(|w| w.0 <= i && i <= w.1).unwrap_or((i, i));
        Some(Spot { line, start, end })
    }

    fn mouse(&mut self, m: MouseEvent) -> bool {
        if !matches!(self.mode, Mode::Read | Mode::Select) {
            return false;
        }
        match m.kind {
            MouseEventKind::ScrollDown => self.scroll(3),
            MouseEventKind::ScrollUp => self.scroll(-3),
            MouseEventKind::Down(MouseButton::Left) => {
                self.pressed = self.spot_at(m.column, m.row);
                if self.pressed.is_none() {
                    self.done_selecting();
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some(start) = self.pressed else { return false };
                if m.row as usize + 1 >= self.page_rows() {
                    self.scroll(1);
                } else if m.row == 0 {
                    self.scroll(-1);
                }
                if let Some(cursor) = self.spot_at(m.column, m.row.min(self.page_rows() as u16 - 1)) {
                    self.sel = Some(Sel { anchor: Some(start), cursor });
                    self.mode = Mode::Select;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(start) = self.pressed.take() else { return false };
                let moved = self.sel.is_some_and(|s| s.cursor != start);
                if !moved {
                    // A click on a highlight opens it in the list.
                    let cell = self.cells(start.line).get(start.start).map(|c| c.pos);
                    let hit = cell.and_then(|pos| match pos {
                        marks::Pos::Unit(p, u) => self.marks.touching(p as usize, &(u as usize..u as usize + 1)).last().copied(),
                        marks::Pos::Whole(s) => self.marks.touching(s.page as usize, &(s.start as usize..s.end() as usize)).last().copied(),
                        _ => None,
                    });
                    self.done_selecting();
                    if let Some(i) = hit {
                        self.open_marks(Some(i));
                    }
                }
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------------ drawing

    fn draw(&mut self, out: &mut String) {
        out.clear();
        out.push_str("\x1b[?2026h");
        let pad = " ".repeat(self.margin());
        let rows = self.page_rows();
        let q: Option<Vec<char>> = self.search.as_deref().map(lower);
        let mut screen: Vec<Line> = Vec::with_capacity(rows);
        let mut gutter: Vec<Option<Span>> = vec![None; rows];
        if self.doc.is_none() {
            screen = self.waiting();
        } else {
            for i in 0..rows {
                let n = self.top + i;
                let Some(line) = self.view.lines.get(n) else {
                    screen.push(Vec::new());
                    continue;
                };
                let selected = self.sel.and_then(|s| s.on(n));
                let line = marks::decorate(line, &self.marks, selected, &self.theme);
                gutter[i] = marks::margin(&self.view.lines[n], &self.marks, &self.theme);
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
            Mode::Note { target, input } => {
                let w = self.text_width().saturating_sub(8).max(20);
                let mut lines: Vec<Line> = Vec::new();
                let about = match target {
                    NoteTarget::Edit(id) => self.marks.list.iter().position(|a| &a.id == id).map(|i| self.excerpt(i)),
                    NoteTarget::New(_) => None,
                };
                if let Some(t) = about {
                    for l in render::wrap(&[Span::new(format!("“{}”", truncate(&t, 3 * w)), Style { dim: true, italic: true, ..Default::default() })], w, 0) {
                        lines.push(l);
                    }
                    lines.push(Vec::new());
                }
                let text = format!("{input}▏");
                for para in text.split('\n') {
                    lines.extend(render::wrap(&[Span::plain(para.to_string())], w, 0));
                }
                lines.push(Vec::new());
                lines.push(vec![Span::new("Return saves · Alt+Return new line · Esc cancels", Style { dim: true, ..Default::default() })]);
                overlay(&mut screen, &self.theme, "Note", &lines, self.text_width());
            }
            Mode::Marks { sel, items } => self.overlay_marks(&mut screen, *sel, items),
            _ => {}
        }
        screen.resize(rows, Vec::new());
        for (i, line) in screen.iter().enumerate() {
            out.push_str(&format!("\x1b[{};1H", i + 1));
            match gutter.get(i).cloned().flatten().filter(|_| matches!(self.mode, Mode::Read | Mode::Select | Mode::Search(_))) {
                Some(m) if pad.len() >= 2 => {
                    out.push_str(&pad[..pad.len() - 2]);
                    ansi::line(&[m], &self.theme, out);
                    out.push(' ');
                }
                _ => out.push_str(&pad),
            }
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
        } else if let (Mode::Select, Some(sel)) = (&self.mode, self.sel) {
            let swatch = Style { bg: Some(bar), fg: Some(color_rgb(&self.color)), ..Default::default() };
            left.push(Span::new(if sel.anchor.is_some() { " Selecting " } else { " Select " }, strong.clone()));
            left.push(Span::new("●", swatch));
            // The note under the cursor, if there is one.
            let under = self.cells(sel.cursor.line).get(sel.cursor.start).map(|c| c.pos);
            let note = under.and_then(|pos| match pos {
                marks::Pos::Unit(p, u) => self.marks.touching(p as usize, &(u as usize..u as usize + 1)).into_iter().rev().find(|&i| self.marks.list[i].has_note()),
                _ => None,
            });
            match note {
                Some(i) => left.push(Span::new(format!("  {}", self.marks.list[i].body.replace('\n', " ")), base.clone())),
                None if sel.anchor.is_none() => left.push(Span::new("  move to where it starts, then v", base.clone())),
                None => {}
            }
            right.push(Span::new("   ⏎ highlight  ", base.clone()));
            right.extend(palette(&self.color, &base, &strong));
            right.push(Span::new(" n note  x remove  e edit  Esc ", base.clone()));
        } else if let Mode::Note { .. } = &self.mode {
            left.push(Span::new(" Note", strong));
        } else {
            let name = self.opts.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            left.push(Span::new(format!(" {name}"), strong));
            if let Some((note, at)) = &self.note {
                if at.elapsed() < Duration::from_secs(3) {
                    left.push(Span::new(format!("   {note}"), base.clone()));
                }
            }
            if let Some(e) = &self.marks.error {
                right.push(Span::new(format!("   {}", truncate(e, 40)), base.clone()));
            }
            if !self.errors.is_empty() && self.doc.is_some() {
                let red = Style { bg: Some(bar), fg: Some(self.theme.text(Rgb(220, 50, 47), Some(bar))), bold: true, ..Default::default() };
                let n = self.errors.len();
                let text = if n == 1 { "1 error, press E".to_string() } else { format!("{n} errors, press E") };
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

    fn overlay_marks(&self, screen: &mut [Line], sel: usize, items: &[Item]) {
        let h = screen.len().saturating_sub(4).max(3);
        let inner = self.text_width().saturating_sub(6).max(20);
        // Each annotation takes one line, two with a note.
        let mut lines: Vec<Line> = Vec::new();
        let mut first_of: Vec<usize> = Vec::new();
        for (i, it) in items.iter().enumerate() {
            first_of.push(lines.len());
            let a = &self.marks.list[it.index];
            let chosen = i == sel;
            let bg = chosen.then(|| mix(self.theme.panel(), self.theme.fg, 0.2));
            let dot = Style { fg: Some(color_rgb(&a.color)), bg, ..Default::default() };
            let text_st = Style { fg: Some(self.theme.fg), bg, bold: chosen, ..Default::default() };
            let found = self.marks.found.get(it.index).is_some_and(Option::is_some);
            let mut excerpt = it.excerpt.clone();
            if width(&excerpt) > inner.saturating_sub(3) {
                excerpt = truncate(&excerpt, inner.saturating_sub(4)) + "…";
            }
            let st = if found { text_st } else { Style { dim: true, ..text_st } };
            lines.push(pad_line(vec![Span::new(if a.has_note() { "● " } else { "▍ " }, dot), Span::new(excerpt, st)], inner, bg));
            if a.has_note() {
                let body = a.body.replace('\n', " ");
                let body = if width(&body) > inner.saturating_sub(3) { truncate(&body, inner.saturating_sub(4)) + "…" } else { body };
                lines.push(pad_line(vec![Span::new(format!("  {body}"), Style { dim: true, italic: true, bg, ..Default::default() })], inner, bg));
            }
        }
        let at = first_of.get(sel).copied().unwrap_or(0);
        let start = at.saturating_sub(h / 2).min(lines.len().saturating_sub(h));
        let mut shown: Vec<Line> = lines.into_iter().skip(start).take(h).collect();
        shown.push(Vec::new());
        let dim = Style { dim: true, ..Default::default() };
        let mut keys = vec![Span::new("⏎ go to  n note  ", dim.clone())];
        let current = items.get(sel).map(|it| self.marks.list[it.index].color.clone()).unwrap_or_default();
        keys.extend(palette(&current, &dim, &Style { bold: true, ..Default::default() }));
        keys.push(Span::new(" x remove  Esc close", dim));
        shown.push(keys);
        let title = format!("Highlights and notes ({})", items.len());
        overlay(screen, &self.theme, &title, &shown, self.text_width());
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
        ("v", "select text to highlight or annotate"),
        ("a", "highlights and notes"),
        ("e", "edit the source at this point"),
        ("/  n N", "search, next, previous match"),
        ("w  + -", "text width"),
        ("t", "light or dark theme"),
        ("i", "show or hide images"),
        ("E", "compile errors"),
        ("r", "recompile now"),
        ("q", "quit"),
    ];
    let mut lines = Vec::new();
    for (k, v) in keys {
        lines.push(vec![Span::new(format!("{k:<12}"), Style { bold: true, ..Default::default() }), Span::plain(v)]);
    }
    lines.push(Vec::new());
    lines.push(vec![Span::new("Selecting: ← → words, ↑ ↓ lines, v to start there,", Style { bold: true, ..Default::default() })]);
    lines.push(vec![Span::plain("then ⏎ highlight, 1-6 color, n note, x remove.")]);
    lines.push(vec![Span::plain("With the mouse: drag over text, click a highlight.")]);
    lines.push(Vec::new());
    lines.push(vec![Span::new("Highlights and notes are shared with Postilla.", Style { dim: true, ..Default::default() })]);
    lines.push(vec![Span::new("The document updates by itself when you save.", Style { dim: true, ..Default::default() })]);
    lines
}

/// A panel drawn over the text, centered.
/// The color keys: each digit followed by a dot in its color, the current one in bold.
fn palette(current: &str, base: &Style, strong: &Style) -> Vec<Span> {
    let mut spans = Vec::new();
    for (i, name) in COLORS.iter().enumerate() {
        let digit = if *name == current { strong } else { base };
        spans.push(Span::new(format!("{}", i + 1), digit.clone()));
        spans.push(Span::new("● ", Style { fg: Some(color_rgb(name)), dim: false, ..base.clone() }));
    }
    spans
}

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
    execute!(stdout, terminal::EnterAlternateScreen, cursor::Hide, EnableMouseCapture).map_err(|e| e.to_string())?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(std::io::stdout(), DisableMouseCapture, terminal::LeaveAlternateScreen, cursor::Show);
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
        marks: Marks::new(&opts.file),
        sources: SourceMap::default(),
        color: "yellow".into(),
        sel: None,
        pressed: None,
        edit: None,
        line_text: Vec::new(),
    };
    let result = event_loop(&mut app, &updates, &reload);
    let _ = execute!(stdout, DisableMouseCapture, terminal::LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
    result
}

fn event_loop(app: &mut App, updates: &Receiver<Update>, reload: &Sender<()>) -> Result<(), String> {
    let mut stdout = std::io::stdout();
    let mut buf = String::new();
    let mut dirty = true;
    let mut note_shown = false;
    let mut checked = Instant::now();
    loop {
        while let Ok(u) = updates.try_recv() {
            app.compiles += 1;
            app.errors = u.errors;
            app.millis = u.millis;
            if let Some(sources) = u.sources {
                app.sources = sources;
            }
            if let Some(doc) = u.doc {
                let first = app.doc.is_none();
                app.marks.resolve(&doc);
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
        // Postilla (or another Lectern) changed the annotations.
        if checked.elapsed() > Duration::from_millis(500) {
            checked = Instant::now();
            if app.marks.changed_on_disk() {
                app.marks.reload();
                if let Some(doc) = &app.doc {
                    app.marks.resolve(doc);
                }
                if let Mode::Marks { sel, .. } = app.mode {
                    let keep = sel;
                    app.open_marks(None);
                    if let Mode::Marks { sel, items } = &mut app.mode {
                        *sel = keep.min(items.len().saturating_sub(1));
                    }
                }
                app.say("Highlights updated");
                dirty = true;
            }
        }
        if let Some((file, line)) = app.edit.take() {
            if let Err(e) = open_editor(&file, line) {
                app.say(e);
            }
            let (c, r) = terminal::size().map(|(c, r)| (c as usize, r as usize)).unwrap_or((app.cols, app.rows));
            app.cols = c;
            app.rows = r;
            app.relayout();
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
            Event::Mouse(m) => {
                if app.mouse(m) {
                    dirty = true;
                }
            }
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

/// Opens a file in the terminal editor at a line, and comes back.
fn open_editor(file: &std::path::Path, line: u32) -> Result<(), String> {
    let configured = std::env::var("VISUAL").ok().or_else(|| std::env::var("EDITOR").ok()).filter(|e| !e.trim().is_empty());
    let command = configured.unwrap_or_else(|| {
        let found = |name: &str| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()));
        if found("nano") { "nano".into() } else { "vi".into() }
    });
    let mut parts = command.split_whitespace();
    let program = parts.next().ok_or("no editor")?.to_string();
    let mut args: Vec<String> = parts.map(str::to_string).collect();
    let name = std::path::Path::new(&program).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let path = file.to_string_lossy().to_string();
    match name.as_str() {
        "code" | "codium" | "cursor" | "code-insiders" => args.extend(["-g".to_string(), format!("{path}:{line}")]),
        "hx" | "helix" | "zed" | "subl" => args.push(format!("{path}:{line}")),
        _ => args.extend([format!("+{line}"), path]),
    }
    let mut stdout = std::io::stdout();
    let _ = execute!(stdout, DisableMouseCapture, terminal::LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
    let status = std::process::Command::new(&program).args(&args).status();
    let _ = terminal::enable_raw_mode();
    let _ = execute!(stdout, terminal::EnterAlternateScreen, cursor::Hide, EnableMouseCapture);
    match status {
        Ok(_) => Ok(()),
        Err(e) => Err(format!("Couldn't open {program}: {e}")),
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
