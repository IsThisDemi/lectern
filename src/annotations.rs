//! Highlights and notes, shared with Postilla.
//!
//! They live next to the document, in `<name>.postilla.json`, the file
//! Postilla writes. Lectern reads them all, handwriting included, and
//! changes only what you change: every change reads the file again, edits
//! the annotations it touches and leaves everything else as it was.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::anchor::{self, Found, TextAnchor};
use crate::model::Rgb;

pub const COLORS: [&str; 6] = ["yellow", "green", "blue", "pink", "orange", "purple"];

/// A highlight color as Postilla draws it: a name, or "#RRGGBB".
pub fn color_rgb(name: &str) -> Rgb {
    match name {
        "yellow" => Rgb(252, 224, 74),
        "green" => Rgb(135, 240, 166),
        "blue" => Rgb(148, 209, 252),
        "pink" => Rgb(250, 166, 184),
        "orange" => Rgb(252, 186, 115),
        "purple" => Rgb(199, 168, 250),
        hex => {
            let h = hex.trim_start_matches('#');
            match u32::from_str_radix(h, 16) {
                Ok(v) if h.len() == 6 => Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8),
                _ => Rgb(252, 224, 74),
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub id: String,
    pub color: String,
    pub anchor: TextAnchor,
    /// The note; empty for a plain highlight.
    pub body: String,
}

impl Annotation {
    pub fn new(color: &str, anchor: TextAnchor, body: &str) -> Self {
        Annotation { id: new_id(), color: color.to_string(), anchor, body: body.to_string() }
    }

    pub fn has_note(&self) -> bool {
        !self.body.trim().is_empty()
    }
}

/// Handwriting: only where it is attached, to show that it is there.
#[derive(Clone, Debug)]
pub struct Ink {
    pub id: String,
    pub anchor: Option<TextAnchor>,
}

#[derive(Clone, Debug, Default)]
pub struct Annotations {
    pub list: Vec<Annotation>,
    pub ink: Vec<Ink>,
}

pub fn path_for(document: &Path) -> PathBuf {
    document.with_extension("postilla.json")
}

/// The annotations of a document (none if it has no file yet).
pub fn load(document: &Path) -> Result<Annotations, String> {
    let Some(v) = read(&path_for(document))? else { return Ok(Annotations::default()) };
    let objects = |key: &str| v.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let list = objects("annotations").iter().filter_map(annotation).collect();
    let ink = objects("ink")
        .iter()
        .filter_map(|o| Some(Ink { id: o.get("id")?.as_str()?.to_string(), anchor: o.get("anchor").and_then(text_anchor) }))
        .collect();
    Ok(Annotations { list, ink })
}

fn read(path: &Path) -> Result<Option<Value>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("can't read {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("can't read {}: {e}", path.display())),
    }
}

fn annotation(o: &Value) -> Option<Annotation> {
    Some(Annotation {
        id: o.get("id")?.as_str()?.to_string(),
        color: o.get("color").and_then(Value::as_str).unwrap_or("yellow").to_string(),
        anchor: text_anchor(o.get("anchor")?)?,
        body: o.get("body").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

fn text_anchor(o: &Value) -> Option<TextAnchor> {
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
    Some(TextAnchor {
        text: s("text")?,
        page_hint: o.get("page_hint").and_then(Value::as_u64).unwrap_or(0) as usize,
        prefix: s("prefix").unwrap_or_default(),
        suffix: s("suffix").unwrap_or_default(),
    })
}

// ------------------------------------------------------------------ changes

/// A change to the annotations: some go, some are added or rewritten.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub removed: Vec<String>,
    /// Added, or rewritten if one with the same id exists. With the page
    /// each was found on.
    pub saved: Vec<(Annotation, Option<usize>)>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.saved.is_empty()
    }
}

/// Applies a change to the file as it is on disk now.
pub fn apply(document: &Path, change: &Change) -> Result<(), String> {
    if change.is_empty() {
        return Ok(());
    }
    let path = path_for(document);
    let mut root = match read(&path)? {
        Some(Value::Object(m)) => m,
        Some(_) => return Err(format!("{} isn't an annotation file", path.display())),
        None => {
            let mut m = Map::new();
            m.insert("annotations".into(), Value::Array(vec![]));
            m.insert("ink".into(), Value::Array(vec![]));
            m.insert("version".into(), Value::from(1));
            m
        }
    };
    let list = root.entry("annotations").or_insert_with(|| Value::Array(vec![]));
    let Value::Array(list) = list else { return Err("the annotations in the file aren't a list".into()) };
    let id_of = |o: &Value| o.get("id").and_then(Value::as_str).map(str::to_string);
    let kept: Vec<&String> = change.saved.iter().map(|(a, _)| &a.id).collect();
    list.retain(|o| id_of(o).is_none_or(|id| !change.removed.contains(&id) || kept.contains(&&id)));
    for (a, page) in &change.saved {
        match list.iter_mut().find(|o| id_of(o).as_deref() == Some(a.id.as_str())) {
            Some(Value::Object(o)) => write_fields(o, a, *page),
            _ => {
                let mut o = Map::new();
                o.insert("id".into(), Value::from(a.id.clone()));
                o.insert("created_at".into(), Value::from(now_iso8601()));
                write_fields(&mut o, a, *page);
                list.push(Value::Object(o));
            }
        }
    }
    write(&path, &Value::Object(root))
}

fn write_fields(o: &mut Map<String, Value>, a: &Annotation, page: Option<usize>) {
    let mut anchor = Map::new();
    anchor.insert("text".into(), Value::from(a.anchor.text.clone()));
    anchor.insert("page_hint".into(), Value::from(a.anchor.page_hint));
    anchor.insert("prefix".into(), Value::from(a.anchor.prefix.clone()));
    anchor.insert("suffix".into(), Value::from(a.anchor.suffix.clone()));
    o.insert("anchor".into(), Value::Object(anchor));
    o.insert("kind".into(), Value::from(if a.has_note() { "note" } else { "highlight" }));
    o.insert("color".into(), Value::from(a.color.clone()));
    o.insert("body".into(), Value::from(a.body.clone()));
    if let Some(p) = page {
        o.insert("resolved_page".into(), Value::from(p));
    }
}

/// Writes the whole file at once, laid out like Postilla writes it.
fn write(path: &Path, v: &Value) -> Result<(), String> {
    let mut out = String::new();
    pretty(v, 0, &mut out);
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.lectern"));
    std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("can't save {}: {e}", path.display())
    })
}

/// JSON as Swift's encoder writes it: two-space indent, `"key" : value`,
/// keys in order.
fn pretty(v: &Value, depth: usize, out: &mut String) {
    let pad = |d: usize| "  ".repeat(d);
    match v {
        Value::Object(m) if !m.is_empty() => {
            out.push_str("{\n");
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for (i, k) in keys.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                out.push_str(&Value::from(k.as_str()).to_string());
                out.push_str(" : ");
                pretty(&m[*k], depth + 1, out);
                out.push_str(if i + 1 < keys.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push('}');
        }
        Value::Array(a) if !a.is_empty() => {
            out.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                pretty(x, depth + 1, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// An annotation and where it is now.
pub type Placed<'a> = (&'a Annotation, Option<&'a Found>);

/// Highlights (or notes) the given ranges, one annotation per page, the way
/// Postilla does: plain highlights under the new one are trimmed or removed,
/// highlights with a note stay whole and a new highlight goes around them.
pub fn annotate(pages: &[Vec<u16>], placed: &[Placed], ranges: &[(usize, Range<usize>)], color: &str, body: &str) -> (Change, Vec<String>) {
    let mut change = Change::default();
    let mut created = Vec::new();
    let note = !body.trim().is_empty();
    for (index, range) in ranges {
        let (index, range) = (*index, range.clone());
        let Some(page) = pages.get(index) else { continue };
        let existing: Vec<(&Annotation, Range<usize>)> = placed
            .iter()
            .filter_map(|(a, f)| {
                let f = (*f)?;
                (f.page == index && f.range.start < range.end && range.start < f.range.end).then(|| (*a, f.range.clone()))
            })
            .collect();
        let mut pieces = vec![range.clone()];
        if !note {
            for (_, r) in existing.iter().filter(|(a, _)| a.has_note()) {
                pieces = pieces.iter().flat_map(|p| subtract(r, p)).collect();
            }
            pieces.retain(|p| p.len() >= 2 || *p == range);
        }
        for (a, r) in existing.iter().filter(|(a, _)| !a.has_note()) {
            change.removed.push(a.id.clone());
            for (i, rest) in subtract(&range, r).into_iter().filter(|p| p.len() >= 2).enumerate() {
                let mut kept = if i == 0 { (*a).clone() } else { Annotation::new(&a.color, a.anchor.clone(), "") };
                kept.anchor = anchor::make_anchor(page, index, rest);
                change.saved.push((kept, Some(index)));
            }
        }
        for piece in pieces {
            let a = Annotation::new(color, anchor::make_anchor(page, index, piece), body);
            created.push(a.id.clone());
            change.saved.push((a, Some(index)));
        }
    }
    (change, created)
}

/// `range` without `cut`: zero, one or two pieces.
pub fn subtract(cut: &Range<usize>, range: &Range<usize>) -> Vec<Range<usize>> {
    if !(cut.start < range.end && range.start < cut.end) {
        return vec![range.clone()];
    }
    let mut out = vec![];
    if range.start < cut.start {
        out.push(range.start..cut.start);
    }
    if cut.end < range.end {
        out.push(cut.end..range.end);
    }
    out
}

fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    format!("{:08x}", h.finish() as u32)
}

/// The current time as "2026-12-15T17:30:55Z".
fn now_iso8601() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_doc(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lectern-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("notes.typ")
    }

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().filter(|u| !crate::pagetext::IGNORED.contains(u)).collect()
    }

    #[test]
    fn keeps_what_it_does_not_touch() {
        let doc = temp_doc("keep");
        let original = r#"{
  "annotations" : [
    {
      "anchor" : {
        "page_hint" : 0,
        "prefix" : "",
        "suffix" : "world",
        "text" : "hello"
      },
      "body" : "",
      "color" : "yellow",
      "created_at" : "2026-12-15T17:30:55Z",
      "future_field" : true,
      "id" : "aaaa1111",
      "kind" : "highlight",
      "resolved_page" : 0
    }
  ],
  "ink" : [
    {
      "anchor" : null,
      "created_at" : "2026-12-15T17:31:00Z",
      "drawing" : "d3JpdGluZw==",
      "id" : "bbbb2222",
      "origin" : [
        90.62205,
        494.06047
      ],
      "page" : 1
    }
  ],
  "version" : 1
}"#;
        std::fs::write(path_for(&doc), original).unwrap();
        // Nothing changed: the file is written back byte for byte.
        let mut change = Change::default();
        change.saved.push((load(&doc).unwrap().list[0].clone(), None));
        apply(&doc, &change).unwrap();
        assert_eq!(std::fs::read_to_string(path_for(&doc)).unwrap(), original);

        // A new note leaves the rest alone.
        let pages = vec![units("hello world")];
        let a = Annotation::new("green", anchor::make_anchor(&pages[0], 0, 5..10), "a note");
        apply(&doc, &Change { removed: vec![], saved: vec![(a, Some(0))] }).unwrap();
        let text = std::fs::read_to_string(path_for(&doc)).unwrap();
        assert!(text.contains("\"future_field\" : true") && text.contains("d3JpdGluZw==") && text.contains("90.62205"));
        let loaded = load(&doc).unwrap();
        assert_eq!(loaded.list.len(), 2);
        assert_eq!(loaded.ink.len(), 1);
        assert_eq!(loaded.list[1].body, "a note");
    }

    #[test]
    fn highlighting_trims_plain_highlights_and_goes_around_notes() {
        let pages = vec![units("abcdefghijklmnopqrstuvwxyz")];
        let plain = Annotation::new("yellow", anchor::make_anchor(&pages[0], 0, 2..10), "");
        let note = Annotation::new("blue", anchor::make_anchor(&pages[0], 0, 14..16), "remember");
        let fp = anchor::resolve(&plain.anchor, &pages).unwrap();
        let fnote = anchor::resolve(&note.anchor, &pages).unwrap();
        let placed: Vec<Placed> = vec![(&plain, Some(&fp)), (&note, Some(&fnote))];
        let (change, created) = annotate(&pages, &placed, &[(0, 6..20)], "pink", "");
        assert_eq!(change.removed, vec![plain.id.clone()]);
        // The old highlight keeps 2..6, the new one is cut around the note.
        let texts: Vec<(String, String)> = change.saved.iter().map(|(a, _)| (a.color.clone(), a.anchor.text.clone())).collect();
        assert_eq!(texts, vec![("yellow".into(), "cdef".into()), ("pink".into(), "ghijklmn".into()), ("pink".into(), "qrst".into())]);
        assert_eq!(created.len(), 2);
        assert_eq!(change.saved[0].0.id, plain.id);
    }

    #[test]
    fn dates_are_iso8601() {
        let d = now_iso8601();
        assert_eq!(d.len(), 20);
        assert!(d.ends_with('Z') && d.as_bytes()[10] == b'T');
    }
}
