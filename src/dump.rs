//! Debug: prints the frame tree with its tags.
use typst::introspection::Tag;
use typst::layout::{Frame, FrameItem, Point};
use typst_layout::PagedDocument;

pub fn dump(doc: &PagedDocument) {
    for (i, page) in doc.pages().iter().enumerate() {
        println!("=== page {}", i + 1);
        walk(&page.frame, Point::zero(), 0);
    }
}

fn walk(frame: &Frame, origin: Point, depth: usize) {
    let pad = "  ".repeat(depth);
    for (pos, item) in frame.items() {
        let p = origin + *pos;
        match item {
            FrameItem::Group(g) => {
                println!("{pad}group @({:.1},{:.1}) {}x{} transform={:?}", p.x.to_pt(), p.y.to_pt(), g.frame.width().to_pt() as i32, g.frame.height().to_pt() as i32, g.transform.is_identity());
                walk(&g.frame, p, depth + 1);
            }
            FrameItem::Text(t) => {
                let gl: Vec<String> = t.glyphs.iter().map(|g| format!("{:?}", g.range)).collect();
                println!("{pad}text @({:.1},{:.1}) size={:.1} fill={:?} font={} w={:?} {:?} glyphs={}", p.x.to_pt(), p.y.to_pt(), t.size.to_pt(), t.fill, t.font.font().info().family, t.font.font().info().variant.weight, t.text, gl.join(""));
            }
            FrameItem::Shape(s, _) => println!("{pad}shape @({:.1},{:.1}) {:?} fill={:?} stroke={:?}", p.x.to_pt(), p.y.to_pt(), s.geometry, s.fill, s.stroke.as_ref().map(|s| (&s.paint, s.thickness.to_pt()))),
            FrameItem::Image(_, size, _) => println!("{pad}image @({:.1},{:.1}) {:?}", p.x.to_pt(), p.y.to_pt(), size),
            FrameItem::Link(d, _) => println!("{pad}link {:?}", d),
            FrameItem::Tag(Tag::Start(c, f)) => {
                let d = format!("{:?}", c);
                let d: String = d.chars().take(160).collect();
                println!("{pad}<{} loc={:?} tagged={} {}>", c.elem().name(), c.location(), f.tagged, if c.elem().name()=="equation" { String::new() } else { d });
            }
            FrameItem::Tag(Tag::End(loc, ..)) => println!("{pad}</{:?}>", loc),
        }
    }
}
