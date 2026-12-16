//! Lines to terminal escape sequences.

use lectern::color::{Theme, ansi256};
use lectern::model::{Rgb, Span};

fn color(out: &mut String, c: Rgb, fg: bool, theme: &Theme) {
    let base = if fg { 38 } else { 48 };
    if theme.truecolor {
        out.push_str(&format!(";{base};2;{};{};{}", c.0, c.1, c.2));
    } else {
        out.push_str(&format!(";{base};5;{}", ansi256(c)));
    }
}

/// One line with colors; ends with all attributes reset.
pub fn line(spans: &[Span], theme: &Theme, out: &mut String) {
    for s in spans {
        let st = &s.style;
        let mut sgr = String::from("\x1b[0");
        if theme.color || st.raw_color {
            if let Some(fg) = st.fg {
                color(&mut sgr, fg, true, theme);
            }
            if let Some(bg) = st.bg {
                color(&mut sgr, bg, false, theme);
            }
        }
        if st.bold {
            sgr.push_str(";1");
        }
        if st.dim && st.fg.is_none() {
            sgr.push_str(";2");
        }
        if st.italic {
            sgr.push_str(";3");
        }
        if st.underline {
            sgr.push_str(";4");
        }
        if st.found {
            sgr.push_str(";7");
        }
        if st.strike {
            sgr.push_str(";9");
        }
        sgr.push('m');
        out.push_str(&sgr);
        out.push_str(&s.text);
    }
    out.push_str("\x1b[0m");
}

pub fn plain(spans: &[Span], out: &mut String) {
    for s in spans {
        out.push_str(&s.text);
    }
}
