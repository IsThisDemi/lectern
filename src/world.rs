//! The Typst world: project files from disk, packages like the `typst` CLI
//! (local folders, then Typst Universe), embedded and system fonts.

use std::path::{Path, PathBuf};
use std::time::Instant;

use typst::diag::{FileResult, SourceDiagnostic, Warned};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::layout::{Frame, FrameItem, Point};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_kit::datetime::Time;
use typst_kit::downloader::SystemDownloader;
use typst_kit::files::{FileStore, FsRoot, SystemFiles};
use typst_kit::fonts::FontStore;
use typst_kit::packages::SystemPackages;
use typst_layout::PagedDocument;

pub struct LecternWorld {
    root: PathBuf,
    library: LazyHash<Library>,
    fonts: FontStore,
    files: FileStore<SystemFiles>,
    main: FileId,
    time: Time,
}

/// The result of one compile.
/// See `LecternWorld::source_map`.
#[derive(Default, Clone)]
pub struct SourceMap {
    pub files: Vec<PathBuf>,
    pub pages: Vec<Vec<(u32, u16, u32)>>,
}

impl SourceMap {
    /// The file and line the text at `unit` of page `page` comes from.
    pub fn locate(&self, page: usize, unit: u32) -> Option<(PathBuf, u32)> {
        let entries = self.pages.get(page)?;
        let i = entries.partition_point(|e| e.0 <= unit);
        let (_, file, line) = entries.get(i.checked_sub(1)?).or(entries.first())?;
        Some((self.files.get(*file as usize)?.clone(), *line))
    }
}

pub struct Compiled {
    pub document: Option<PagedDocument>,
    pub errors: Vec<SourceDiagnostic>,
    pub millis: f64,
}

impl LecternWorld {
    pub fn new(root: &Path, main: &Path) -> Result<Self, String> {
        let vpath = VirtualPath::virtualize(root, main)
            .map_err(|_| format!("{} is not inside {}", main.display(), root.display()))?;
        let main = RootedPath::new(VirtualRoot::Project, vpath).intern();

        let mut fonts = FontStore::new();
        fonts.extend(typst_kit::fonts::embedded());
        fonts.extend(typst_kit::fonts::system());
        for dir in [root.to_path_buf(), root.join("fonts")] {
            fonts.extend(typst_kit::fonts::scan(&dir));
        }

        let downloader = SystemDownloader::new(concat!("lectern/", env!("CARGO_PKG_VERSION")));
        let packages = SystemPackages::new(downloader);
        Ok(Self {
            root: root.to_path_buf(),
            library: LazyHash::new(Library::default()),
            fonts,
            files: FileStore::new(SystemFiles::new(FsRoot::new(root.to_path_buf()), packages)),
            main,
            time: Time::system(),
        })
    }

    pub fn compile(&mut self) -> Compiled {
        let start = Instant::now();
        self.files.reset();
        self.time.reset();
        let Warned { output, warnings } = typst::compile::<PagedDocument>(self);
        comemo::evict(10);
        let (document, errors) = match output {
            Ok(doc) => (Some(doc), Vec::new()),
            Err(errors) => (None, errors.into_iter().collect()),
        };
        let _ = warnings;
        Compiled { document, errors, millis: start.elapsed().as_secs_f64() * 1000.0 }
    }

    /// Every file on disk the last compile read, to watch for changes.
    pub fn dependencies(&mut self) -> Vec<PathBuf> {
        let (loader, ids) = self.files.dependencies();
        let mut paths: Vec<PathBuf> = ids.filter_map(|id| loader.resolve(id).ok()).collect();
        paths.sort();
        paths
    }

    /// Where the text of each page was written: for each piece of text, in
    /// the order of the page text, where it starts there and its file and line.
    pub fn source_map(&self, doc: &PagedDocument) -> SourceMap {
        let mut map = SourceMap::default();
        let mut ids: Vec<FileId> = Vec::new();
        for page in doc.pages() {
            let mut text = lectern::pagetext::PageText::default();
            let mut out = Vec::new();
            self.walk(&page.frame, Point::zero(), &mut text, &mut out, &mut ids, &mut map.files);
            map.pages.push(out);
        }
        map
    }

    fn walk(&self, frame: &Frame, origin: Point, text: &mut lectern::pagetext::PageText, out: &mut Vec<(u32, u16, u32)>, ids: &mut Vec<FileId>, files: &mut Vec<PathBuf>) {
        for (pos, item) in frame.items() {
            let p = origin + *pos;
            match item {
                FrameItem::Group(g) => self.walk(&g.frame, p + Point::new(g.transform.tx, g.transform.ty), text, out, ids, files),
                FrameItem::Image(..) => text.image(),
                FrameItem::Text(t) => {
                    let start = text.text(&t.text, p.y.to_pt(), t.size.to_pt()) as u32;
                    let Some(span) = t.glyphs.iter().map(|g| g.span.0).find(|s| !s.is_detached()) else { continue };
                    let Some(id) = span.id() else { continue };
                    if !matches!(id.root(), VirtualRoot::Project) {
                        continue;
                    }
                    let (Ok(source), Some(range)) = (self.source(id), self.range(span)) else { continue };
                    let Some(line) = source.lines().byte_to_line(range.start) else { continue };
                    let file = match ids.iter().position(|i| *i == id) {
                        Some(i) => i,
                        None => {
                            ids.push(id);
                            files.push(self.root.join(id.vpath().get_without_slash()));
                            ids.len() - 1
                        }
                    };
                    out.push((start, file as u16, line as u32 + 1));
                }
                _ => {}
            }
        }
    }

    /// "file.typ:12:4" for a diagnostic.
    pub fn locate(&self, diag: &SourceDiagnostic) -> Option<String> {
        let id = diag.span.id()?;
        let source = self.source(id).ok()?;
        let range = self.range(diag.span)?;
        let (line, column) = source.lines().byte_to_line_column(range.start)?;
        let name = match id.root() {
            VirtualRoot::Project => id.vpath().get_without_slash().to_string(),
            VirtualRoot::Package(spec) => format!("{spec}/{}", id.vpath().get_without_slash()),
        };
        Some(format!("{name}:{}:{}", line + 1, column + 1))
    }
}

impl World for LecternWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        self.files.source(id)
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.files.file(id)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        self.time.today(offset)
    }
}
