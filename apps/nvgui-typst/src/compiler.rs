//! Arka plan derleme thread'i, birleştirilmiş son-metin kuyruğu ve kaynak/belge atlama.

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
}

pub struct CompileOutput {
    pub seq: u64,
    pub compiled: Option<CompiledDoc>,
    pub diagnostics: Vec<DiagnosticItem>,
    pub pages: usize,
    pub ms: u64,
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
            let (line, col) = byte_to_line_col_bytes(source.lines(), byte_offset);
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
    pub fn spawn(mut world: PreviewWorld) -> Self {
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

                    for (path, text) in updates {
                        let _ = world.set_overlay(&path, text);
                    }

                    let output = compile_once(&mut world, seq);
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
        let _ = crate::world::normalize_within_root(&self.world_root, &abs_path)?;
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let seq = guard.next_seq;
        guard.overlays.insert(abs_path, text);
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
