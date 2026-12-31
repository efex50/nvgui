//! ratatui için nvgui resim ve video widget'ları.
//!
//! Neovim `:terminal` içinde çalışan bir ratatui programı, hücrelere `U+10EEEE`
//! tabanlı yer tutucu işaretler yazarak nvgui penceresinde resim ve video
//! gösterir. nvgui bağlı değilse veya yüzey hata verirse `alt` metni çizilir.

mod rpc;

use ratatui_core::buffer::{Buffer, CellWidth};
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Style};
use ratatui_core::text::Line;
use ratatui_core::widgets::Widget;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

/// En büyük yüzey yüksekliği (satır).
pub const MAX_ROWS: u16 = 112;
/// En büyük yüzey genişliği (sütun).
pub const MAX_COLS: u16 = 2000;
/// İstemci başına en büyük yüzey kimliği (`1..=111`).
pub const MAX_ID: u8 = 111;

const MARK_PREFIX: char = '\u{10EEEE}';
const DIACRITIC_BASE: u32 = 0x0300;
const DIACRITIC_COUNT: u16 = 112;

/// Video oynatma durumu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoStatus {
    /// Geçerli oynatma konumu (saniye).
    pub time: f64,
    /// Toplam süre (saniye).
    pub duration: f64,
    /// Duraklatıldı mı?
    pub paused: bool,
    /// Oynatma bitti mi?
    pub ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Image,
    Video,
}

impl Kind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }
}

pub(crate) struct SurfaceState {
    pub(crate) uid: u64,
    pub(crate) kind: Kind,
    pub(crate) path: String,
    pub(crate) desired_size: Option<(u16, u16)>,
    pub(crate) desired_bg: Option<String>,
    pub(crate) sent_spec: Option<(u16, u16, Option<String>)>,
    pub(crate) sent_any: bool,
    pub(crate) paused: Option<bool>,
    pub(crate) volume: Option<u8>,
    pub(crate) error: Option<String>,
    pub(crate) video: Option<VideoStatus>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) attached: bool,
    pub(crate) changed: bool,
    pub(crate) chan: Option<u64>,
    pub(crate) next_uid: u64,
    pub(crate) surfaces: BTreeMap<u8, SurfaceState>,
}

pub(crate) struct Inner {
    pub(crate) state: Mutex<State>,
    tx: Mutex<Option<Sender<rpc::Msg>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Inner {
    pub(crate) fn send(&self, msg: rpc::Msg) {
        let guard = lock_unpoison(&self.tx);
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(msg);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let tx = lock_unpoison(&self.tx).take();
        if let Some(tx) = tx {
            let _ = tx.send(rpc::Msg::Bye);
            drop(tx);
        }
        if let Some(handle) = lock_unpoison(&self.worker).take()
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

pub(crate) fn lock_unpoison<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// nvgui terminal köprüsü istemcisi.
///
/// Klonlamak ucuzdur (`Arc`). Arka planda `$NVIM` soketine bağlanır; bağlantı
/// yoksa veya koparsa hata vermez, widget'lar `alt` metnini çizer.
#[derive(Clone)]
pub struct Nvgui(Arc<Inner>);

impl Nvgui {
    /// Arka planda `$NVIM` üzerinden nvgui'ye bağlanır; asla beklemez veya hata vermez.
    pub fn connect() -> Self {
        let socket_path = std::env::var_os("NVIM")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let inner = Arc::new(Inner {
            state: Mutex::new(State::default()),
            tx: Mutex::new(None),
            worker: Mutex::new(None),
        });
        if let Some(path) = socket_path {
            let (tx, rx) = std::sync::mpsc::channel();
            *lock_unpoison(&inner.tx) = Some(tx.clone());
            let worker_inner = Arc::downgrade(&inner);
            if let Ok(handle) = std::thread::Builder::new()
                .name("nvgui-rpc".to_owned())
                .spawn(move || rpc::run(path, worker_inner, tx, rx))
            {
                *lock_unpoison(&inner.worker) = Some(handle);
            } else {
                *lock_unpoison(&inner.tx) = None;
            }
        }
        Self(inner)
    }

    /// Resim yüzeyi oluşturur. Göreli yol mutlak yola çevrilir.
    ///
    /// 111 yüzey dolduysa yüzey yalnız `alt` metnini çizer.
    pub fn image(&self, path: impl AsRef<Path>) -> Surface {
        self.create_surface(Kind::Image, path.as_ref())
    }

    /// Video yüzeyi oluşturur. Göreli yol mutlak yola çevrilir.
    ///
    /// 111 yüzey dolduysa yüzey yalnız `alt` metnini çizer.
    pub fn video(&self, path: impl AsRef<Path>) -> Surface {
        self.create_surface(Kind::Video, path.as_ref())
    }

    /// nvgui penceresi şu an bağlı ve çizime hazır mı?
    pub fn is_attached(&self) -> bool {
        lock_unpoison(&self.0.state).attached
    }

    /// Son çağrıdan beri yeniden çizim gerektiren bir olay oldu mu?
    ///
    /// Bağlanma, ayrılma, yüzey hatası veya video durumu değişiminde `true`
    /// döner ve bayrağı sıfırlar.
    pub fn changed(&self) -> bool {
        let mut state = lock_unpoison(&self.0.state);
        std::mem::take(&mut state.changed)
    }

    fn create_surface(&self, kind: Kind, path: &Path) -> Surface {
        let abs = abs_path(path);
        let mut state = lock_unpoison(&self.0.state);
        let id = (1..=MAX_ID).find(|id| !state.surfaces.contains_key(id));
        let uid = if let Some(id) = id {
            state.next_uid = state.next_uid.wrapping_add(1);
            let uid = state.next_uid;
            state.surfaces.insert(
                id,
                SurfaceState {
                    uid,
                    kind,
                    path: abs,
                    desired_size: None,
                    desired_bg: None,
                    sent_spec: None,
                    sent_any: false,
                    paused: None,
                    volume: None,
                    error: None,
                    video: None,
                },
            );
            uid
        } else {
            0
        };
        Surface {
            inner: Arc::clone(&self.0),
            id,
            uid,
            kind,
        }
    }
}

/// Bir resim veya video yüzeyi.
///
/// Düşürüldüğünde sunucuya `remove` bildirimi gönderilir.
pub struct Surface {
    inner: Arc<Inner>,
    id: Option<u8>,
    uid: u64,
    kind: Kind,
}

impl Surface {
    /// Kaynak dosya yolunu değiştirir. Göreli yol mutlak yola çevrilir.
    pub fn set_path(&mut self, path: impl AsRef<Path>) {
        let Some(id) = self.id else {
            return;
        };
        let abs = abs_path(path.as_ref());
        let need_sync = {
            let mut state = lock_unpoison(&self.inner.state);
            let attached = state.attached;
            let Some(entry) = state.surfaces.get_mut(&id) else {
                return;
            };
            if entry.uid != self.uid || entry.path == abs {
                return;
            }
            entry.path = abs;
            entry.sent_spec = None;
            entry.error = None;
            entry.video = None;
            // Yeni dosya baştan oynar; duraklatma eskisine aitti.
            entry.paused = None;
            attached && entry.desired_size.is_some()
        };
        if need_sync {
            self.inner.send(rpc::Msg::SyncSurface(id, self.uid));
        }
    }

    /// Sunucudan bu yüzey için gelen son hata iletisi.
    pub fn error(&self) -> Option<String> {
        let id = self.id?;
        let state = lock_unpoison(&self.inner.state);
        state
            .surfaces
            .get(&id)
            .filter(|e| e.uid == self.uid)
            .and_then(|e| e.error.clone())
    }

    /// Videoyu oynatır (resim yüzeyinde etkisizdir).
    pub fn play(&self) {
        self.set_paused(false);
    }

    /// Videoyu duraklatır (resim yüzeyinde etkisizdir).
    pub fn pause(&self) {
        self.set_paused(true);
    }

    /// Videoyu mutlak saniye konumuna sarar (resim yüzeyinde etkisizdir).
    pub fn seek(&self, seconds: f64) {
        self.send_seek(seconds, false);
    }

    /// Videoyu göreli saniye kadar sarar (resim yüzeyinde etkisizdir).
    pub fn seek_by(&self, seconds: f64) {
        self.send_seek(seconds, true);
    }

    /// Ses düzeyini `0..=100` aralığında ayarlar (resim yüzeyinde etkisizdir).
    pub fn set_volume(&self, volume: u8) {
        if self.kind != Kind::Video {
            return;
        }
        let Some(id) = self.id else {
            return;
        };
        let clamped = volume.min(100);
        {
            let mut state = lock_unpoison(&self.inner.state);
            let Some(entry) = state.surfaces.get_mut(&id) else {
                return;
            };
            if entry.uid != self.uid {
                return;
            }
            entry.volume = Some(clamped);
        }
        self.inner.send(rpc::Msg::Video {
            id,
            uid: self.uid,
            pause: None,
            seek: None,
            relative: false,
            volume: Some(clamped),
        });
    }

    /// Son alınan video oynatma durumu.
    pub fn status(&self) -> Option<VideoStatus> {
        if self.kind != Kind::Video {
            return None;
        }
        let id = self.id?;
        let state = lock_unpoison(&self.inner.state);
        state
            .surfaces
            .get(&id)
            .filter(|e| e.uid == self.uid)
            .and_then(|e| e.video)
    }

    /// ratatui `render_widget` için widget oluşturur.
    pub fn widget(&self) -> SurfaceWidget<'_> {
        SurfaceWidget {
            surface: self,
            alt: String::new(),
            background: None,
        }
    }

    fn set_paused(&self, paused: bool) {
        if self.kind != Kind::Video {
            return;
        }
        let Some(id) = self.id else {
            return;
        };
        {
            let mut state = lock_unpoison(&self.inner.state);
            let Some(entry) = state.surfaces.get_mut(&id) else {
                return;
            };
            if entry.uid != self.uid {
                return;
            }
            entry.paused = Some(paused);
        }
        self.inner.send(rpc::Msg::Video {
            id,
            uid: self.uid,
            pause: Some(paused),
            seek: None,
            relative: false,
            volume: None,
        });
    }

    fn send_seek(&self, seconds: f64, relative: bool) {
        if self.kind != Kind::Video || !seconds.is_finite() {
            return;
        }
        let Some(id) = self.id else {
            return;
        };
        self.inner.send(rpc::Msg::Video {
            id,
            uid: self.uid,
            pause: None,
            seek: Some(seconds),
            relative,
            volume: None,
        });
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let Some(id) = self.id else {
            return;
        };
        let maybe_live = {
            let mut state = lock_unpoison(&self.inner.state);
            let matches = state.surfaces.get(&id).is_some_and(|e| e.uid == self.uid);
            if matches {
                state
                    .surfaces
                    .remove(&id)
                    .is_some_and(|e| e.sent_any || e.desired_size.is_some())
            } else {
                false
            }
        };
        if maybe_live {
            self.inner.send(rpc::Msg::Remove(id, self.uid));
        }
    }
}

impl Widget for &Surface {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.widget().render(area, buf);
    }
}

/// Bir [`Surface`] için ratatui widget'ı.
pub struct SurfaceWidget<'a> {
    surface: &'a Surface,
    alt: String,
    background: Option<Color>,
}

impl SurfaceWidget<'_> {
    /// nvgui bağlı değilken veya hata durumunda ortada gösterilecek metin.
    pub fn alt(mut self, text: impl Into<String>) -> Self {
        self.alt = text.into();
        self
    }

    /// Yüzeyin zemin rengi. `Color::Rgb` sunucuya `#rrggbb` olarak da iletilir.
    pub fn background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }
}

impl Widget for SurfaceWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        (&self).render(area, buf);
    }
}

impl Widget for &SurfaceWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let used_w = area.width.min(MAX_COLS);
        let used_h = area.height.min(MAX_ROWS);
        if used_w == 0 || used_h == 0 {
            return;
        }
        let logical = Rect::new(area.x, area.y, used_w, used_h);
        let visible = logical.intersection(buf.area);
        let bg_hex = self.background.and_then(color_to_hex);

        let (attached, error, need_sync) = {
            let mut state = lock_unpoison(&self.surface.inner.state);
            let attached = state.attached;
            let mut error = None;
            let mut need_sync = false;
            if let Some(id) = self.surface.id
                && let Some(entry) = state.surfaces.get_mut(&id)
                && entry.uid == self.surface.uid
            {
                let desired_size = Some((used_h, used_w));
                if entry.desired_size != desired_size || entry.desired_bg != bg_hex {
                    entry.desired_size = desired_size;
                    entry.desired_bg = bg_hex;
                    let target = Some((used_h, used_w, entry.desired_bg.clone()));
                    need_sync = attached && entry.sent_spec != target;
                }
                error = entry.error.clone();
            }
            (attached, error, need_sync)
        };

        if need_sync && let Some(id) = self.surface.id {
            self.surface
                .inner
                .send(rpc::Msg::SyncSurface(id, self.surface.uid));
        }

        if visible.is_empty() {
            return;
        }

        match self.surface.id {
            Some(id) if attached && error.is_none() => {
                draw_placeholders(id, logical, visible, self.background, buf);
            }
            _ => {
                draw_alt(logical, visible, &self.alt, self.background, buf);
            }
        }
    }
}

fn draw_placeholders(
    id: u8,
    logical: Rect,
    visible: Rect,
    background: Option<Color>,
    buf: &mut Buffer,
) {
    let mut encoded = [0u8; 12];
    for y in visible.top()..visible.bottom() {
        let row = y.saturating_sub(logical.y);
        for x in visible.left()..visible.right() {
            let col = x.saturating_sub(logical.x);
            if let Some(mark) = encode_mark(id, row, col, &mut encoded)
                && let Some(cell) = buf.cell_mut((x, y))
            {
                cell.reset();
                cell.set_symbol(mark);
                if let Some(bg) = background {
                    cell.set_bg(bg);
                }
            }
        }
    }
}

fn draw_alt(logical: Rect, visible: Rect, alt: &str, background: Option<Color>, buf: &mut Buffer) {
    let bg_style = background.map_or_else(Style::default, |bg| Style::default().bg(bg));
    for y in visible.top()..visible.bottom() {
        for x in visible.left()..visible.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                if let Some(bg) = background {
                    cell.set_bg(bg);
                }
            }
        }
    }

    let text = alt.lines().next().unwrap_or("");
    if text.is_empty() {
        return;
    }
    let y = logical.y.saturating_add(logical.height / 2);
    if y < visible.top() || y >= visible.bottom() {
        return;
    }

    let line = Line::raw(text);
    let total_w = line.width().min(u16::MAX as usize) as u16;
    let mut cur_x = logical
        .x
        .saturating_add(logical.width.saturating_sub(total_w) / 2);

    for grapheme in line.styled_graphemes(bg_style) {
        let width = grapheme.symbol.cell_width();
        if width == 0 {
            continue;
        }
        let end_x = cur_x.saturating_add(width);
        if end_x > logical.right() {
            break;
        }
        if cur_x >= visible.left() && end_x <= visible.right() {
            if let Some(cell) = buf.cell_mut((cur_x, y)) {
                cell.set_symbol(grapheme.symbol).set_style(bg_style);
            }
            for tx in cur_x.saturating_add(1)..end_x {
                if let Some(cell) = buf.cell_mut((tx, y)) {
                    cell.reset();
                    if let Some(bg) = background {
                        cell.set_bg(bg);
                    }
                }
            }
        }
        cur_x = end_x;
    }
}

fn encode_mark(id: u8, row: u16, col: u16, out: &mut [u8; 12]) -> Option<&str> {
    if !(1..=MAX_ID).contains(&id) || row >= MAX_ROWS || col >= MAX_COLS {
        return None;
    }
    let chars = [
        MARK_PREFIX,
        char::from_u32(DIACRITIC_BASE + u32::from(id))?,
        char::from_u32(DIACRITIC_BASE + u32::from(row))?,
        char::from_u32(DIACRITIC_BASE + u32::from(col / DIACRITIC_COUNT))?,
        char::from_u32(DIACRITIC_BASE + u32::from(col % DIACRITIC_COUNT))?,
    ];
    let mut len = 0;
    for ch in chars {
        let written = ch.encode_utf8(&mut out[len..]);
        len += written.len();
    }
    std::str::from_utf8(&out[..len]).ok()
}

fn abs_path(path: &Path) -> String {
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    full.to_string_lossy().into_owned()
}

fn color_to_hex(color: Color) -> Option<String> {
    match color {
        Color::Rgb(r, g, b) => Some(format!("#{r:02x}{g:02x}{b:02x}")),
        _ => None,
    }
}
