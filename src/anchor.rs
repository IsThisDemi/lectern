//! Finds annotated text again after the document changed.
//!
//! The same method Postilla uses, so both apps agree on where an annotation
//! is. An annotation keeps the text it covers (visible characters only, see
//! `pagetext`) and some text before and after it. It is looked for exactly
//! first, then by the text around it, then approximately.

use std::ops::Range;

pub const CONTEXT: usize = 90;
pub const MINIMUM_SCORE: f64 = 0.6;

/// What an annotation remembers of its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextAnchor {
    pub text: String,
    pub page_hint: usize,
    pub prefix: String,
    pub suffix: String,
}

/// Where an annotation is in the current document: `range` on `page`, in
/// units of the page text.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub page: usize,
    pub range: Range<usize>,
    pub exact: bool,
    pub score: f64,
}

fn string(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// The anchor for `range` of a page's text.
pub fn make_anchor(page: &[u16], index: usize, range: Range<usize>) -> TextAnchor {
    let pre = range.start.saturating_sub(CONTEXT)..range.start;
    let suf = range.end..(range.end + CONTEXT).min(page.len());
    TextAnchor { text: string(&page[range]), page_hint: index, prefix: string(&page[pre]), suffix: string(&page[suf]) }
}

pub fn resolve(anchor: &TextAnchor, pages: &[Vec<u16>]) -> Option<Found> {
    let needle: Vec<u16> = anchor.text.encode_utf16().collect();
    if needle.is_empty() || pages.is_empty() {
        return None;
    }
    let n = needle.len();
    let hint = anchor.page_hint.min(pages.len() - 1);
    let mut order: Vec<usize> = (0..pages.len()).collect();
    order.sort_by_key(|&p| (p.abs_diff(hint), p));

    // 1) The same text: first on its page, then on the nearby ones. If it
    //    appears more than once, the one with the right context wins.
    for &p in &order {
        let hits = occurrences(&needle, &pages[p]);
        let mut best: Option<(usize, usize)> = None;
        for h in hits {
            let score = context_score(anchor, &pages[p], h, n);
            if best.is_none_or(|(_, s)| score > s) {
                best = Some((h, score));
            }
        }
        if let Some((start, _)) = best {
            return Some(Found { page: p, range: start..start + n, exact: true, score: 1.0 });
        }
    }

    let mut best: Option<(usize, usize, usize, f64)> = None;
    let consider = |best: &mut Option<(usize, usize, usize, f64)>, p: usize, start: usize, len: usize, score: f64| {
        let total = score - p.abs_diff(hint).min(6) as f64 * 0.015;
        if best.is_none_or(|b| total > b.3) {
            *best = Some((p, start, len, total));
        }
    };

    // 2) The text changed but not what is around it: look before and after.
    let prefix: Vec<u16> = anchor.prefix.encode_utf16().collect();
    let suffix: Vec<u16> = anchor.suffix.encode_utf16().collect();
    let prefix_probe: &[u16] = if prefix.len() >= 25 { &prefix[prefix.len().saturating_sub(40)..] } else { &[] };
    let suffix_probe: &[u16] = if suffix.len() >= 25 { &suffix[..suffix.len().min(40)] } else { &[] };
    let step = if n > 400 { n / 40 } else { n / 120 }.max(1);
    let lengths: Vec<usize> = ((n / 2).max(1)..=n * 3 / 2 + 10).step_by(step).collect();
    for &p in &order {
        let units = &pages[p];
        let starts: Vec<usize> = occurrences(prefix_probe, units).into_iter().map(|s| s + prefix_probe.len()).collect();
        let ends = occurrences(suffix_probe, units);
        // Found on both sides: the annotated text is what lies in between,
        // even if it got longer or shorter.
        for &s in &starts {
            for &e in &ends {
                if e > s && e - s <= n * 3 + 40 {
                    consider(&mut best, p, s, e - s, span_score(&needle, &units[s..e]) + 0.05);
                }
            }
        }
        // Found on one side only: try several lengths and keep the best (the
        // text may have grown). Also when both sides matched, unless that was
        // nearly perfect: words added just before the annotation should not
        // end up inside it.
        if best.is_some_and(|b| b.3 >= 0.97) {
            continue;
        }
        for &s in &starts {
            for &len in &lengths {
                if s + len <= units.len() {
                    consider(&mut best, p, s, len, span_score(&needle, &units[s..s + len]));
                }
            }
        }
        for &e in &ends {
            for &len in &lengths {
                if e >= len {
                    consider(&mut best, p, e - len, len, span_score(&needle, &units[e - len..e]));
                }
            }
        }
    }

    // 3) Approximately, anywhere: a quick filter picks the places worth
    //    comparing, then a precise comparison decides.
    if best.is_none_or(|b| b.3 < 0.8) {
        for (p, start) in candidates(&needle, pages, 24) {
            consider(&mut best, p, start, n, window_score(&needle, &pages[p], start));
        }
    }

    let (p, start, len, score) = best?;
    if score < MINIMUM_SCORE {
        return None;
    }
    let count = pages[p].len();
    let len = len.min(count);
    let start = start.min(count - len);
    Some(Found { page: p, range: start..start + len, exact: false, score: score.min(0.99) })
}

/// How alike the saved text and a piece of the page are.
pub fn span_score(needle: &[u16], span: &[u16]) -> f64 {
    if span.is_empty() {
        return 0.0;
    }
    let common = lcs_length(needle, span) as f64;
    0.5 * (2.0 * common / (needle.len() + span.len()) as f64) + 0.5 * common / needle.len() as f64
}

pub fn occurrences(needle: &[u16], hay: &[u16]) -> Vec<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return vec![];
    }
    hay.windows(needle.len()).enumerate().filter(|(_, w)| *w == needle).map(|(i, _)| i).collect()
}

/// How well the text around `start` matches the saved context.
fn context_score(anchor: &TextAnchor, page: &[u16], start: usize, len: usize) -> usize {
    let pre: Vec<u16> = anchor.prefix.encode_utf16().collect();
    let pre = &pre[pre.len().saturating_sub(30)..];
    let suf: Vec<u16> = anchor.suffix.encode_utf16().take(30).collect();
    let mut score = 0;
    for (k, c) in pre.iter().rev().enumerate() {
        if start > k && page[start - 1 - k] == *c {
            score += 1;
        }
    }
    for (k, c) in suf.iter().enumerate() {
        if page.get(start + len + k) == Some(c) {
            score += 1;
        }
    }
    score
}

/// How alike `needle` and the page text near `start` are.
fn window_score(needle: &[u16], hay: &[u16], start: usize) -> f64 {
    let slack = needle.len() / 2 + 8;
    let lo = start.saturating_sub(slack / 2);
    let hi = (start + needle.len() + slack / 2).min(hay.len());
    if hi <= lo {
        return 0.0;
    }
    let window = &hay[lo..hi];
    let common = lcs_length(needle, window) as f64;
    let ratio = 2.0 * common / (needle.len() + window.len()) as f64;
    0.5 * ratio + 0.5 * common / needle.len() as f64
}

/// Length of the longest common subsequence, upper and lower case alike.
pub fn lcs_length(a: &[u16], b: &[u16]) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let a: Vec<u16> = a.iter().map(|&u| fold_case(u)).collect();
    let b: Vec<u16> = b.iter().map(|&u| fold_case(u)).collect();
    let mut prev = vec![0u32; b.len() + 1];
    let mut cur = prev.clone();
    for &ai in &a {
        for j in 1..=b.len() {
            cur[j] = if ai == b[j - 1] { prev[j - 1] + 1 } else { prev[j].max(cur[j - 1]) };
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()] as usize
}

/// Lowercase for Latin (accented letters too), Greek and Cyrillic capitals.
fn fold_case(u: u16) -> u16 {
    match u {
        0x41..=0x5A | 0xC0..=0xD6 | 0xD8..=0xDE | 0x391..=0x3A1 | 0x3A3..=0x3A9 | 0x410..=0x42F => u + 32,
        _ => u,
    }
}

/// Places worth comparing: the needle's characters against those of a
/// window sliding along each page.
fn candidates(needle: &[u16], pages: &[Vec<u16>], limit: usize) -> Vec<(usize, usize)> {
    use std::collections::HashMap;
    let mut target: HashMap<u16, i32> = HashMap::new();
    for &u in needle {
        *target.entry(u).or_default() += 1;
    }
    let n = needle.len();
    let step = (n / 8).max(4);
    let mut scored: Vec<(i32, usize, usize)> = Vec::new();
    for (p, u) in pages.iter().enumerate() {
        if u.len() < n {
            continue;
        }
        let mut window: HashMap<u16, i32> = HashMap::new();
        let mut overlap = 0;
        let add = |c: u16, window: &mut HashMap<u16, i32>, overlap: &mut i32| {
            let have = window.entry(c).or_default();
            if *have < *target.get(&c).unwrap_or(&0) {
                *overlap += 1;
            }
            *have += 1;
        };
        let remove = |c: u16, window: &mut HashMap<u16, i32>, overlap: &mut i32| {
            let have = window.entry(c).or_default();
            if *have <= *target.get(&c).unwrap_or(&0) {
                *overlap -= 1;
            }
            *have -= 1;
        };
        for &c in &u[..n] {
            add(c, &mut window, &mut overlap);
        }
        let mut start = 0;
        loop {
            if start % step == 0 {
                scored.push((overlap, p, start));
            }
            if start + n >= u.len() {
                break;
            }
            remove(u[start], &mut window, &mut overlap);
            add(u[start + n], &mut window, &mut overlap);
            start += 1;
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    let mut picked: Vec<(usize, usize)> = Vec::new();
    for (_, p, s) in scored {
        if picked.len() >= limit {
            break;
        }
        if !picked.iter().any(|&(q, t)| q == p && t.abs_diff(s) < n / 2) {
            picked.push((p, s));
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().filter(|u| !crate::pagetext::IGNORED.contains(u)).collect()
    }

    const INTRO: &str = "Fixed-point iteration rewrites the equation as x = g(x) and repeats the map from a starting guess.";
    const KEY: &str = "The iteration converges when the map pulls points closer together near the fixed point.";
    const BOUND: &str = "The error bound tells you in advance how many steps you need for a given accuracy.";

    fn anchor_for(page: &str, text: &str) -> TextAnchor {
        let p = units(page);
        let t = units(text);
        let start = occurrences(&t, &p)[0];
        make_anchor(&p, 0, start..start + t.len())
    }

    #[test]
    fn finds_unchanged_text() {
        let page = format!("{INTRO} {KEY} {BOUND}");
        let a = anchor_for(&page, KEY);
        let f = resolve(&a, &[units(&page)]).unwrap();
        assert!(f.exact);
        assert_eq!(string(&units(&page)[f.range]), a.text);
    }

    #[test]
    fn follows_text_to_another_page() {
        let page = format!("{INTRO} {KEY} {BOUND}");
        let a = anchor_for(&page, KEY);
        let f = resolve(&a, &[units(INTRO), units(&format!("{KEY} {BOUND}"))]).unwrap();
        assert_eq!(f.page, 1);
        assert_eq!(f.range.start, 0);
    }

    #[test]
    fn follows_edited_text() {
        let page = format!("{INTRO} {KEY} {BOUND}");
        let a = anchor_for(&page, KEY);
        let edited = KEY.replace("pulls points closer together", "pulls points together");
        let new_page = units(&format!("{INTRO} {edited} {BOUND}"));
        let f = resolve(&a, &[new_page.clone()]).unwrap();
        assert!(!f.exact);
        assert_eq!(string(&new_page[f.range]), string(&units(&edited)));
    }

    #[test]
    fn prefers_the_occurrence_with_the_same_context() {
        let page = format!("{KEY} {INTRO} {KEY} {BOUND}");
        let p = units(&page);
        let k = units(KEY);
        let second = occurrences(&k, &p)[1];
        let a = make_anchor(&p, 0, second..second + k.len());
        assert_eq!(resolve(&a, &[p]).unwrap().range.start, second);
    }

    #[test]
    fn gives_up_on_deleted_text() {
        let page = format!("{INTRO} {KEY} {BOUND}");
        let a = anchor_for(&page, KEY);
        assert!(resolve(&a, &[units(&format!("{INTRO} {BOUND}"))]).is_none());
    }
}
