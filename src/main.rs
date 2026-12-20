mod ansi;
mod dump;
mod marks;
mod render;
mod tui;
mod world;

use lectern::{color, extract};

use std::io::{IsTerminal, Write};
use std::path::PathBuf;

const HELP: &str = "\
Lectern: read a Typst document in the terminal

Usage: lectern [options] <file.typ>

  -p, --print        print the document and exit (automatic when output isn't a terminal)
  -w, --width <n>    maximum text width in columns (default 96)
      --root <dir>   project root folder (default: the file's folder)
      --plain        text only, no colors
      --light        terminal with a light background
      --dark         terminal with a dark background
      --256          use the 256-color palette
      --no-images    don't draw images
  -h, --help         this help
";

pub struct Options {
    pub file: PathBuf,
    pub root: PathBuf,
    pub width: usize,
    pub print: bool,
    pub plain: bool,
    pub light: Option<bool>,
    pub truecolor: bool,
    pub images: bool,
}

fn parse() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mut file = None;
    let mut root = None;
    let mut width = 96;
    let mut print = false;
    let mut plain = false;
    let mut light = None;
    let mut truecolor = std::env::var("COLORTERM").map(|v| v.contains("truecolor") || v.contains("24bit")).unwrap_or(true);
    let mut images = true;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-p" | "--print" => print = true,
            "-w" | "--width" => {
                width = args.next().and_then(|v| v.parse().ok()).ok_or("--width needs a number")?;
            }
            "--root" => root = Some(PathBuf::from(args.next().ok_or("--root needs a folder")?)),
            "--plain" => plain = true,
            "--light" => light = Some(true),
            "--dark" => light = Some(false),
            "--256" => truecolor = false,
            "--no-images" => images = false,
            "--json" => {
                let f = args.next().ok_or("--json needs a file")?;
                json_file(&f);
                std::process::exit(0);
            }
            "--dump" => {
                let f = args.next().ok_or("--dump needs a file")?;
                dump_file(&f);
                std::process::exit(0);
            }
            s if s.starts_with('-') && s.len() > 1 => return Err(format!("unknown option: {s}")),
            _ => file = Some(PathBuf::from(a)),
        }
    }
    let file = file.ok_or("no file to read")?;
    let file = std::fs::canonicalize(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let root = match root {
        Some(r) => std::fs::canonicalize(&r).map_err(|e| format!("{}: {e}", r.display()))?,
        None => file.parent().unwrap().to_path_buf(),
    };
    if !std::io::stdout().is_terminal() {
        print = true;
        if std::env::var_os("CLICOLOR_FORCE").is_none() {
            plain = true;
        }
    }
    Ok(Options { file, root, width: width.max(20), print, plain, light, truecolor, images })
}

/// The document as JSON, as other readers (the watch) receive it.
fn json_file(f: &str) {
    let file = std::fs::canonicalize(f).unwrap();
    let root = file.parent().unwrap().to_path_buf();
    let mut world = world::LecternWorld::new(&root, &file).unwrap();
    if let Some(doc) = world.compile().document {
        println!("{}", lectern::json::export(&extract::extract(&doc)));
    }
}

fn dump_file(f: &str) {
    let file = std::fs::canonicalize(f).unwrap();
    let root = file.parent().unwrap().to_path_buf();
    let mut world = world::LecternWorld::new(&root, &file).unwrap();
    let out = world.compile();
    if let Some(doc) = out.document {
        dump::dump(&doc);
    }
}

fn main() {
    let opts = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("lectern: {e}\n\n{HELP}");
            std::process::exit(2);
        }
    };
    if opts.print {
        std::process::exit(print_once(&opts));
    }
    if let Err(e) = tui::run(&opts) {
        eprintln!("lectern: {e}");
        std::process::exit(1);
    }
}

fn print_once(opts: &Options) -> i32 {
    let mut world = match world::LecternWorld::new(&opts.root, &opts.file) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("lectern: {e}");
            return 1;
        }
    };
    let out = world.compile();
    for e in &out.errors {
        eprintln!("error: {} ({})", e.message, world.locate(e).unwrap_or_default());
    }
    let Some(document) = out.document else { return 1 };
    let doc = extract::extract(&document);
    let dark = !opts.light.unwrap_or(false);
    let theme = color::Theme::new(dark, opts.truecolor, !opts.plain);
    let w = if std::io::stdout().is_terminal() {
        let cols = crossterm::terminal::size().map(|(c, _)| c as usize).unwrap_or(opts.width);
        opts.width.min(cols.max(20))
    } else {
        opts.width
    };
    let r = render::Renderer { theme: &theme, text_width: doc.text_width, images: opts.images && !opts.plain }.doc(&doc, w);
    let mut marks = marks::Marks::new(&opts.file);
    marks.resolve(&doc);
    let mut s = String::new();
    for l in &r.lines {
        let l = &marks::decorate(l, &marks, None, &theme);
        if opts.plain {
            ansi::plain(l, &mut s);
            let t = s.trim_end_matches(' ').len();
            s.truncate(t);
        } else {
            ansi::line(l, &theme, &mut s);
        }
        s.push('\n');
    }
    let _ = std::io::stdout().write_all(s.as_bytes());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every piece of text on screen knows where it is in the page text, the
    /// text Postilla reads from the PDF.
    #[test]
    fn text_on_screen_points_into_the_page_text() {
        let file = std::fs::canonicalize("samples/showcase.typ").unwrap();
        let mut world = world::LecternWorld::new(file.parent().unwrap(), &file).unwrap();
        let doc = extract::extract(&world.compile().document.unwrap());
        let theme = color::Theme::new(true, true, true);
        for w in [40, 96] {
            let r = render::Renderer { theme: &theme, text_width: doc.text_width, images: true }.doc(&doc, w);
            let mut checked = 0;
            for span in r.lines.iter().flatten() {
                let Some(src) = span.src.filter(|s| s.exact) else { continue };
                let visible: Vec<u16> = span.text.encode_utf16().filter(|u| !lectern::pagetext::IGNORED.contains(u)).collect();
                let page = &doc.page_text[src.page as usize];
                let at = src.start as usize;
                assert_eq!(page.get(at..at + visible.len()), Some(&visible[..]), "{:?} at width {w}", span.text);
                checked += 1;
            }
            assert!(checked > 100);
        }
    }
}
