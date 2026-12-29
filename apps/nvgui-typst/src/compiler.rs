//! Arka plan derleme thread'i, birleştirilmiş son-metin kuyruğu ve kaynak/belge atlama.

use crate::markdown::{Warning, frontend::MdView, md_offset};
use crate::protocol::{DiagSeverity, DiagnosticItem};
use crate::render::hash_document_pages;
use crate::world::{
    CompiledSources, PreviewWorld, WorldError, byte_to_line_col_bytes, clamp_char_boundary,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use typst::World;
use typst::WorldExt;
use typst::diag::{Severity, SourceDiagnostic};
use typst::introspection::PagedPosition;
use typst_ide::{Jump, jump_from_click, jump_from_cursor};
use typst_layout::PagedDocument;

#[derive(Debug, Clone)]
pub struct JumpTarget {
    pub path: String,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub enum ClickAction {
    Source(JumpTarget),
    Internal(PagedPosition),
    /// Dış URL bağlantıları güvenlik gereği açılmaz.
    ExternalIgnored,
}

pub struct CompiledDoc {
    pub document: Arc<PagedDocument>,
    pub page_hashes: Vec<u64>,
    pub sources: CompiledSources,
    /// Markdown belgesinde kaynak eşlemesi; Typst'te `None`.
    pub markdown: Option<Arc<MdView>>,
}

pub struct CompileOutput {
    pub seq: u64,
    pub compiled: Option<CompiledDoc>,
    pub diagnostics: Vec<DiagnosticItem>,
    pub pages: usize,
    pub ms: u64,
    pub warnings: Vec<Warning>,
}

/// Derleme thread'inde gelen güncellemeleri belgeye çevirir.
pub trait Frontend: Send {
    fn compile(
        &mut self,
        world: &mut PreviewWorld,
        updates: HashMap<PathBuf, String>,
        seq: u64,
    ) -> CompileOutput;
}

struct TypstFrontend;

impl Frontend for TypstFrontend {
    fn compile(
        &mut self,
        world: &mut PreviewWorld,
        updates: HashMap<PathBuf, String>,
        seq: u64,
    ) -> CompileOutput {
        for (path, text) in updates {
            let _ = world.set_overlay(&path, text);
        }
        compile_once(world, seq)
    }
}

/// Kaynak değişmeden yeniden derleme ister (arka plan çizimi hazır olunca).
#[derive(Clone)]
pub struct Waker(Arc<(Mutex<PendingState>, Condvar)>);

impl Waker {
    pub fn wake(&self) {
        let (lock, cvar) = &*self.0;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.next_seq = guard.next_seq.wrapping_add(1);
        guard.pending_seq = Some(guard.next_seq);
        cvar.notify_one();
    }
}

struct PendingState {
    overlays: HashMap<PathBuf, String>,
    next_seq: u64,
    pending_seq: Option<u64>,
    stop: bool,
}

/// Tek bir derleme çalıştırır, tanıları 0 tabanlı `(satır, bayt_sütun)` biçimine çevirir
/// ve eski `comemo` girdilerini budar.
pub fn compile_once(world: &mut PreviewWorld, seq: u64) -> CompileOutput {
    world.prepare_compile();
    let started = Instant::now();
    let warned = typst::compile::<PagedDocument>(world);
    let ms = started.elapsed().as_millis() as u64;

    let mut diagnostics = Vec::new();
    for w in &warned.warnings {
        diagnostics.push(convert_diagnostic(world, w));
    }

    let (compiled, pages) = match warned.output {
        Ok(doc) => {
            let pages = doc.pages().len();
            let page_hashes = hash_document_pages(&doc);
            let sources = world.snapshot_compiled();
            (
                Some(CompiledDoc {
                    document: Arc::new(doc),
                    page_hashes,
                    sources,
                    markdown: None,
                }),
                pages,
            )
        }
        Err(errors) => {
            for e in &errors {
                diagnostics.push(convert_diagnostic(world, e));
            }
            (None, 0)
        }
    };

    typst::comemo::evict(10);

    CompileOutput {
        seq,
        compiled,
        diagnostics,
        pages,
        ms,
        warnings: Vec::new(),
    }
}

fn convert_diagnostic(world: &PreviewWorld, diag: &SourceDiagnostic) -> DiagnosticItem {
    let severity = match diag.severity {
        Severity::Error => DiagSeverity::Error,
        Severity::Warning => DiagSeverity::Warning,
    };
    let mut message = diag.message.to_string();
    for hint in &diag.hints {
        message.push_str("\nİpucu: ");
        message.push_str(hint.v.as_str());
    }

    let fallback_path = world.main_path().to_string_lossy().into_owned();
    let Some(file_id) = diag.span.id() else {
        return DiagnosticItem {
            path: fallback_path,
            line: 0,
            col: 0,
            end_line: 0,
            end_col: 0,
            severity,
            message,
        };
    };

    let path = world
        .file_id_to_path(file_id)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(fallback_path);

    let (line, col, end_line, end_col) = match (world.source(file_id), world.range(diag.span)) {
        (Ok(source), Some(range)) => {
            let lines = source.lines();
            let (sl, sc) = byte_to_line_col_bytes(lines, range.start);
            let (el, ec) = byte_to_line_col_bytes(lines, range.end);
            (sl, sc, el, ec)
        }
        _ => (0, 0, 0, 0),
    };

    DiagnosticItem {
        path,
        line,
        col,
        end_line,
        end_col,
        severity,
        message,
    }
}

pub fn resolve_click(compiled: &CompiledDoc, position: &PagedPosition) -> Option<ClickAction> {
    match jump_from_click(&compiled.sources, &*compiled.document, position)? {
        Jump::File(file_id, byte_offset) => {
            let path = compiled.sources.file_id_to_path(file_id)?;
            let source = compiled.sources.source(file_id).ok()?;
            let (line, col) = match &compiled.markdown {
                Some(md) if file_id == compiled.sources.main_id() => {
                    md.line_col(md_offset(&md.segments, byte_offset)?)
                }
                _ => byte_to_line_col_bytes(source.lines(), byte_offset),
            };
            Some(ClickAction::Source(JumpTarget {
                path: path.to_string_lossy().into_owned(),
                line,
                col,
            }))
        }
        Jump::Position(pos) => Some(ClickAction::Internal(pos)),
        Jump::Url(_) => Some(ClickAction::ExternalIgnored),
    }
}

pub fn resolve_cursor(
    compiled: &CompiledDoc,
    abs_path: &Path,
    byte: usize,
) -> Option<PagedPosition> {
    let file_id = compiled.sources.resolve_path_to_id(abs_path).ok()?;
    if let Some(md) = &compiled.markdown
        && file_id == compiled.sources.main_id()
    {
        let anchor = md.anchor_for(byte)?;
        return Some(PagedPosition {
            page: std::num::NonZeroUsize::new(anchor.page + 1)?,
            point: anchor.point,
        });
    }
    let source = compiled.sources.source(file_id).ok()?;
    let clamped = clamp_char_boundary(source.text(), byte);
    jump_from_cursor(&*compiled.document, &source, clamped)
        .into_iter()
        .next()
}

/// Arka plan derleyicisi. Arka arkaya gelen güncellemelerden yalnızca en yenisini derler.
pub struct CompilerHandle {
    shared: Arc<(Mutex<PendingState>, Condvar)>,
    rx: Receiver<CompileOutput>,
    worker: Option<JoinHandle<()>>,
    /// Ana thread'de click/cursor sorguları için son başarılı derlemenin world kopyası.
    world_root: PathBuf,
    in_flight: bool,
}

impl CompilerHandle {
    pub fn spawn(world: PreviewWorld) -> Self {
        Self::spawn_with(world, |_, _| Box::new(TypstFrontend))
    }

    pub fn spawn_with(
        mut world: PreviewWorld,
        make: impl FnOnce(&PreviewWorld, Waker) -> Box<dyn Frontend>,
    ) -> Self {
        let world_root = world.root().to_path_buf();
        let shared = Arc::new((
            Mutex::new(PendingState {
                overlays: HashMap::new(),
                next_seq: 1,
                pending_seq: Some(1),
                stop: false,
            }),
            Condvar::new(),
        ));
        let (tx, rx): (Sender<CompileOutput>, Receiver<CompileOutput>) = mpsc::channel();
        let shared_worker = Arc::clone(&shared);
        let mut frontend = make(&world, Waker(Arc::clone(&shared)));

        let worker = thread::Builder::new()
            .name("typst-compile".into())
            .spawn(move || {
                loop {
                    let (seq, updates) = {
                        let (lock, cvar) = &*shared_worker;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        while !guard.stop && guard.pending_seq.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.stop {
                            return;
                        }
                        let seq = guard.pending_seq.take().unwrap_or(0);
                        let updates = std::mem::take(&mut guard.overlays);
                        (seq, updates)
                    };

                    let output = frontend.compile(&mut world, updates, seq);
                    if tx.send(output).is_err() {
                        return;
                    }
                }
            })
            .expect("derleme thread'i başlatılamadı");

        Self {
            shared,
            rx,
            worker: Some(worker),
            world_root,
            in_flight: true,
        }
    }

    pub fn root(&self) -> &Path {
        &self.world_root
    }

    /// Kaydedilmemiş kaynak metnini kuyruğa ekler; bekleyen eski işler yerine en yenisi çalışır.
    pub fn submit_source(&mut self, abs_path: PathBuf, text: String) -> Result<u64, WorldError> {
        // Kök dışı yolları derleme thread'ine göndermeden reddet.
        let canonical = crate::world::normalize_within_root(&self.world_root, &abs_path)?;
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let seq = guard.next_seq;
        guard.overlays.insert(canonical, text);
        guard.pending_seq = Some(seq);
        self.in_flight = true;
        cvar.notify_one();
        Ok(seq)
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    /// Kuyrukta tamamlanmış derlemeleri toplar; yalnızca en güncel sonucu döndürür.
    pub fn try_recv_latest(&mut self) -> Option<CompileOutput> {
        let mut latest = None;
        while let Ok(out) = self.rx.try_recv() {
            latest = Some(out);
        }
        if let Some(ref out) = latest {
            let (lock, _) = &*self.shared;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.in_flight = guard.pending_seq.is_some() || out.seq < guard.next_seq;
        }
        latest
    }
}

impl Drop for CompilerHandle {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.stop = true;
            cvar.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::embedded_fonts;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    struct GateFrontend {
        started: Option<Sender<()>>,
        release: Receiver<()>,
    }

    impl Frontend for GateFrontend {
        fn compile(
            &mut self,
            _world: &mut PreviewWorld,
            _updates: HashMap<PathBuf, String>,
            seq: u64,
        ) -> CompileOutput {
            if let Some(tx) = self.started.take() {
                let _ = tx.send(());
                let _ = self.release.recv_timeout(Duration::from_secs(5));
            }
            CompileOutput {
                seq,
                compiled: None,
                diagnostics: Vec::new(),
                pages: 0,
                ms: 0,
                warnings: Vec::new(),
            }
        }
    }

    #[test]
    fn submit_source_coalesces_symlink_to_canonical_key() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let raw = std::env::temp_dir().join(format!(
            "nvgui-compiler-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(&raw).expect("dizin");
        let dir = std::fs::canonicalize(&raw).expect("kanonik");
        let main = dir.join("belge.typ");
        let link = dir.join("bag.typ");
        std::fs::write(&main, "ilk").expect("dosya");
        std::os::unix::fs::symlink(&main, &link).expect("bağ");

        let world = PreviewWorld::with_fonts(&main, None, embedded_fonts()).expect("world");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut handle = CompilerHandle::spawn_with(world, move |_, _| {
            Box::new(GateFrontend {
                started: Some(started_tx),
                release: release_rx,
            })
        });

        let started = started_rx.recv_timeout(Duration::from_secs(5));
        let overlays = if started.is_ok() {
            handle
                .submit_source(main.clone(), "eski".into())
                .expect("eski");
            handle.submit_source(link, "yeni".into()).expect("yeni");
            handle
                .shared
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .overlays
                .clone()
        } else {
            HashMap::new()
        };
        drop(release_tx);
        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(started.is_ok(), "derleme thread'i başlamadı");
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays.get(&main).map(String::as_str), Some("yeni"));
    }
}
