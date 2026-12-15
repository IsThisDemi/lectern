<h1 align="center">Lectern</h1>

<p align="center">
  <b>Read your Typst document in the terminal while you write it.</b><br>
  Open it in one pane, edit in another: every time you save, the page in front of you<br>
  updates in place. Real text, real formulas, no blurry pictures of PDF pages.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Typst-0.15.1-239dad" alt="Typst 0.15.1">
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux-terminal-1e4e79" alt="macOS and Linux">
  <img src="https://img.shields.io/badge/built%20with-Rust-a3341f" alt="Built with Rust">
</p>

<p align="center">
  <img src="docs/hero.png" width="760" alt="Lectern showing Typst notes on root finding: a colored note, a numbered formula with a stacked fraction, a theorem box with limits">
</p>

---

## Your document, one keystroke away

You write in an editor, in a terminal. To see how the document actually reads
you switch to a PDF viewer, find your place again, squint at the page, switch
back. Lectern keeps the document right next to your editor, in a terminal of
its own, so checking it is just switching tabs.

```sh
lectern notes.typ
```

Lectern compiles the file with the Typst compiler, rebuilds the result as text
sized for your terminal, and watches every file the document uses. Save, and it
redraws in a few milliseconds without losing your place. If the document stops
compiling, the last good version stays on screen and the error is one key away.

<p align="center">
  <img src="docs/live.gif" width="900" alt="An editor on the left and Lectern on the right: a sentence is typed in the source and appears in Lectern when the file is saved">
</p>

## What it shows

- 📐 **Formulas you can read.** On their own line, formulas are laid out in two
  dimensions: stacked fractions, limits under `lim` and `∑`, matrices,
  cases, roots and braces. Inside a sentence they stay on one line,
  like `xₖ₊₁ = xₖ − f(xₖ)/f′(xₖ)`. Numbering is kept on the right.
- 🎨 **Your colors, readable.** Colored text, highlights and boxes keep their
  colors, adjusted so they stay readable on a dark or light terminal. A pale
  background on paper becomes a soft tint of the same hue.
- 🗂️ **The whole structure.** Headings, paragraphs, bold and italic, lists and
  numbered lists, tables and grids, boxes with a side bar or a border, code
  blocks with their syntax colors, figures and captions, page breaks.
- 🖼️ **Images, and only images.** Pictures included in the document are drawn
  with colored quadrant blocks, four pixels per character. Pages themselves are never turned into images:
  everything else is text you can search and resize.
- 🔍 **Built for reading.** Jump between headings and pages, open the table of
  contents, search the whole document, narrow or widen the text column.
- ⚡ **Fast.** Recompiling after a save usually takes a few milliseconds, since
  Typst only redoes what changed.

<table>
  <tr>
    <td width="50%"><img src="docs/light.png" alt="Light theme with a table and an image drawn in the terminal"></td>
    <td width="50%"><img src="docs/outline.png" alt="Table of contents open over the document"></td>
  </tr>
  <tr>
    <td align="center">Light terminals, tables and images</td>
    <td align="center">Table of contents</td>
  </tr>
</table>

<p align="center">
  <img src="docs/search.png" width="560" alt="Search results highlighted in the text and in a code block">
</p>

## Install

You need [Rust](https://rustup.rs). Then:

```sh
cargo install --git https://github.com/IsThisDemi/lectern
```

Fonts come from your system and from the folder of the document; packages from
`@preview` are downloaded on first use, like with the Typst CLI.

## Keys

| Key | Does |
|---|---|
| `j` `k` `↑` `↓` | one line |
| `space` `b` | one screen down, up |
| `d` `u` | half a screen |
| `g` `G` | top, bottom |
| `]` `[` | next, previous heading |
| `}` `{` | next, previous page |
| `o` | table of contents |
| `/` `n` `N` | search, next, previous match |
| `w` `+` `-` | text width |
| `t` | light or dark theme |
| `i` | show or hide images |
| `e` | compile errors |
| `r` | recompile now |
| `?` | all keys |
| `q` | quit |

## Options

```sh
lectern notes.typ                # read, following changes
lectern --print notes.typ        # print the whole document and exit
lectern --width 80 notes.typ     # maximum width of the text column
lectern --root .. notes.typ      # project root, for imports outside the folder
lectern --light notes.typ        # light terminal background
lectern --plain notes.typ        # no colors
```

Lectern asks the terminal for its background color and picks a light or dark
theme by itself; `--light`, `--dark` and the `t` key override it. Output that
isn't a terminal, like a pipe, gets plain text.

## How it works

Lectern doesn't scrape the PDF. It runs the Typst compiler and walks the laid
out pages together with the tags Typst emits for accessible PDFs, which say
where each paragraph, heading, list, table and formula begins and ends. The
positions give the real line breaks, colors and numbering; the tags give the
structure. Formulas are read from their source structure and drawn on a grid of
characters.

## FAQ

**Does it work with any terminal?** Any terminal with 24-bit color looks best:
Terminal.app, iTerm2, Ghostty, kitty, WezTerm, Alacritty, the VS Code
terminal. `--256` is there for the others.

**Can I edit in it?** No, Lectern only reads. Keep your editor of choice in the
next pane.

**Why "Lectern"?** A lectern is the stand you rest a book on while you read
from it.
