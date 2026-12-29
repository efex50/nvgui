//! Tek iş parçacıklı PDFium işçisi: belge yükleme, öncelikli çizim, artımlı arama,
//! içindekiler, metin, bağlantı ve tıklama çözümlemesi.
//!
//! PDFium iş parçacığı güvenli değildir; tüm `Library`/`Document`/`Page` çağrıları
//! yalnızca bu işçinin iş parçacığında yapılır.

use crate::cache::{CACHE_MAX_BYTES, HighlightRect, PageCache};
use crate::layout::{BG_COLOR, DocLayout, PageHit};
use crate::pdf::{Document, Library, LinkTarget, PdfError};
use crate::protocol::{ErrorKind, LinkItem, OutlineItem};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

/// Arama sonucu sıçrama hedefi (1 tabanlı sayfa ve isteğe bağlı sayfa içi dikey oran).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchJump {
    pub page: usize,
    pub frac: f32,
}

#[derive(Debug)]
pub struct FrameOutput {
    pub seq: u64,
    pub doc_gen: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub rasterized_pages: Vec<usize>,
    pub rasterized_total: u64,
}

#[derive(Debug)]
pub enum WorkerEvent {
    Tool {
        doc_gen: u64,
        data: rmpv::Value,
    },
    Loaded {
        id: u64,
        doc_gen: u64,
        path: String,
        is_reload: bool,
        page_sizes_pt: Vec<(f32, f32)>,
        title: String,
        fingerprint: String,
        ms: u64,
    },
    OpenError {
        id: u64,
        path: String,
        kind: ErrorKind,
        message: String,
        /// Başka bir dosya açılmak istenmişti: önceki belge kapatıldı, yeni belge kuşağı budur.
        cleared: Option<u64>,
    },
    Frame(FrameOutput),
    Matches {
        id: u64,
        query: String,
        count: usize,
        current: usize,
        done: bool,
        jump: Option<MatchJump>,
        matched_page: Option<usize>,
        selection_changed: bool,
    },
    Outline {
        items: Vec<OutlineItem>,
    },
    Text {
        page: usize,
        text: String,
    },
    Links {
        page: usize,
        items: Vec<LinkItem>,
    },
    InternalLink {
        doc_gen: u64,
        page: usize,
        frac: Option<f32>,
    },
    OpenUrl {
        url: String,
    },
}

struct RenderRequest {
    seq: u64,
    doc_gen: u64,
    layout: DocLayout,
    scroll_x: f32,
    scroll_y: f32,
    width: u32,
    height: u32,
}

enum WorkerCommand {
    Tool {
        doc_gen: u64,
        data: rmpv::Value,
        hit: Option<PageHit>,
    },
    Open {
        id: u64,
        path: PathBuf,
        password: Option<String>,
    },
    Search {
        id: u64,
        query: String,
        start_page: usize,
    },
    SearchStep {
        dir: i32,
    },
    Outline,
    Text {
        page: usize,
    },
    Links {
        page: usize,
    },
    Click {
        doc_gen: u64,
        hit: PageHit,
    },
}

#[derive(Default)]
struct PendingState {
    shutdown: bool,
    render_slot: Option<RenderRequest>,
    commands: VecDeque<WorkerCommand>,
}

struct Shared {
    state: Mutex<PendingState>,
    cv: Condvar,
    latest_render_seq: AtomicU64,
    completed_render_seq: AtomicU64,
    latest_search_id: AtomicU64,
    pending_commands: AtomicU64,
    search_active: AtomicBool,
}

/// PDFium işlemlerini arka plandaki tek iş parçacığında yürüten tutamaç.
pub struct PdfWorker {
    shared: Arc<Shared>,
    ev_rx: Receiver<WorkerEvent>,
    recycle_tx: Sender<Vec<u8>>,
    next_render_seq: u64,
    join: Option<JoinHandle<()>>,
}

impl PdfWorker {
    pub fn spawn(cache_max_bytes: usize) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(PendingState::default()),
            cv: Condvar::new(),
            latest_render_seq: AtomicU64::new(0),
            completed_render_seq: AtomicU64::new(0),
            latest_search_id: AtomicU64::new(0),
            pending_commands: AtomicU64::new(0),
            search_active: AtomicBool::new(false),
        });
        let (ev_tx, ev_rx) = mpsc::channel();
        let (recycle_tx, recycle_rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let join = thread::Builder::new()
            .name("nvgui-pdf-worker".into())
            .spawn(move || worker_loop(worker_shared, ev_tx, recycle_rx, cache_max_bytes))
            .ok();
        Self {
            shared,
            ev_rx,
            recycle_tx,
            next_render_seq: 0,
            join,
        }
    }

    pub fn spawn_default() -> Self {
        Self::spawn(CACHE_MAX_BYTES)
    }

    fn push_command(&self, cmd: WorkerCommand) {
        self.shared.pending_commands.fetch_add(1, Ordering::Release);
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.commands.push_back(cmd);
            self.shared.cv.notify_one();
        }
    }

    pub fn open(&self, id: u64, path: PathBuf, password: Option<String>) {
        self.push_command(WorkerCommand::Open { id, path, password });
    }

    pub fn search(&self, id: u64, query: String, start_page: usize) {
        // Eski id'ler ana döngüde ve işçide yok sayılır.
        let cur = self.shared.latest_search_id.load(Ordering::Acquire);
        if id < cur {
            return;
        }
        self.shared.latest_search_id.store(id, Ordering::Release);
        self.push_command(WorkerCommand::Search {
            id,
            query,
            start_page,
        });
    }

    pub fn search_step(&self, dir: i32) {
        self.push_command(WorkerCommand::SearchStep { dir });
    }

    pub fn request_outline(&self) {
        self.push_command(WorkerCommand::Outline);
    }

    pub fn request_text(&self, page: usize) {
        self.push_command(WorkerCommand::Text { page });
    }

    pub fn request_links(&self, page: usize) {
        self.push_command(WorkerCommand::Links { page });
    }

    pub fn tool(&self, doc_gen: u64, data: rmpv::Value, hit: Option<PageHit>) {
        self.push_command(WorkerCommand::Tool { doc_gen, data, hit });
    }

    pub fn click(&self, doc_gen: u64, hit: PageHit) {
        self.push_command(WorkerCommand::Click { doc_gen, hit });
    }

    /// Tek yuvalı çizim isteği gönderir; bekleyen eski istek yenisiyle ezilir.
    pub fn request_render(
        &mut self,
        doc_gen: u64,
        layout: DocLayout,
        scroll_x: f32,
        scroll_y: f32,
        width: u32,
        height: u32,
    ) -> u64 {
        self.next_render_seq = self.next_render_seq.wrapping_add(1).max(1);
        let seq = self.next_render_seq;
        self.shared.latest_render_seq.store(seq, Ordering::Release);
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.render_slot = Some(RenderRequest {
                seq,
                doc_gen,
                layout,
                scroll_x,
                scroll_y,
                width,
                height,
            });
            self.shared.cv.notify_one();
        }
        seq
    }

    pub fn latest_render_seq(&self) -> u64 {
        self.shared.latest_render_seq.load(Ordering::Acquire)
    }

    pub fn recycle_buffer(&self, buf: Vec<u8>) {
        if buf.capacity() > 0 && buf.capacity() <= 64 * 1024 * 1024 {
            let _ = self.recycle_tx.send(buf);
        }
    }

    pub fn has_pending(&self) -> bool {
        self.shared.completed_render_seq.load(Ordering::Acquire)
            < self.shared.latest_render_seq.load(Ordering::Acquire)
            || self.shared.pending_commands.load(Ordering::Acquire) > 0
            || self.shared.search_active.load(Ordering::Acquire)
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.ev_rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<WorkerEvent> {
        self.ev_rx.recv_timeout(timeout).ok()
    }
}

impl Drop for PdfWorker {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.shutdown = true;
            guard.render_slot = None;
            guard.commands.clear();
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MatchKey {
    page_index: usize,
    start: usize,
    count: usize,
}

struct SearchMatch {
    key: MatchKey,
    page_rects: Option<Vec<[f64; 4]>>,
}

struct SearchState {
    id: u64,
    query: String,
    order: Vec<usize>,
    next_pos: usize,
    matches: Vec<SearchMatch>,
    selected: Option<MatchKey>,
    done: bool,
}

impl SearchState {
    fn selected_index(&self) -> Option<usize> {
        let sel = self.selected?;
        self.matches.iter().position(|m| m.key == sel)
    }

    fn current_one_based(&self) -> usize {
        self.selected_index().map_or(0, |i| i + 1)
    }

    fn insert_page_hits(&mut self, page_index: usize, hits: Vec<(usize, usize)>) -> bool {
        if hits.is_empty() {
            return false;
        }
        for (start, count) in hits {
            let entry = SearchMatch {
                key: MatchKey {
                    page_index,
                    start,
                    count,
                },
                page_rects: None,
            };
            let pos = self
                .matches
                .partition_point(|m| (m.key.page_index, m.key.start) <= (page_index, start));
            self.matches.insert(pos, entry);
        }
        true
    }
}

struct WorkerCtx {
    tools: crate::notes::Tools,
    lib: Option<Library>,
    doc: Option<Document>,
    current_path: Option<PathBuf>,
    doc_gen: u64,
    cache: PageCache,
    search: Option<SearchState>,
    device_hl_cache: HashMap<(u64, usize, u32), Vec<HighlightRect>>,
    hl_cache_selected: Option<MatchKey>,
    tx: Sender<WorkerEvent>,
    recycle_rx: Receiver<Vec<u8>>,
    shared: Arc<Shared>,
}

impl WorkerCtx {
    fn handle_command(&mut self, cmd: WorkerCommand) {
        match cmd {
            WorkerCommand::Tool { doc_gen, data, hit } => {
                if doc_gen == self.doc_gen
                    && let (Some(doc), Some(path)) = (&self.doc, &self.current_path)
                {
                    let reply = match self.tools.apply(doc, path, &data, hit) {
                        Ok(v) => v,
                        Err(e) => Some(rmpv::Value::Map(vec![
                            ("type".into(), "notice".into()),
                            ("message".into(), e.into()),
                        ])),
                    };
                    if let Some(rmpv::Value::Map(mut fields)) = reply {
                        fields.push(("request".into(), data["request"].clone()));
                        let _ = self.tx.send(WorkerEvent::Tool {
                            doc_gen,
                            data: rmpv::Value::Map(fields),
                        });
                    }
                }
            }
            WorkerCommand::Open { id, path, password } => self.cmd_open(id, path, password),
            WorkerCommand::Search {
                id,
                query,
                start_page,
            } => self.cmd_search(id, query, start_page),
            WorkerCommand::SearchStep { dir } => self.cmd_search_step(dir),
            WorkerCommand::Outline => {
                let items = self.doc.as_ref().map_or_else(Vec::new, Document::outline);
                let _ = self.tx.send(WorkerEvent::Outline { items });
            }
            WorkerCommand::Text { page } => {
                let text = self
                    .doc
                    .as_ref()
                    .and_then(|d| page.checked_sub(1).and_then(|idx| d.load_page(idx)))
                    .and_then(|p| p.load_text().map(|tp| tp.full_text()))
                    .unwrap_or_default();
                let _ = self.tx.send(WorkerEvent::Text { page, text });
            }
            WorkerCommand::Links { page } => {
                let items = self
                    .doc
                    .as_ref()
                    .and_then(|d| page.checked_sub(1).and_then(|idx| d.load_page(idx)))
                    .map_or_else(Vec::new, |p| p.links());
                let _ = self.tx.send(WorkerEvent::Links { page, items });
            }
            WorkerCommand::Click { doc_gen, hit } => self.cmd_click(doc_gen, hit),
        }
        // Komut sonucu gönderildikten sonra sayaç düşürülür (kayıp uyandırmayı önler).
        self.shared.pending_commands.fetch_sub(1, Ordering::Release);
    }

    fn cmd_open(&mut self, id: u64, path: PathBuf, password: Option<String>) {
        let start = Instant::now();
        let path_str = path.to_string_lossy().into_owned();
        if self.lib.is_none() {
            match Library::load() {
                Ok(lib) => self.lib = Some(lib),
                Err(err) => {
                    let _ = self.tx.send(WorkerEvent::OpenError {
                        id,
                        path: path_str,
                        kind: ErrorKind::Open,
                        message: err.to_string(),
                        cleared: None,
                    });
                    return;
                }
            }
        }
        let Some(ref lib) = self.lib else {
            return;
        };
        match lib.open_file(&path, password.as_deref()) {
            Ok(new_doc) => {
                let is_reload = self.current_path.as_deref() == Some(path.as_path());
                let page_sizes_pt = new_doc.page_sizes_pt();
                let title = new_doc.title();
                let fingerprint = new_doc.fingerprint();
                self.tools = Default::default();
                self.doc_gen = self.doc_gen.wrapping_add(1).max(1);
                self.doc = Some(new_doc);
                self.current_path = Some(path);
                self.cache.clear();
                self.search = None;
                self.device_hl_cache.clear();
                self.hl_cache_selected = None;
                self.shared.search_active.store(false, Ordering::Release);
                let _ = self.tx.send(WorkerEvent::Loaded {
                    id,
                    doc_gen: self.doc_gen,
                    path: path_str,
                    is_reload,
                    page_sizes_pt,
                    title,
                    fingerprint,
                    ms: start.elapsed().as_millis() as u64,
                });
            }
            Err(PdfError::Password) => {
                let cleared = self.clear_other_doc(&path);
                // Eski belge ekranda kalır; yalnızca error yollanır.
                let _ = self.tx.send(WorkerEvent::OpenError {
                    id,
                    path: path_str,
                    kind: ErrorKind::Password,
                    message: "parola gerekli veya hatalı".into(),
                    cleared,
                });
            }
            Err(err) => {
                // LaTeX dosyayı yarım yazmış olabilir; eski belge ekranda kalır.
                let cleared = self.clear_other_doc(&path);
                let _ = self.tx.send(WorkerEvent::OpenError {
                    id,
                    path: path_str,
                    kind: ErrorKind::Open,
                    message: err.to_string(),
                    cleared,
                });
            }
        }
    }

    /// Yeniden yükleme başarısızsa eski belge kalır; başka bir dosyaysa yanıltmasın diye kapatılır.
    fn clear_other_doc(&mut self, path: &std::path::Path) -> Option<u64> {
        if self.current_path.as_deref() == Some(path) {
            return None;
        }
        self.doc = None;
        self.current_path = None;
        self.doc_gen = self.doc_gen.wrapping_add(1).max(1);
        self.cache.clear();
        self.search = None;
        self.device_hl_cache.clear();
        self.hl_cache_selected = None;
        self.shared.search_active.store(false, Ordering::Release);
        Some(self.doc_gen)
    }

    fn cmd_search(&mut self, id: u64, query: String, start_page: usize) {
        if id < self.shared.latest_search_id.load(Ordering::Acquire) {
            return;
        }
        self.device_hl_cache.clear();
        self.hl_cache_selected = None;
        let page_count = self.doc.as_ref().map_or(0, Document::page_count);
        if query.is_empty() || page_count == 0 {
            self.search = None;
            self.shared.search_active.store(false, Ordering::Release);
            let _ = self.tx.send(WorkerEvent::Matches {
                id,
                query,
                count: 0,
                current: 0,
                done: true,
                jump: None,
                matched_page: None,
                selection_changed: true,
            });
            return;
        }
        let start = start_page.min(page_count - 1);
        let mut order = Vec::with_capacity(page_count);
        order.extend(start..page_count);
        order.extend(0..start);
        self.search = Some(SearchState {
            id,
            query,
            order,
            next_pos: 0,
            matches: Vec::new(),
            selected: None,
            done: false,
        });
        self.shared.search_active.store(true, Ordering::Release);
    }

    fn cmd_search_step(&mut self, dir: i32) {
        let Some(ref mut state) = self.search else {
            return;
        };
        if state.matches.is_empty() {
            return;
        }
        let len = state.matches.len();
        let cur = state.selected_index().unwrap_or(0);
        let next = if dir >= 0 {
            (cur + 1) % len
        } else {
            (cur + len - 1) % len
        };
        let key = state.matches[next].key;
        state.selected = Some(key);
        let id = state.id;
        let query = state.query.clone();
        let done = state.done;
        let jump = self.doc.as_ref().and_then(|d| match_jump_for(d, key));
        let _ = self.tx.send(WorkerEvent::Matches {
            id,
            query,
            count: len,
            current: next + 1,
            done,
            jump: Some(jump.unwrap_or(MatchJump {
                page: key.page_index + 1,
                frac: 0.0,
            })),
            matched_page: Some(key.page_index),
            selection_changed: true,
        });
    }

    fn cmd_click(&mut self, doc_gen: u64, hit: PageHit) {
        if doc_gen != self.doc_gen {
            return;
        }
        let Some(ref doc) = self.doc else {
            return;
        };
        let Some(page) = doc.load_page(hit.page_index) else {
            return;
        };
        if let Some(target) = page.link_at(hit.dev_x, hit.dev_y, hit.page_w, hit.page_h) {
            match target {
                LinkTarget::Internal { page, frac } => {
                    let _ = self.tx.send(WorkerEvent::InternalLink {
                        doc_gen,
                        page,
                        frac,
                    });
                }
                LinkTarget::External { url } => {
                    let _ = self.tx.send(WorkerEvent::OpenUrl { url });
                }
            }
        }
    }

    fn advance_search_one_page(&mut self) {
        let Some(ref doc) = self.doc else {
            self.search = None;
            self.shared.search_active.store(false, Ordering::Release);
            return;
        };
        let Some(ref mut state) = self.search else {
            self.shared.search_active.store(false, Ordering::Release);
            return;
        };
        if state.done {
            self.shared.search_active.store(false, Ordering::Release);
            return;
        }
        if state.id < self.shared.latest_search_id.load(Ordering::Acquire) {
            self.search = None;
            self.shared.search_active.store(false, Ordering::Release);
            return;
        }

        let Some(&page_index) = state.order.get(state.next_pos) else {
            state.done = true;
            self.shared.search_active.store(false, Ordering::Release);
            return;
        };
        state.next_pos += 1;
        let done = state.next_pos >= state.order.len();
        state.done = done;

        let hits: Vec<(usize, usize)> = doc
            .load_page(page_index)
            .and_then(|p| p.load_text().map(|tp| tp.find_all(&state.query)))
            .map(|list| list.into_iter().map(|h| (h.start, h.count)).collect())
            .unwrap_or_default();

        let prev_current = state.current_one_based();
        let had_selected = state.selected.is_some();
        let found = state.insert_page_hits(page_index, hits);

        let mut jump = None;
        let mut selection_changed = false;
        if !had_selected && found {
            // `order` geçerli sayfadan başlayıp ileriye sardığı için ilk bulunan en yakındır.
            if let Some(first) = state
                .matches
                .iter()
                .find(|m| m.key.page_index == page_index)
            {
                let key = first.key;
                state.selected = Some(key);
                selection_changed = true;
                jump = Some(match_jump_for(doc, key).unwrap_or(MatchJump {
                    page: key.page_index + 1,
                    frac: 0.0,
                }));
            }
        }

        let count = state.matches.len();
        let current = state.current_one_based();
        if done {
            self.shared.search_active.store(false, Ordering::Release);
        }
        if found || done || current != prev_current {
            let _ = self.tx.send(WorkerEvent::Matches {
                id: state.id,
                query: state.query.clone(),
                count,
                current,
                done,
                jump,
                matched_page: found.then_some(page_index),
                selection_changed,
            });
        }
    }

    fn build_visible_highlights(
        &mut self,
        doc_gen: u64,
        layout: &DocLayout,
        scroll_x: f32,
        scroll_y: f32,
        width: u32,
        height: u32,
    ) -> HashMap<usize, Vec<HighlightRect>> {
        let mut out = HashMap::new();
        let (Some(doc), Some(search)) = (self.doc.as_ref(), self.search.as_mut()) else {
            return out;
        };
        if search.matches.is_empty() {
            return out;
        }
        if self.hl_cache_selected != search.selected {
            self.device_hl_cache.clear();
            self.hl_cache_selected = search.selected;
        }
        let (_, vy0) = layout.clamp_scroll(scroll_x, scroll_y, width, height);
        let vy1 = vy0.saturating_add(height);
        let range = layout.visible_page_range(vy0, vy1);

        for rect in &layout.pages[range] {
            let page_index = rect.index;
            let cache_key = (doc_gen, page_index, layout.scale_key);
            if let Some(cached) = self.device_hl_cache.get(&cache_key) {
                if !cached.is_empty() {
                    out.insert(page_index, cached.clone());
                }
                continue;
            }
            let has_match = search
                .matches
                .iter()
                .any(|m| m.key.page_index == page_index);
            if !has_match {
                continue;
            }
            let (Ok(pw), Ok(ph)) = (i32::try_from(rect.width), i32::try_from(rect.height)) else {
                continue;
            };
            let Some(page) = doc.load_page(page_index) else {
                continue;
            };
            let needs_text = search
                .matches
                .iter()
                .any(|m| m.key.page_index == page_index && m.page_rects.is_none());
            if needs_text && let Some(tp) = page.load_text() {
                for m in search
                    .matches
                    .iter_mut()
                    .filter(|m| m.key.page_index == page_index && m.page_rects.is_none())
                {
                    let hit = crate::pdf::SearchHit {
                        start: m.key.start,
                        count: m.key.count,
                    };
                    m.page_rects = Some(tp.hit_rects_page(hit));
                }
            }
            let mut dev_rects = Vec::new();
            for m in search
                .matches
                .iter()
                .filter(|m| m.key.page_index == page_index)
            {
                let current = search.selected == Some(m.key);
                if let Some(ref prects) = m.page_rects {
                    for &pr in prects {
                        if let Some([x0, y0, x1, y1]) = page.page_rect_to_device(pw, ph, pr) {
                            dev_rects.push(HighlightRect {
                                x0,
                                y0,
                                x1,
                                y1,
                                current,
                            });
                        }
                    }
                }
            }
            self.device_hl_cache.insert(cache_key, dev_rects.clone());
            if !dev_rects.is_empty() {
                out.insert(page_index, dev_rects);
            }
        }
        out
    }

    fn handle_render(&mut self, req: RenderRequest) {
        if req.seq < self.shared.latest_render_seq.load(Ordering::Acquire) {
            return;
        }
        if req.doc_gen != self.doc_gen {
            self.shared
                .completed_render_seq
                .store(req.seq, Ordering::Release);
            return;
        }
        let Some(byte_len) = (req.width as usize)
            .checked_mul(req.height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            self.shared
                .completed_render_seq
                .store(req.seq, Ordering::Release);
            return;
        };
        if byte_len == 0 {
            self.shared
                .completed_render_seq
                .store(req.seq, Ordering::Release);
            return;
        }
        let highlights = self.build_visible_highlights(
            req.doc_gen,
            &req.layout,
            req.scroll_x,
            req.scroll_y,
            req.width,
            req.height,
        );
        if req.seq < self.shared.latest_render_seq.load(Ordering::Acquire) {
            return;
        }

        let mut buf = self.recycle_rx.try_recv().unwrap_or_default();
        if buf.len() != byte_len {
            buf.resize(byte_len, 0);
        }
        let stride = req.width * 4;
        if let Some(ref doc) = self.doc {
            self.cache.render_viewport(
                doc,
                req.doc_gen,
                &req.layout,
                req.scroll_x,
                req.scroll_y,
                req.width,
                req.height,
                &highlights,
                &mut buf,
                stride,
            );
            self.tools.paint(
                doc,
                &req.layout,
                (req.scroll_x, req.scroll_y),
                (req.width, req.height),
                &mut buf,
            );
        } else {
            for px in buf.chunks_exact_mut(4) {
                px.copy_from_slice(&BG_COLOR);
            }
        }
        if req.seq < self.shared.latest_render_seq.load(Ordering::Acquire) {
            return;
        }
        let outcome = FrameOutput {
            seq: req.seq,
            doc_gen: req.doc_gen,
            width: req.width,
            height: req.height,
            pixels: buf,
            rasterized_pages: self.cache.last_rasterized_pages().to_vec(),
            rasterized_total: self.cache.rasterized_count(),
        };
        if self.tx.send(WorkerEvent::Frame(outcome)).is_err() {
            return;
        }
        // Sonuç kanala girdikten sonra bayrak güncellenir: tersi ana döngüyü kayıp uyku yarışına sokar.
        self.shared
            .completed_render_seq
            .store(req.seq, Ordering::Release);
    }
}

fn match_jump_for(doc: &Document, key: MatchKey) -> Option<MatchJump> {
    let page = doc.load_page(key.page_index)?;
    let tp = page.load_text()?;
    let rects = tp.hit_rects_page(crate::pdf::SearchHit {
        start: key.start,
        count: key.count,
    });
    let first = rects.first()?;
    let (_, dy) = page.page_to_device(1000, 1000, first[0], first[1])?;
    Some(MatchJump {
        page: key.page_index + 1,
        frac: (dy as f32 / 1000.0).clamp(0.0, 1.0),
    })
}

fn worker_loop(
    shared: Arc<Shared>,
    tx: Sender<WorkerEvent>,
    recycle_rx: Receiver<Vec<u8>>,
    cache_max_bytes: usize,
) {
    let mut ctx = WorkerCtx {
        tools: Default::default(),
        lib: None,
        doc: None,
        current_path: None,
        doc_gen: 0,
        cache: PageCache::new(cache_max_bytes),
        search: None,
        device_hl_cache: HashMap::new(),
        hl_cache_selected: None,
        tx,
        recycle_rx,
        shared: Arc::clone(&shared),
    };

    loop {
        let (next_cmd, next_render, do_search_step) = {
            let Ok(mut guard) = shared.state.lock() else {
                break;
            };
            while !guard.shutdown
                && guard.commands.is_empty()
                && guard.render_slot.is_none()
                && ctx.search.as_ref().is_none_or(|s| s.done)
            {
                guard = match shared.cv.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if guard.shutdown {
                break;
            }
            if let Some(cmd) = guard.commands.pop_front() {
                (Some(cmd), None, false)
            } else if let Some(req) = guard.render_slot.take() {
                (None, Some(req), false)
            } else {
                (None, None, ctx.search.as_ref().is_some_and(|s| !s.done))
            }
        };

        if let Some(cmd) = next_cmd {
            ctx.handle_command(cmd);
        } else if let Some(req) = next_render {
            ctx.handle_render(req);
        } else if do_search_step {
            ctx.advance_search_one_page();
        }
    }
}
