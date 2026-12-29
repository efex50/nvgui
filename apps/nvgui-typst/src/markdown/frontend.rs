//! Derleme thread'inde Markdown akışı: dönüştür, derle, derlenemeyen parçayı
//! devre dışı bırakıp yeniden dene; `mmdc` çizimlerini arka planda üretir.

use super::{Converted, Settings, Warning, convert, convert_plain, md_offset, probe_document};
use crate::compiler::{CompileOutput, Frontend, Waker, compile_once};
use crate::protocol::{DiagSeverity, DiagnosticItem};
use crate::world::PreviewWorld;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::ops::Range;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use typst::WorldExt;
use typst::layout::{Frame, FrameItem, Point};
use typst::syntax::{Source, Span};
use typst_layout::PagedDocument;

const DIAGRAM_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PARALLEL: usize = 2;
const MAX_CACHED: usize = 64;
const MAX_SVG: u64 = 4 * 1024 * 1024;

/// Belgede çizilmiş bir öğenin Markdown karşılığı ve yeri.
#[derive(Debug, Clone, Copy)]
pub struct Anchor {
    pub md: usize,
    /// 0 tabanlı sayfa.
    pub page: usize,
    pub point: Point,
}

/// Derlenmiş belgeyle birlikte giden Markdown eşlemesi.
#[derive(Debug, Default)]
pub struct MdView {
    pub text: String,
    pub segments: Vec<(Range<usize>, Range<usize>)>,
    pub anchors: Vec<Anchor>,
    line_starts: Vec<usize>,
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

impl MdView {
    pub fn new(
        text: String,
        segments: Vec<(Range<usize>, Range<usize>)>,
        anchors: Vec<Anchor>,
    ) -> Self {
        let line_starts = line_starts(&text);
        Self {
            text,
            segments,
            anchors,
            line_starts,
        }
    }

    /// Markdown bayt konumundaki (ya da hemen öncesindeki) içeriğin belgedeki yeri.
    pub fn anchor_for(&self, byte: usize) -> Option<Anchor> {
        let best = self
            .anchors
            .iter()
            .filter(|a| a.md <= byte)
            .map(|a| a.md)
            .max();
        match best {
            Some(md) => self.anchors.iter().find(|a| a.md == md).copied(),
            None => self.anchors.iter().min_by_key(|a| a.md).copied(),
        }
    }

    pub fn line_col(&self, byte: usize) -> (usize, usize) {
        let mut at = byte.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        let line = self
            .line_starts
            .partition_point(|&s| s <= at)
            .saturating_sub(1);
        let col = at - self.line_starts.get(line).copied().unwrap_or(0);
        (line, col)
    }
}

fn walk(frame: &Frame, page: usize, visit: &mut dyn FnMut(Span, usize, Point)) {
    for (pos, item) in frame.items() {
        match item {
            FrameItem::Group(group) => {
                // Grup dönüşümü (ölçek, kaydırma) yerel koordinatlara uygulanır.
                walk(&group.frame, page, &mut |span, page, local| {
                    visit(span, page, *pos + local.transform(group.transform));
                });
            }
            FrameItem::Text(text) => {
                if let Some(glyph) = text.glyphs.first() {
                    visit(glyph.span.0, page, Point::new(pos.x, pos.y - text.size));
                }
            }
            FrameItem::Shape(_, span) | FrameItem::Image(_, _, span) => visit(*span, page, *pos),
            _ => {}
        }
    }
}

fn anchors(
    world: &PreviewWorld,
    doc: &PagedDocument,
    main: &Source,
    segments: &[(Range<usize>, Range<usize>)],
) -> Vec<Anchor> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (page, p) in doc.pages().iter().enumerate() {
        walk(&p.frame, page, &mut |span, page, point| {
            if span.id() != Some(main.id()) {
                return;
            }
            let Some(range) = world.range(span) else {
                return;
            };
            if let Some(md) = md_offset(segments, range.start)
                && seen.insert(md)
            {
                out.push(Anchor { md, page, point });
            }
        });
    }
    out
}

enum State {
    Pending,
    Done(String),
    Failed(String),
}

struct Diagrams {
    command: PathBuf,
    states: Arc<Mutex<HashMap<u64, State>>>,
    threads: Vec<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    waker: Option<Waker>,
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn create_mmdc_dir() -> Result<PathBuf, String> {
    let mut buf = [0u8; 8];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| e.to_string())?;
    let dir = std::env::temp_dir().join(format!("nvgui-mmdc-{:016x}", u64::from_be_bytes(buf)));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    Ok(dir)
}

fn run_mmdc(
    command: &Path,
    source: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String, String> {
    let dir = create_mmdc_dir()?;
    let result = (|| {
        let input = dir.join("d.mmd");
        let output = dir.join("d.svg");
        let config = dir.join("c.json");
        fs::write(&input, source).map_err(|e| e.to_string())?;
        // HTML etiketleri (`foreignObject`) SVG çizicide görünmez.
        fs::write(
            &config,
            r#"{"htmlLabels":false,"flowchart":{"htmlLabels":false},"securityLevel":"strict"}"#,
        )
        .map_err(|e| e.to_string())?;
        let mut child = Command::new(command)
            .arg("-i")
            .arg(&input)
            .arg("-o")
            .arg(&output)
            .arg("-c")
            .arg(&config)
            .arg("-q")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| e.to_string())?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            let expired = started.elapsed() > timeout;
            if expired || cancel.load(Ordering::Relaxed) {
                // Tarayıcı alt süreçleri de ölsün diye tüm grup.
                if let Some(pid) = rustix::process::Pid::from_raw(child.id().cast_signed()) {
                    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                }
                let _ = child.wait();
                return Err(if expired {
                    "mmdc zaman aşımı".into()
                } else {
                    "iptal".into()
                });
            }
            thread::sleep(Duration::from_millis(30));
        };
        if !status.success() {
            return Err(format!("mmdc başarısız ({status})"));
        }
        let mut svg = String::new();
        fs::File::open(&output)
            .and_then(|f| f.take(MAX_SVG).read_to_string(&mut svg))
            .map_err(|e| format!("mmdc çıktısı okunamadı: {e}"))?;
        Ok(svg)
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

impl Diagrams {
    fn find(command: &str, waker: Option<Waker>) -> Option<Self> {
        find_in_path(command).map(|command| Self {
            command,
            states: Arc::default(),
            threads: Vec::new(),
            cancel: Arc::default(),
            waker,
        })
    }

    fn svg(&self, key: u64) -> Option<String> {
        match self.states.lock().ok()?.get(&key)? {
            State::Done(svg) => Some(svg.clone()),
            _ => None,
        }
    }

    /// Henüz çizilmemişleri başlatır; aynı anda en çok `MAX_PARALLEL` süreç.
    fn start(&mut self, wanted: &[(u64, String)]) {
        self.threads.retain(|t| !t.is_finished());
        let Ok(mut states) = self.states.lock() else {
            return;
        };
        if states.len() > MAX_CACHED {
            states.retain(|k, s| matches!(s, State::Pending) || wanted.iter().any(|w| w.0 == *k));
        }
        let mut running = states
            .values()
            .filter(|s| matches!(s, State::Pending))
            .count();
        for (key, source) in wanted {
            if states.contains_key(key) || running >= MAX_PARALLEL {
                continue;
            }
            states.insert(*key, State::Pending);
            running += 1;
            let (key, source) = (*key, source.clone());
            let command = self.command.clone();
            let shared = Arc::clone(&self.states);
            let cancel = Arc::clone(&self.cancel);
            let waker = self.waker.clone();
            self.threads.push(thread::spawn(move || {
                let state = match run_mmdc(&command, &source, &cancel, DIAGRAM_TIMEOUT) {
                    Ok(svg) => State::Done(svg),
                    Err(e) => State::Failed(e),
                };
                if let Ok(mut map) = shared.lock() {
                    map.insert(key, state);
                }
                if let Some(w) = waker {
                    w.wake();
                }
            }));
        }
    }

    fn failures(&self, wanted: &[(u64, String)]) -> Vec<String> {
        let Ok(states) = self.states.lock() else {
            return Vec::new();
        };
        wanted
            .iter()
            .filter_map(|(k, _)| match states.get(k) {
                Some(State::Failed(e)) => Some(e.clone()),
                _ => None,
            })
            .collect()
    }

    fn wait(&mut self) {
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Diagrams {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.wait();
    }
}

pub struct MarkdownFrontend {
    main: PathBuf,
    base: PathBuf,
    root: PathBuf,
    text: String,
    paged: bool,
    disabled: HashMap<u64, String>,
    diagrams: Option<Diagrams>,
}

impl MarkdownFrontend {
    /// `waker` yoksa (toplu çıktı) dış çizimler beklenir.
    pub fn new(world: &PreviewWorld, text: String, waker: Option<Waker>) -> Self {
        let main = world.main_path().to_path_buf();
        let base = main
            .parent()
            .map_or_else(|| world.root().to_path_buf(), Path::to_path_buf);
        let command = std::env::var("NVGUI_MMDC").unwrap_or_else(|_| "mmdc".into());
        let diagrams = Diagrams::find(&command, waker);
        Self {
            main,
            base,
            root: world.root().to_path_buf(),
            text,
            paged: false,
            disabled: HashMap::new(),
            diagrams,
        }
    }

    /// A4 sayfalara böler; varsayılan tek ve kesintisiz sayfadır.
    #[must_use]
    pub fn with_pages(mut self, paged: bool) -> Self {
        self.paged = paged;
        self
    }

    /// Dış çizici komutunu değiştirir; bulunamazsa yerleşik çizici kullanılır.
    #[must_use]
    pub fn with_diagram_command(mut self, command: &str, waker: Option<Waker>) -> Self {
        self.diagrams = Diagrams::find(command, waker);
        self
    }

    fn convert(&self) -> Converted {
        let diagrams = &self.diagrams;
        convert(
            &self.text,
            &Settings {
                base: &self.base,
                root: &self.root,
                disabled: &self.disabled,
                paged: self.paged,
                diagram: &|key| diagrams.as_ref().and_then(|d| d.svg(key)),
            },
        )
    }

    /// Derlenemeyen parçaları ayıklayarak derler; son çare kaynağı düz gösterir.
    fn build(&mut self, world: &mut PreviewWorld, seq: u64) -> (Converted, CompileOutput) {
        for round in 0..6 {
            let conv = self.convert();
            let _ = world.set_overlay(&self.main, conv.typst.clone());
            let out = compile_once(world, seq);
            if out.compiled.is_some() {
                return (conv, out);
            }
            let offsets = error_offsets(&conv.typst, &out.diagnostics);
            let mut found = false;
            for offset in offsets {
                if let Some(f) = conv
                    .fragments
                    .iter()
                    .filter(|f| f.typst.contains(&offset))
                    .min_by_key(|f| f.typst.len())
                {
                    let reason = error_reason(&out.diagnostics);
                    found |= self.disabled.insert(f.key, reason).is_none();
                }
            }
            if !found {
                // Hatanın yeri bilinmiyor: parçalar tek tek denenir.
                for f in &conv.fragments {
                    let Some(code) = conv.typst.get(f.typst.clone()) else {
                        continue;
                    };
                    let _ = world.set_overlay(&self.main, probe_document(code));
                    let probe = compile_once(world, seq);
                    if probe.compiled.is_none() {
                        let reason = error_reason(&probe.diagnostics);
                        found |= self.disabled.insert(f.key, reason).is_none();
                    }
                }
            }
            if round == 4 {
                for f in &conv.fragments {
                    found |= self
                        .disabled
                        .insert(f.key, "derlenemedi".to_owned())
                        .is_none();
                }
            }
            if !found {
                break;
            }
        }
        let mut conv = convert_plain(&self.text, self.paged);
        conv.warnings.push(Warning {
            line: 0,
            message: "belge derlenemedi; kaynak düz metin gösteriliyor".into(),
        });
        let _ = world.set_overlay(&self.main, conv.typst.clone());
        let out = compile_once(world, seq);
        (conv, out)
    }
}

fn error_offsets(typst: &str, diagnostics: &[DiagnosticItem]) -> Vec<usize> {
    let starts = line_starts(typst);
    diagnostics
        .iter()
        .filter(|d| d.severity == DiagSeverity::Error)
        .filter_map(|d| starts.get(d.line).map(|s| s + d.col))
        .collect()
}

fn error_reason(diagnostics: &[DiagnosticItem]) -> String {
    diagnostics
        .iter()
        .find(|d| d.severity == DiagSeverity::Error)
        .map_or_else(|| "derlenemedi".to_owned(), |d| d.message.clone())
}

impl Frontend for MarkdownFrontend {
    fn compile(
        &mut self,
        world: &mut PreviewWorld,
        mut updates: HashMap<PathBuf, String>,
        seq: u64,
    ) -> CompileOutput {
        if let Some(text) = updates.remove(&self.main) {
            self.text = text;
        }
        for (path, text) in updates {
            let _ = world.set_overlay(&path, text);
        }
        let (mut conv, mut out) = self.build(world, seq);
        if let Some(d) = &mut self.diagrams {
            d.start(&conv.diagrams);
            if d.waker.is_none() && !conv.diagrams.is_empty() {
                loop {
                    d.wait();
                    d.start(&conv.diagrams);
                    if d.threads.is_empty() {
                        break;
                    }
                }
                (conv, out) = self.build(world, seq);
            }
        }
        if let Some(d) = &self.diagrams {
            for e in d.failures(&conv.diagrams) {
                conv.warnings.push(Warning {
                    line: 0,
                    message: format!("{e}; yerleşik çizim kullanıldı"),
                });
            }
        }

        out.warnings = conv.warnings.clone();
        out.diagnostics = conv
            .warnings
            .iter()
            .map(|w| DiagnosticItem {
                path: self.main.to_string_lossy().into_owned(),
                line: w.line,
                col: 0,
                end_line: w.line,
                end_col: 0,
                severity: crate::protocol::DiagSeverity::Warning,
                message: w.message.clone(),
            })
            .collect();
        if let Some(doc) = &mut out.compiled {
            let found = doc
                .sources
                .main_source()
                .map(|main| anchors(world, &doc.document, &main, &conv.segments))
                .unwrap_or_default();
            doc.markdown = Some(Arc::new(MdView::new(
                self.text.clone(),
                conv.segments,
                found,
            )));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diag(line: usize, col: usize, severity: DiagSeverity, message: &str) -> DiagnosticItem {
        DiagnosticItem {
            path: "belge.md".into(),
            line,
            col,
            end_line: line,
            end_col: col,
            severity,
            message: message.into(),
        }
    }

    #[test]
    fn mmdc_dir_is_private_and_unique() {
        use std::os::unix::fs::PermissionsExt;
        let a = create_mmdc_dir().expect("birinci dizin");
        let b = create_mmdc_dir().expect("ikinci dizin");
        let mode_a = fs::metadata(&a).expect("meta a").permissions().mode() & 0o777;
        let mode_b = fs::metadata(&b).expect("meta b").permissions().mode() & 0o777;
        let _ = fs::remove_dir(&a);
        let _ = fs::remove_dir(&b);
        assert_ne!(a, b);
        assert_eq!(mode_a, 0o700);
        assert_eq!(mode_b, 0o700);
    }

    #[test]
    fn error_helpers_ignore_warnings() {
        let typst = "ilk\nikinci\nüçüncü";
        let diags = vec![
            diag(0, 1, DiagSeverity::Warning, "uyarı"),
            diag(1, 2, DiagSeverity::Error, "hata"),
            diag(2, 0, DiagSeverity::Warning, "başka uyarı"),
        ];
        // "ilk\n" 4 bayt, satır 1 sütun 2 => 6.
        assert_eq!(error_offsets(typst, &diags), vec![6]);
        assert_eq!(error_reason(&diags), "hata");
        assert_eq!(error_reason(&diags[..1]), "derlenemedi");
    }

    #[test]
    fn walk_scales_group_child_coordinates() {
        use typst::layout::{Abs, GroupItem, Ratio, Size, Transform};
        use typst::visualize::{Color, Geometry};

        let mut inner = Frame::soft(Size::zero());
        let span = Span::detached();
        inner.push(
            Point::new(Abs::pt(20.0), Abs::pt(40.0)),
            FrameItem::Shape(Geometry::Rect(Size::zero()).filled(Color::BLACK), span),
        );
        let mut group = GroupItem::new(inner);
        group.transform = Transform::scale(Ratio::new(0.5), Ratio::new(2.0))
            .post_concat(Transform::translate(Abs::pt(3.0), Abs::pt(4.0)));
        let mut outer = Frame::soft(Size::zero());
        outer.push(
            Point::new(Abs::pt(10.0), Abs::pt(5.0)),
            FrameItem::Group(group),
        );

        let mut got = Vec::new();
        walk(&outer, 2, &mut |s, page, pt| got.push((s, page, pt)));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, span);
        assert_eq!(got[0].1, 2);
        // x: 10 + (20 * 0.5 + 3) = 23, y: 5 + (40 * 2.0 + 4) = 89.
        assert!((got[0].2.x.to_pt() - 23.0).abs() < 1e-6);
        assert!((got[0].2.y.to_pt() - 89.0).abs() < 1e-6);
    }

    #[test]
    fn md_view_line_col_matches_boundaries_and_utf8() {
        let empty = MdView::new(String::new(), Vec::new(), Vec::new());
        assert_eq!(empty.line_col(0), (0, 0));
        assert_eq!(empty.line_col(42), (0, 0));

        // 'ş' (0..2), 'a' (2), '\n' (3), '\n' (4), 'İ' (5..7), 'b' (7), '\n' (8)
        let view = MdView::new("şa\n\nİb\n".into(), Vec::new(), Vec::new());
        assert_eq!(view.line_col(0), (0, 0));
        assert_eq!(view.line_col(1), (0, 0));
        assert_eq!(view.line_col(2), (0, 2));
        assert_eq!(view.line_col(3), (0, 3));
        assert_eq!(view.line_col(4), (1, 0));
        assert_eq!(view.line_col(5), (2, 0));
        assert_eq!(view.line_col(6), (2, 0));
        assert_eq!(view.line_col(7), (2, 2));
        assert_eq!(view.line_col(8), (2, 3));
        assert_eq!(view.line_col(9), (3, 0));
        assert_eq!(view.line_col(999), (3, 0));

        let no_nl = MdView::new("tek\nçift".into(), Vec::new(), Vec::new());
        assert_eq!(no_nl.line_col(4), (1, 0));
        assert_eq!(no_nl.line_col(100), (1, 5));
        assert_eq!(MdView::default().line_col(5), (0, 0));
    }
}
