//! The Typst world: project files from disk, packages like the `typst` CLI
//! (local folders, then Typst Universe), embedded and system fonts.

use std::path::{Path, PathBuf};
use std::time::Instant;

use typst::diag::{FileResult, SourceDiagnostic, Warned};
use typst::foundations::{Bytes, Datetime, Duration};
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
    library: LazyHash<Library>,
    fonts: FontStore,
    files: FileStore<SystemFiles>,
    main: FileId,
    time: Time,
}

/// The result of one compile.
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
