//! Typst `World` ve `IdeWorld` uygulaması.
//!
//! - Proje dosyaları yalnızca `--root` altından okunur (`..` ve symlink kaçışı reddedilir).
//! - Kaydedilmemiş metinler bellekte overlay olarak tutulur ve diskten önce gelir.
//! - Fontlar (gömülü + sistem) süreç içinde bir kez yüklenir ve paylaşılır.
//! - `@preview` paketleri `typst-kit` üzerinden yüklenir; ağ yoksa anlaşılır hata verilir.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use thiserror::Error;
use typst::diag::{FileError, FileResult, PackageError};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, Lines, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_ide::IdeWorld;
use typst_kit::datetime::Time;
use typst_kit::downloader::SystemDownloader;
use typst_kit::files::{FileLoader, FileStore, FsRoot};
use typst_kit::fonts::{FontStore, embedded, system};
use typst_kit::packages::SystemPackages;

#[derive(Debug, Error)]
pub enum WorldError {
    #[error("kök dizin okunamadı ({path}): {source}")]
    InvalidRoot { path: PathBuf, source: io::Error },
    #[error("yol mutlak olmalı: {0}")]
    NotAbsolute(PathBuf),
    #[error("yol kök dizin ({root}) dışında: {path}")]
    OutsideRoot { root: PathBuf, path: PathBuf },
    #[error("geçersiz sanal yol: {0}")]
    InvalidVirtualPath(PathBuf),
}

/// Sistem ve gömülü font deposunu süreç boyunca bir kez oluşturur.
pub fn shared_fonts() -> Arc<FontStore> {
    static FONTS: OnceLock<Arc<FontStore>> = OnceLock::new();
    Arc::clone(FONTS.get_or_init(|| {
        let mut store = FontStore::new();
        store.extend(embedded());
        store.extend(system());
        Arc::new(store)
    }))
}

/// Yalnızca testlerde veya gömülü fontlarla hızlı kurulum için font deposu.
pub fn embedded_fonts() -> Arc<FontStore> {
    static FONTS: OnceLock<Arc<FontStore>> = OnceLock::new();
    Arc::clone(FONTS.get_or_init(|| {
        let mut store = FontStore::new();
        store.extend(embedded());
        Arc::new(store)
    }))
}

#[derive(Clone)]
struct PreviewLoader {
    project: FsRoot,
    overlays: Arc<RwLock<HashMap<FileId, String>>>,
    packages: Arc<SystemPackages>,
}

impl PreviewLoader {
    fn resolve_project_confined(&self, vpath: &VirtualPath) -> FileResult<PathBuf> {
        let joined = self.project.resolve(vpath)?;
        let root = self.project.path();
        if !joined.starts_with(root) {
            return Err(FileError::AccessDenied);
        }
        // Symlink ile root dışına çıkışı engelle.
        let canonical = fs::canonicalize(&joined).map_err(|e| FileError::from_io(e, &joined))?;
        if !canonical.starts_with(root) {
            return Err(FileError::AccessDenied);
        }
        Ok(canonical)
    }

    fn obtain_package(&self, spec: &typst::syntax::package::PackageSpec) -> FileResult<FsRoot> {
        self.packages.obtain(spec).map_err(|err| {
            let wrapped = match err {
                PackageError::NetworkFailed(detail) => {
                    let msg = match detail {
                        Some(d) => {
                            format!("ağ bağlantısı yok veya paket sunucusuna erişilemedi ({d})")
                        }
                        None => "ağ bağlantısı yok veya paket sunucusuna erişilemedi".into(),
                    };
                    PackageError::NetworkFailed(Some(msg.into()))
                }
                other => other,
            };
            FileError::Package(wrapped)
        })
    }
}

impl FileLoader for PreviewLoader {
    fn load(&self, id: FileId) -> FileResult<Bytes> {
        match id.root() {
            VirtualRoot::Project => {
                if let Ok(map) = self.overlays.read()
                    && let Some(text) = map.get(&id)
                {
                    return Ok(Bytes::from_string(text.clone()));
                }
                let path = self.resolve_project_confined(id.vpath())?;
                let to_err = |e| FileError::from_io(e, &path);
                if fs::metadata(&path).map_err(to_err)?.is_dir() {
                    return Err(FileError::IsDirectory);
                }
                fs::read(&path).map(Bytes::new).map_err(to_err)
            }
            VirtualRoot::Package(spec) => {
                let pkg_root = self.obtain_package(spec)?;
                let joined = pkg_root.resolve(id.vpath())?;
                let canonical_root = fs::canonicalize(pkg_root.path())
                    .map_err(|e| FileError::from_io(e, pkg_root.path()))?;
                let canonical =
                    fs::canonicalize(&joined).map_err(|e| FileError::from_io(e, &joined))?;
                if !canonical.starts_with(&canonical_root) {
                    return Err(FileError::AccessDenied);
                }
                let to_err = |e| FileError::from_io(e, &canonical);
                if fs::metadata(&canonical).map_err(to_err)?.is_dir() {
                    return Err(FileError::IsDirectory);
                }
                fs::read(&canonical).map(Bytes::new).map_err(to_err)
            }
        }
    }
}

/// Var olan veya henüz diske yazılmamış bir mutlak yolu `root` içinde doğrular.
/// Mevcut en derin ata dizin `canonicalize` edilerek symlink kaçışları da reddedilir.
pub fn normalize_within_root(root: &Path, path: &Path) -> Result<PathBuf, WorldError> {
    if !path.is_absolute() {
        return Err(WorldError::NotAbsolute(path.to_path_buf()));
    }
    if let Ok(canonical) = fs::canonicalize(path) {
        if !canonical.starts_with(root) {
            return Err(WorldError::OutsideRoot {
                root: root.to_path_buf(),
                path: path.to_path_buf(),
            });
        }
        return Ok(canonical);
    }

    // Dosya henüz diskte olmayabilir: var olan en yakın atayı doğrula ve kalan bileşenleri ekle.
    let mut existing = path;
    let mut tail: Vec<Component<'_>> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.components().next_back() else {
            return Err(WorldError::OutsideRoot {
                root: root.to_path_buf(),
                path: path.to_path_buf(),
            });
        };
        match name {
            Component::Normal(_) => tail.push(name),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorldError::OutsideRoot {
                    root: root.to_path_buf(),
                    path: path.to_path_buf(),
                });
            }
        }
        let Some(parent) = existing.parent() else {
            return Err(WorldError::OutsideRoot {
                root: root.to_path_buf(),
                path: path.to_path_buf(),
            });
        };
        existing = parent;
    }

    let mut resolved = fs::canonicalize(existing).map_err(|_| WorldError::OutsideRoot {
        root: root.to_path_buf(),
        path: path.to_path_buf(),
    })?;
    if !resolved.starts_with(root) {
        return Err(WorldError::OutsideRoot {
            root: root.to_path_buf(),
            path: path.to_path_buf(),
        });
    }
    for comp in tail.into_iter().rev() {
        resolved.push(comp.as_os_str());
    }
    if !resolved.starts_with(root) {
        return Err(WorldError::OutsideRoot {
            root: root.to_path_buf(),
            path: path.to_path_buf(),
        });
    }
    Ok(resolved)
}

pub struct PreviewWorld {
    root: PathBuf,
    main_id: FileId,
    main_path: PathBuf,
    library: LazyHash<Library>,
    fonts: Arc<FontStore>,
    files: FileStore<PreviewLoader>,
    time: Time,
}

impl PreviewWorld {
    pub fn new(main_path: &Path, root_opt: Option<&Path>) -> Result<Self, WorldError> {
        Self::with_fonts(main_path, root_opt, shared_fonts())
    }

    pub fn with_fonts(
        main_path: &Path,
        root_opt: Option<&Path>,
        fonts: Arc<FontStore>,
    ) -> Result<Self, WorldError> {
        let abs_main = if main_path.is_absolute() {
            main_path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|source| WorldError::InvalidRoot {
                    path: main_path.to_path_buf(),
                    source,
                })?
                .join(main_path)
        };

        let raw_root = match root_opt {
            Some(r) => {
                if r.is_absolute() {
                    r.to_path_buf()
                } else {
                    std::env::current_dir()
                        .map_err(|source| WorldError::InvalidRoot {
                            path: r.to_path_buf(),
                            source,
                        })?
                        .join(r)
                }
            }
            None => abs_main
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
        };

        let root = fs::canonicalize(&raw_root).map_err(|source| WorldError::InvalidRoot {
            path: raw_root,
            source,
        })?;
        let canonical_main = normalize_within_root(&root, &abs_main)?;
        let vpath = VirtualPath::virtualize(&root, &canonical_main)
            .map_err(|_| WorldError::InvalidVirtualPath(canonical_main.clone()))?;
        let main_id = RootedPath::new(VirtualRoot::Project, vpath).intern();

        let downloader = SystemDownloader::new("nvgui-typst/0.1");
        let packages = Arc::new(SystemPackages::new(downloader));
        let loader = PreviewLoader {
            project: FsRoot::new(root.clone()),
            overlays: Arc::new(RwLock::new(HashMap::new())),
            packages,
        };

        Ok(Self {
            root,
            main_id,
            main_path: canonical_main,
            library: LazyHash::new(Library::builder().build()),
            fonts,
            files: FileStore::new(loader),
            time: Time::system(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn main_path(&self) -> &Path {
        &self.main_path
    }

    pub fn resolve_path_to_id(&self, abs_path: &Path) -> Result<FileId, WorldError> {
        let canonical = normalize_within_root(&self.root, abs_path)?;
        let vpath = VirtualPath::virtualize(&self.root, &canonical)
            .map_err(|_| WorldError::InvalidVirtualPath(canonical))?;
        Ok(RootedPath::new(VirtualRoot::Project, vpath).intern())
    }

    pub fn file_id_to_path(&self, id: FileId) -> Option<PathBuf> {
        match id.root() {
            VirtualRoot::Project => id.vpath().realize(&self.root).ok(),
            VirtualRoot::Package(spec) => {
                let pkg_root = self.files.loader().packages.obtain(spec).ok()?;
                pkg_root.resolve(id.vpath()).ok()
            }
        }
    }

    /// Kaydedilmemiş buffer içeriğini overlay olarak ayarlar (root dışını reddeder).
    pub fn set_overlay(&self, abs_path: &Path, text: String) -> Result<FileId, WorldError> {
        let id = self.resolve_path_to_id(abs_path)?;
        if let Ok(mut map) = self.files.loader().overlays.write() {
            map.insert(id, text);
        }
        Ok(id)
    }

    /// Overlay kaydını kaldırır; sonraki okumada diskteki dosya kullanılır.
    pub fn clear_overlay(&self, abs_path: &Path) -> Result<(), WorldError> {
        let id = self.resolve_path_to_id(abs_path)?;
        if let Ok(mut map) = self.files.loader().overlays.write() {
            map.remove(&id);
        }
        Ok(())
    }

    /// Her derleme öncesi çağrılır; `Source` yuvalarını yerinde güncellemeye hazırlar.
    pub fn prepare_compile(&mut self) {
        self.files.reset();
        self.time.reset();
    }

    /// Son derlemede kullanılan `Source` ve dosya yollarının tam anlık görüntüsünü alır.
    /// Böylece tıklama/imleç eşlemeleri ekrandaki belgeyle birebir aynı `Span` numaralarını kullanır.
    pub fn snapshot_compiled(&mut self) -> CompiledSources {
        let ids: Vec<FileId> = self.files.dependencies().1.collect();
        let mut sources = HashMap::with_capacity(ids.len());
        let mut paths = HashMap::with_capacity(ids.len());
        for id in ids {
            if let Ok(source) = self.files.source(id) {
                if let Some(p) = self.file_id_to_path(id) {
                    paths.insert(id, p);
                }
                sources.insert(id, source);
            }
        }
        CompiledSources {
            root: self.root.clone(),
            main_id: self.main_id,
            library: self.library.clone(),
            sources,
            paths,
        }
    }
}

/// Derlenmiş bir belgeye ait değişmez `Source` anlık görüntüsü (`jump_from_click`/`jump_from_cursor` için).
pub struct CompiledSources {
    root: PathBuf,
    main_id: FileId,
    library: LazyHash<Library>,
    sources: HashMap<FileId, Source>,
    paths: HashMap<FileId, PathBuf>,
}

impl CompiledSources {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn main_id(&self) -> FileId {
        self.main_id
    }

    pub fn main_source(&self) -> Option<Source> {
        self.sources.get(&self.main_id).cloned()
    }

    pub fn file_id_to_path(&self, id: FileId) -> Option<&Path> {
        self.paths.get(&id).map(PathBuf::as_path)
    }

    pub fn resolve_path_to_id(&self, abs_path: &Path) -> Result<FileId, WorldError> {
        let canonical = normalize_within_root(&self.root, abs_path)?;
        let vpath = VirtualPath::virtualize(&self.root, &canonical)
            .map_err(|_| WorldError::InvalidVirtualPath(canonical))?;
        Ok(RootedPath::new(VirtualRoot::Project, vpath).intern())
    }
}

impl World for CompiledSources {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        static EMPTY: OnceLock<LazyHash<FontBook>> = OnceLock::new();
        EMPTY.get_or_init(|| LazyHash::new(FontBook::new()))
    }

    fn main(&self) -> FileId {
        self.main_id
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        self.sources
            .get(&id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(id.vpath().get_with_slash().into()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.source(id).map(Bytes::from_string)
    }

    fn font(&self, _index: usize) -> Option<Font> {
        None
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        None
    }
}

impl IdeWorld for CompiledSources {
    fn upcast(&self) -> &dyn World {
        self
    }
}

impl World for PreviewWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.main_id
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

impl IdeWorld for PreviewWorld {
    fn upcast(&self) -> &dyn World {
        self
    }
}

/// Bayt indeksini UTF-8 karakter sınırına geriye doğru sabitler.
pub fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Bayt indeksini 0 tabanlı `(satır, bayt_sütun)` çiftine çevirir.
pub fn byte_to_line_col_bytes(lines: &Lines<String>, byte_idx: usize) -> (usize, usize) {
    let clamped = clamp_char_boundary(lines.text(), byte_idx);
    let line = lines.byte_to_line(clamped).unwrap_or(0);
    let line_start = lines.line_to_byte(line).unwrap_or(0);
    let col = clamped.saturating_sub(line_start);
    (line, col)
}
