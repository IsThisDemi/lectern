# Lectern

Read a Typst document in the terminal, and keep reading it while you write it.

    lectern notes.typ

Open it in one terminal, edit in another: every time you save, Lectern
recompiles and redraws in place, keeping your position.

## What you see

Lectern compiles the document with Typst and rebuilds it as text, instead of
showing pictures of the pages:

- headings, paragraphs, bold, italic, links, lists and numbered lists
- tables and grids, with borders when the document has them
- boxes with a background, a side bar or a border, in tints of their own colors
- code blocks with their syntax colors
- formulas: on one line inside a sentence, in two dimensions when they stand
  alone (stacked fractions, limits above and below sums, matrices, cases, roots)
- images included in the document, drawn with colored half blocks

Colors are adapted to the terminal's background, light or dark. If the
document stops compiling, the last good version stays on screen and the
error is one key away.

## Keys

| Key | |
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
| `q` | quit |

## Options

    lectern --print notes.typ     print the document and exit
    lectern --width 80 notes.typ  maximum text width
    lectern --plain notes.typ     no colors
    lectern --light notes.typ     terminal with a light background

`lectern --help` lists them all. Packages from `@preview` are downloaded on
first use, like with the Typst CLI.

## Build

    cargo install --path .
