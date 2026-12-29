//! Oturum tarafı canvas sunucusu (`CanvasServer`).
//!
//! Her surface için `c<id>-<generation>.sock` (tek üretici, `SO_PEERCRED` ile aynı uid)
//! açar. Kök `Cargo.toml` içinde `rustix` crate'inin `event` özelliği etkin olmadığı için
//! (`poll` + `eventfd` mevcut değil), her bağlantı kendi okuyucu ve yazıcı thread'inde
//! çalışır; `send` ve `try_recv` hiçbir zaman soket G/Ç'si üzerinde bloklanmaz, yavaş
//! üreticiler sınırlı kuyruk taştığında düşürülür ve diğer surface'leri etkilemez.

use crate::canvas::{self, Lease, Pointer, PointerKind, Scroll, ToProducer, ToServer, Viewport};
use crate::shm::{self, MAX_SLOTS, ShmRegion};
use crate::wire::{self, WireError};
use crate::{CANVAS_INPUT_VERSION, PROTOCOL_VERSION};
use nvgui_core::input::KeyEvent;
use nvgui_core::{
    frame::{CpuFrame, PixelLayout},
    geometry::{PixelRect, Size},
    id::{ImageKey, PartId, SurfaceRef},
};
use rustix::fd::{AsFd, OwnedFd};
use rustix::net::sockopt::{Timeout, set_socket_timeout, socket_peercred};
use rustix::process::getuid;
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::fs::{self, Permissions};
use std::io;
use std::net::Shutdown;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use thiserror::Error;

/// Bağlantı başına en fazla bekleyen giden komut sayısı (`Viewport` hariç).
const MAX_OUTBOX_ITEMS: usize = 256;
/// Bağlantı başına en fazla bekleyen giden bayt sayısı (32 MiB).
const MAX_OUTBOX_BYTES: usize = 32 * 1024 * 1024;
/// Tek bir surface için bekleyen `Message`/`ContentSize` üst sınırı.
const MAX_INCOMING_CONTROL_PER_SURFACE: usize = 256;
/// Tek bir `sendmsg` çağrısının takılma üst sınırı.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Birleştirilmeden tutulabilecek en fazla damage dikdörtgeni.
const MAX_MERGED_DAMAGE: usize = 16;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("çalışma dizini geçersiz veya 0700 değil: {0}")]
    InvalidRuntimeDir(PathBuf),
    #[error("surface zaten açık: {0:?}")]
    AlreadyOpen(SurfaceRef),
    #[error("bilinmeyen veya kapalı surface: {0:?}")]
    UnknownSurface(SurfaceRef),
    #[error("mesaj çok büyük: {len} bayt (en fazla {max})")]
    MessageTooLarge { len: usize, max: usize },
    #[error("üretici çıkış kuyruğu taştı: {0:?}")]
    QueueFull(SurfaceRef),
    #[error("G/Ç hatası: {0}")]
    Io(#[from] io::Error),
}

/// Oturumdan üreticiye gönderilen komutlar.
#[derive(Debug, Clone)]
pub enum CanvasCmd {
    Resized {
        size: Size,
        scale: f64,
    },
    Visible(bool),
    Message(Vec<u8>),
    /// Yalnızca son değer tutulur; öncekilerle birleştirilir.
    Viewport(Viewport),
    Click {
        u: f32,
        v: f32,
        button: u32,
    },
    Key(KeyEvent),
    /// Ardışık hareketler birleştirilir.
    Pointer(Pointer),
    /// Ardışık tekerlek adımları toplanır.
    Scroll(Scroll),
    Focus(bool),
    Close,
}

/// Üreticiden oturuma gelen olaylar.
#[derive(Debug, Clone)]
pub enum CanvasEvent {
    Connected(SurfaceRef),
    /// `PartId(0)` kök surface; paylaşılan bellekten sahipli kopya.
    Frame(CpuFrame),
    Message(SurfaceRef, Vec<u8>),
    ContentSize(SurfaceRef, Size),
    Disconnected(SurfaceRef),
    Failed(SurfaceRef, String),
}

enum Outgoing {
    Welcome {
        version: u32,
        surface: SurfaceRef,
    },
    Buffers {
        layout: PixelLayout,
        slots: u32,
        fds: Vec<OwnedFd>,
    },
    Release {
        lease: Lease,
    },
    Resized {
        size: Size,
        scale: f64,
    },
    Visible(bool),
    Message(Vec<u8>),
    Viewport(Viewport),
    Click {
        u: f32,
        v: f32,
        button: u32,
    },
    Key(KeyEvent),
    Pointer(Pointer),
    Scroll(Scroll),
    Focus(bool),
    Closed,
}

impl Outgoing {
    fn approx_bytes(&self) -> usize {
        match self {
            Outgoing::Message(data) => data.len() + 32,
            _ => 64,
        }
    }
}

fn is_input_barrier(m: &Outgoing) -> bool {
    match m {
        Outgoing::Pointer(p) => p.kind != PointerKind::Motion,
        Outgoing::Focus(_)
        | Outgoing::Key(_)
        | Outgoing::Click { .. }
        | Outgoing::Message(_)
        | Outgoing::Buffers { .. }
        | Outgoing::Resized { .. }
        | Outgoing::Closed => true,
        Outgoing::Welcome { .. }
        | Outgoing::Release { .. }
        | Outgoing::Visible(_)
        | Outgoing::Viewport(_)
        | Outgoing::Scroll(_) => false,
    }
}

struct Outbox {
    welcome: Option<Outgoing>,
    welcomed: bool,
    items: VecDeque<Outgoing>,
    queued_bytes: usize,
    pending_viewport: Option<Viewport>,
    closing: bool,
    closed: bool,
}

impl Outbox {
    fn new() -> Self {
        Self {
            welcome: None,
            welcomed: false,
            items: VecDeque::new(),
            queued_bytes: 0,
            pending_viewport: None,
            closing: false,
            closed: false,
        }
    }

    fn set_welcome(&mut self, msg: Outgoing) {
        self.welcome = Some(msg);
        self.welcomed = true;
    }

    fn push(&mut self, msg: Outgoing) -> Result<(), ()> {
        if self.closed || self.closing {
            return Err(());
        }
        if let Outgoing::Viewport(vp) = msg {
            self.pending_viewport = Some(vp);
            return Ok(());
        }
        // Yeni tampon kümesi eski bekleyen Buffers ve Release'leri geçersiz kılar.
        if matches!(msg, Outgoing::Buffers { .. }) {
            let mut removed_bytes = 0usize;
            self.items.retain(|item| {
                let drop_it = matches!(item, Outgoing::Buffers { .. } | Outgoing::Release { .. });
                if drop_it {
                    removed_bytes += item.approx_bytes();
                }
                !drop_it
            });
            self.queued_bytes = self.queued_bytes.saturating_sub(removed_bytes);
        }
        // Aynı slot için bekleyen son Release'i Buffers sınırını aşmadan güncelle.
        if let Outgoing::Release { lease } = &msg {
            for item in self.items.iter_mut().rev() {
                if matches!(item, Outgoing::Buffers { .. }) {
                    break;
                }
                if let Outgoing::Release { lease: old } = item
                    && old.slot == lease.slot
                {
                    *old = *lease;
                    return Ok(());
                }
            }
        }
        // Ardışık fare hareketlerini (`button: 0`) sıra bozmadan birleştir.
        if let Outgoing::Click { u, v, button: 0 } = msg
            && let Some(Outgoing::Click {
                u: last_u,
                v: last_v,
                button: 0,
            }) = self.items.back_mut()
        {
            *last_u = u;
            *last_v = v;
            return Ok(());
        }
        // Yavaş üretici karışık hareket/tekerlek yağmurunda bariyere kadar birleştirsin.
        match &msg {
            Outgoing::Pointer(new) if new.kind == PointerKind::Motion => {
                for item in self.items.iter_mut().rev() {
                    if is_input_barrier(item) {
                        break;
                    }
                    if let Outgoing::Pointer(old) = item
                        && old.kind == PointerKind::Motion
                    {
                        *old = *new;
                        return Ok(());
                    }
                }
            }
            Outgoing::Scroll(new) => {
                for item in self.items.iter_mut().rev() {
                    if is_input_barrier(item) {
                        break;
                    }
                    if let Outgoing::Scroll(old) = item
                        && old.mods == new.mods
                    {
                        *old = Scroll {
                            dx: old.dx + new.dx,
                            dy: old.dy + new.dy,
                            ..*new
                        };
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
        let is_close = matches!(msg, Outgoing::Closed);
        let is_buffer_ctrl = matches!(msg, Outgoing::Buffers { .. } | Outgoing::Release { .. });
        let item_cap = if is_buffer_ctrl {
            MAX_OUTBOX_ITEMS + MAX_SLOTS as usize + 1
        } else {
            MAX_OUTBOX_ITEMS
        };
        let byte_cap = if is_buffer_ctrl {
            MAX_OUTBOX_BYTES + 4096
        } else {
            MAX_OUTBOX_BYTES
        };
        let size = msg.approx_bytes();
        if self.items.len() >= item_cap || self.queued_bytes.saturating_add(size) > byte_cap {
            return Err(());
        }
        self.queued_bytes += size;
        self.items.push_back(msg);
        if is_close {
            self.closing = true;
        }
        Ok(())
    }

    fn pop_next(&mut self) -> Option<Outgoing> {
        if let Some(w) = self.welcome.take() {
            return Some(w);
        }
        if !self.welcomed {
            return None;
        }
        if let Some(item) = self.items.pop_front() {
            self.queued_bytes = self.queued_bytes.saturating_sub(item.approx_bytes());
            return Some(item);
        }
        self.pending_viewport.take().map(Outgoing::Viewport)
    }

    fn has_pending(&self) -> bool {
        self.welcome.is_some()
            || (self.welcomed && (!self.items.is_empty() || self.pending_viewport.is_some()))
    }
}

struct EventQueueState {
    controls: VecDeque<CanvasEvent>,
    pending_frames: HashMap<SurfaceRef, CpuFrame>,
    frame_order: VecDeque<SurfaceRef>,
    incoming_ctrl_counts: HashMap<SurfaceRef, usize>,
    closed_surfaces: HashMap<SurfaceRef, ()>,
}

struct EventQueue {
    state: Mutex<EventQueueState>,
    space_cv: Condvar,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl EventQueue {
    fn new(waker: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            state: Mutex::new(EventQueueState {
                controls: VecDeque::new(),
                pending_frames: HashMap::new(),
                frame_order: VecDeque::new(),
                incoming_ctrl_counts: HashMap::new(),
                closed_surfaces: HashMap::new(),
            }),
            space_cv: Condvar::new(),
            waker,
        }
    }

    fn push_control(&self, event: CanvasEvent) {
        {
            let mut st = lock_unpoison(&self.state);
            st.controls.push_back(event);
        }
        (self.waker)();
    }

    fn push_bounded_control(
        &self,
        surface: SurfaceRef,
        event: CanvasEvent,
        stop: &AtomicBool,
    ) -> bool {
        {
            let mut st = lock_unpoison(&self.state);
            while st.incoming_ctrl_counts.get(&surface).copied().unwrap_or(0)
                >= MAX_INCOMING_CONTROL_PER_SURFACE
            {
                if stop.load(Ordering::Acquire) || st.closed_surfaces.contains_key(&surface) {
                    return false;
                }
                st = wait_unpoison(&self.space_cv, st);
            }
            if stop.load(Ordering::Acquire) || st.closed_surfaces.contains_key(&surface) {
                return false;
            }
            *st.incoming_ctrl_counts.entry(surface).or_insert(0) += 1;
            st.controls.push_back(event);
        }
        (self.waker)();
        true
    }

    fn push_frame(&self, surface: SurfaceRef, mut frame: CpuFrame) {
        {
            let mut st = lock_unpoison(&self.state);
            if let Some(prev) = st.pending_frames.remove(&surface) {
                frame.damage = if prev.layout == frame.layout {
                    merge_damage(
                        prev.damage,
                        frame.damage,
                        frame.layout.width,
                        frame.layout.height,
                    )
                } else {
                    vec![PixelRect {
                        x: 0,
                        y: 0,
                        width: frame.layout.width,
                        height: frame.layout.height,
                    }]
                };
            } else {
                st.frame_order.push_back(surface);
            }
            st.pending_frames.insert(surface, frame);
        }
        (self.waker)();
    }

    fn mark_surface_closed(&self, surface: SurfaceRef) {
        let mut st = lock_unpoison(&self.state);
        st.closed_surfaces.insert(surface, ());
        self.space_cv.notify_all();
    }

    fn wake_waiters(&self) {
        self.space_cv.notify_all();
    }

    fn pop(&self) -> Option<CanvasEvent> {
        let mut st = lock_unpoison(&self.state);
        let front_is_non_terminal = matches!(
            st.controls.front(),
            Some(
                CanvasEvent::Connected(_)
                    | CanvasEvent::Message(_, _)
                    | CanvasEvent::ContentSize(_, _)
            )
        );
        if front_is_non_terminal {
            let ev = st.controls.pop_front()?;
            if let CanvasEvent::Message(surface, _) | CanvasEvent::ContentSize(surface, _) = &ev
                && let Some(cnt) = st.incoming_ctrl_counts.get_mut(surface)
            {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    st.incoming_ctrl_counts.remove(surface);
                }
                self.space_cv.notify_all();
            }
            return Some(ev);
        }
        // Terminal olay öndeyken yalnızca o surface'in son karesini verip hemen sonlandır.
        if let Some(CanvasEvent::Disconnected(s) | CanvasEvent::Failed(s, _)) = st.controls.front()
        {
            let s = *s;
            if let Some(frame) = st.pending_frames.remove(&s) {
                return Some(CanvasEvent::Frame(frame));
            }
            return st.controls.pop_front();
        }
        while let Some(surface) = st.frame_order.pop_front() {
            if let Some(frame) = st.pending_frames.remove(&surface) {
                return Some(CanvasEvent::Frame(frame));
            }
        }
        st.controls.pop_front()
    }
}

fn merge_damage(
    mut a: Vec<PixelRect>,
    b: Vec<PixelRect>,
    width: u32,
    height: u32,
) -> Vec<PixelRect> {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    a.extend(b);
    if a.len() <= MAX_MERGED_DAMAGE {
        return a;
    }
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for r in a {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.x.saturating_add(r.width).min(width));
        max_y = max_y.max(r.y.saturating_add(r.height).min(height));
    }
    if max_x <= min_x || max_y <= min_y {
        Vec::new()
    } else {
        vec![PixelRect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }]
    }
}

struct SurfaceShared {
    surface: SurfaceRef,
    socket_path: PathBuf,
    outbox: Mutex<Outbox>,
    outbox_cv: Condvar,
    stream: Mutex<Option<UnixStream>>,
    stopping: AtomicBool,
    closed_by_server: AtomicBool,
    terminated: AtomicBool,
    /// `Hello` ile bildirilen sürüm; öncesinde 0.
    version: AtomicU32,
    events: Arc<EventQueue>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl SurfaceShared {
    fn fail(&self, reason: String) {
        if self.terminated.swap(true, Ordering::AcqRel) {
            return;
        }
        self.events.mark_surface_closed(self.surface);
        self.close_transport();
        if !self.closed_by_server.load(Ordering::Acquire) {
            self.events
                .push_control(CanvasEvent::Failed(self.surface, reason));
        }
    }

    fn disconnect(&self) {
        if self.terminated.swap(true, Ordering::AcqRel) {
            return;
        }
        self.events.mark_surface_closed(self.surface);
        self.close_transport();
        if !self.closed_by_server.load(Ordering::Acquire) {
            self.events
                .push_control(CanvasEvent::Disconnected(self.surface));
        }
    }

    fn close_transport(&self) {
        let was_stopping = self.stopping.swap(true, Ordering::AcqRel);
        {
            let mut out = lock_unpoison(&self.outbox);
            out.closed = true;
            out.items.clear();
            out.queued_bytes = 0;
            out.pending_viewport = None;
            out.welcome = None;
            self.outbox_cv.notify_all();
        }
        let stream = lock_unpoison(&self.stream).take();
        if let Some(stream) = stream {
            let _ = stream.shutdown(Shutdown::Both);
        } else if !was_stopping {
            // Henüz bağlantı kurulmadıysa listener.accept() içindeki thread'i uyandır.
            let _ = UnixStream::connect(&self.socket_path);
        }
        let _ = fs::remove_file(&self.socket_path);
        self.events.wake_waiters();
    }

    fn enqueue_welcome(&self, msg: Outgoing) -> bool {
        let mut out = lock_unpoison(&self.outbox);
        if out.closed {
            return false;
        }
        out.set_welcome(msg);
        self.outbox_cv.notify_all();
        true
    }

    fn enqueue(&self, msg: Outgoing) -> Result<(), ()> {
        let mut out = lock_unpoison(&self.outbox);
        out.push(msg)?;
        self.outbox_cv.notify_all();
        Ok(())
    }

    fn wake_listener(&self) {
        self.stopping.store(true, Ordering::Release);
        let _ = UnixStream::connect(&self.socket_path);
    }

    fn join_threads(&self) {
        loop {
            let handles = {
                let mut guard = lock_unpoison(&self.threads);
                std::mem::take(&mut *guard)
            };
            if handles.is_empty() {
                break;
            }
            for h in handles {
                let _ = h.join();
            }
        }
    }
}

struct SlotState {
    region: ShmRegion,
    seq: u64,
    owned_by_producer: bool,
}

struct ConnState {
    welcomed: bool,
    layout: Option<PixelLayout>,
    slots: Vec<SlotState>,
    next_seq: u64,
}

impl ConnState {
    fn new() -> Self {
        Self {
            welcomed: false,
            layout: None,
            slots: Vec::new(),
            next_seq: 1,
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        seq
    }
}

/// Oturum tarafındaki canvas IPC sunucusu.
pub struct CanvasServer {
    runtime_dir: PathBuf,
    events: Arc<EventQueue>,
    surfaces: Mutex<HashMap<SurfaceRef, Arc<SurfaceShared>>>,
}

impl CanvasServer {
    /// `0700` izinli ve geçerli kullanıcıya ait `runtime_dir` üzerinde sunucu başlatır.
    pub fn bind(
        runtime_dir: &Path,
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, ServerError> {
        let meta = fs::metadata(runtime_dir)
            .map_err(|_| ServerError::InvalidRuntimeDir(runtime_dir.to_path_buf()))?;
        let my_uid = getuid().as_raw();
        if !meta.is_dir() || meta.uid() != my_uid || (meta.mode() & 0o777) != 0o700 {
            return Err(ServerError::InvalidRuntimeDir(runtime_dir.to_path_buf()));
        }
        Ok(Self {
            runtime_dir: runtime_dir.to_path_buf(),
            events: Arc::new(EventQueue::new(waker)),
            surfaces: Mutex::new(HashMap::new()),
        })
    }

    /// Surface için `c<id>-<generation>.sock` soketini açar ve üretici beklemeye başlar.
    pub fn open(&self, surface: SurfaceRef) -> Result<PathBuf, ServerError> {
        let socket_path = self
            .runtime_dir
            .join(format!("c{}-{}.sock", surface.id.0, surface.generation));
        let mut map = lock_unpoison(&self.surfaces);
        if map.contains_key(&surface) {
            return Err(ServerError::AlreadyOpen(surface));
        }
        match fs::remove_file(&socket_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(ServerError::Io(e)),
        }
        let listener = UnixListener::bind(&socket_path)?;
        fs::set_permissions(&socket_path, Permissions::from_mode(0o600))?;

        let shared = Arc::new(SurfaceShared {
            surface,
            socket_path: socket_path.clone(),
            outbox: Mutex::new(Outbox::new()),
            outbox_cv: Condvar::new(),
            stream: Mutex::new(None),
            stopping: AtomicBool::new(false),
            closed_by_server: AtomicBool::new(false),
            terminated: AtomicBool::new(false),
            version: AtomicU32::new(0),
            events: Arc::clone(&self.events),
            threads: Mutex::new(Vec::new()),
        });

        let listener_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name(format!(
                "nvgui-canvas-acc-{}-{}",
                surface.id.0, surface.generation
            ))
            .spawn(move || accept_loop(listener, listener_shared))?;
        lock_unpoison(&shared.threads).push(handle);
        map.insert(surface, shared);
        Ok(socket_path)
    }

    /// Üreticiye bloklamayan komut gönderir. `Viewport` birleştirilir; kuyruk taşarsa
    /// üretici bağlantısı diğerlerini etkilemeden düşürülür.
    pub fn send(&self, surface: SurfaceRef, cmd: CanvasCmd) -> Result<(), ServerError> {
        let shared = {
            let map = lock_unpoison(&self.surfaces);
            map.get(&surface).cloned()
        }
        .ok_or(ServerError::UnknownSurface(surface))?;
        if shared.terminated.load(Ordering::Acquire) {
            self.remove_surface(surface);
            return Err(ServerError::UnknownSurface(surface));
        }

        match cmd {
            CanvasCmd::Resized { size, scale } => {
                if shared.enqueue(Outgoing::Resized { size, scale }).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Visible(v) => {
                if shared.enqueue(Outgoing::Visible(v)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Message(data) => {
                if data.len() > canvas::MAX_MESSAGE_BYTES {
                    return Err(ServerError::MessageTooLarge {
                        len: data.len(),
                        max: canvas::MAX_MESSAGE_BYTES,
                    });
                }
                if shared.enqueue(Outgoing::Message(data)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Viewport(vp) => {
                if shared.enqueue(Outgoing::Viewport(vp)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Click { u, v, button } => {
                if shared.enqueue(Outgoing::Click { u, v, button }).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Key(key) => {
                if shared.enqueue(Outgoing::Key(key)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Pointer(p) => {
                if shared.enqueue(Outgoing::Pointer(p)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Scroll(s) => {
                if shared.enqueue(Outgoing::Scroll(s)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Focus(f) => {
                if shared.enqueue(Outgoing::Focus(f)).is_err() {
                    shared.fail("üretici çıkış kuyruğu taştı".into());
                    self.remove_surface(surface);
                    return Err(ServerError::QueueFull(surface));
                }
            }
            CanvasCmd::Close => {
                shared.closed_by_server.store(true, Ordering::Release);
                shared.events.mark_surface_closed(surface);
                let queued = shared.enqueue(Outgoing::Closed).is_ok();
                let connected = lock_unpoison(&shared.stream).is_some();
                if !queued || !connected {
                    shared.wake_listener();
                    shared.close_transport();
                }
                self.remove_surface(surface);
            }
        }
        Ok(())
    }

    /// Bağlı üretici işaretçi/tekerlek/odak olaylarını alan sürümde mi.
    pub fn wants_input(&self, surface: SurfaceRef) -> bool {
        lock_unpoison(&self.surfaces)
            .get(&surface)
            .is_some_and(|s| s.version.load(Ordering::Acquire) >= CANVAS_INPUT_VERSION)
    }

    /// Bekleyen bir olay varsa bloklamadan döndürür.
    pub fn try_recv(&self) -> Option<CanvasEvent> {
        self.events.pop()
    }

    fn remove_surface(&self, surface: SurfaceRef) {
        lock_unpoison(&self.surfaces).remove(&surface);
    }
}

impl Drop for CanvasServer {
    fn drop(&mut self) {
        let all: Vec<Arc<SurfaceShared>> = {
            let mut map = lock_unpoison(&self.surfaces);
            map.drain().map(|(_, s)| s).collect()
        };
        for shared in &all {
            shared.closed_by_server.store(true, Ordering::Release);
            shared.events.mark_surface_closed(shared.surface);
            shared.wake_listener();
            shared.close_transport();
        }
        for shared in all {
            shared.join_threads();
        }
    }
}

fn accept_loop(listener: UnixListener, shared: Arc<SurfaceShared>) {
    let my_uid = getuid();
    let stream = loop {
        if shared.stopping.load(Ordering::Acquire) {
            let _ = fs::remove_file(&shared.socket_path);
            return;
        }
        let (stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = fs::remove_file(&shared.socket_path);
                return;
            }
        };
        if shared.stopping.load(Ordering::Acquire) {
            let _ = fs::remove_file(&shared.socket_path);
            return;
        }
        match socket_peercred(stream.as_fd()) {
            Ok(cred) if cred.uid == my_uid => break stream,
            _ => {
                // Farklı uid'li bağlantıyı reddet ve meşru üreticiyi beklemeye devam et.
                drop(stream);
                continue;
            }
        }
    };

    // Tek üretici: kabulden sonra dinleyici ve soket yolunu kapat.
    drop(listener);
    let _ = fs::remove_file(&shared.socket_path);

    let _ = set_socket_timeout(&stream, Timeout::Send, Some(WRITE_TIMEOUT));
    let Ok(reader_stream) = stream.try_clone() else {
        shared.fail("soket kopyalanamadı".into());
        return;
    };
    let Ok(writer_stream) = stream.try_clone() else {
        shared.fail("soket kopyalanamadı".into());
        return;
    };

    {
        let mut slot = lock_unpoison(&shared.stream);
        if shared.stopping.load(Ordering::Acquire) {
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        *slot = Some(stream);
    }

    let writer_shared = Arc::clone(&shared);
    let writer_handle = thread::Builder::new()
        .name(format!(
            "nvgui-canvas-tx-{}-{}",
            shared.surface.id.0, shared.surface.generation
        ))
        .spawn(move || writer_loop(writer_stream, writer_shared));

    let reader_shared = Arc::clone(&shared);
    let reader_handle = thread::Builder::new()
        .name(format!(
            "nvgui-canvas-rx-{}-{}",
            shared.surface.id.0, shared.surface.generation
        ))
        .spawn(move || reader_loop(reader_stream, reader_shared));

    let mut threads = lock_unpoison(&shared.threads);
    match writer_handle {
        Ok(h) => threads.push(h),
        Err(_) => shared.fail("yazıcı thread başlatılamadı".into()),
    }
    match reader_handle {
        Ok(h) => threads.push(h),
        Err(_) => shared.fail("okuyucu thread başlatılamadı".into()),
    }
}

fn writer_loop(stream: UnixStream, shared: Arc<SurfaceShared>) {
    loop {
        let msg = {
            let mut out = lock_unpoison(&shared.outbox);
            while !out.closed && !out.has_pending() {
                out = wait_unpoison(&shared.outbox_cv, out);
            }
            if out.closed {
                return;
            }
            out.pop_next()
        };
        let Some(msg) = msg else {
            continue;
        };
        let is_close = matches!(msg, Outgoing::Closed);
        let send_res = send_outgoing(&stream, msg);
        if let Err(err) = send_res {
            if !shared.stopping.load(Ordering::Acquire) {
                match err {
                    WireError::Io(rustix::io::Errno::PIPE | rustix::io::Errno::CONNRESET) => {
                        shared.disconnect();
                    }
                    other => shared.fail(format!("gönderim hatası: {other}")),
                }
            }
            return;
        }
        if is_close {
            shared.close_transport();
            return;
        }
    }
}

fn send_outgoing(stream: &UnixStream, msg: Outgoing) -> Result<(), WireError> {
    match msg {
        Outgoing::Welcome { version, surface } => {
            let bytes = wire::encode_to_producer(&ToProducer::Welcome { version, surface })?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Buffers { layout, slots, fds } => {
            let bytes = wire::encode_to_producer(&ToProducer::Buffers { layout, slots })?;
            let borrowed: Vec<_> = fds.iter().map(AsFd::as_fd).collect();
            wire::send_frame(stream, &bytes, &borrowed)
        }
        Outgoing::Release { lease } => {
            let bytes = wire::encode_to_producer(&ToProducer::Release { lease })?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Resized { size, scale } => {
            let bytes = wire::encode_to_producer(&ToProducer::Resized { size, scale })?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Visible(v) => {
            let bytes = wire::encode_to_producer(&ToProducer::Visible(v))?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Message(data) => {
            let bytes = wire::encode_producer_message(&data)?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Viewport(vp) => {
            let bytes = wire::encode_to_producer(&ToProducer::Viewport(vp))?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Key(key) => {
            let bytes = wire::encode_to_producer(&ToProducer::Key(key))?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Click { u, v, button } => {
            let bytes = wire::encode_to_producer(&ToProducer::Click { u, v, button })?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Pointer(p) => {
            let bytes = wire::encode_to_producer(&ToProducer::Pointer(p))?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Scroll(s) => {
            let bytes = wire::encode_to_producer(&ToProducer::Scroll(s))?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Focus(f) => {
            let bytes = wire::encode_to_producer(&ToProducer::Focus(f))?;
            wire::send_frame(stream, &bytes, &[])
        }
        Outgoing::Closed => {
            let bytes = wire::encode_to_producer(&ToProducer::Closed)?;
            wire::send_frame(stream, &bytes, &[])
        }
    }
}

fn reader_loop(stream: UnixStream, shared: Arc<SurfaceShared>) {
    let mut state = ConnState::new();
    loop {
        if shared.stopping.load(Ordering::Acquire) {
            return;
        }
        let raw = match wire::recv_frame(&stream) {
            Ok(frame) => frame,
            Err(WireError::Eof | WireError::Io(rustix::io::Errno::CONNRESET)) => {
                shared.disconnect();
                return;
            }
            Err(err) => {
                shared.fail(format!("geçersiz çerçeve: {err}"));
                return;
            }
        };
        let payload = match wire::expect_no_fds(raw) {
            Ok(p) => p,
            Err(err) => {
                shared.fail(format!("beklenmeyen FD: {err}"));
                return;
            }
        };
        let pkt = match wire::decode_to_server(&payload) {
            Ok(p) => p,
            Err(err) => {
                shared.fail(format!("bozuk msgpack: {err}"));
                return;
            }
        };
        if let ToServer::Hello { version } = pkt
            && !state.welcomed
            && !supported_version(version)
            && let Ok(bytes) = wire::encode_to_producer(&ToProducer::Welcome {
                version: CANVAS_INPUT_VERSION,
                surface: shared.surface,
            })
        {
            // Üretici iki sürümü de söyleyebilsin; henüz yazıcı thread'i bir şey göndermedi.
            let _ = wire::send_frame(&stream, &bytes, &[]);
        }
        if let Err(reason) = handle_packet(&shared, &mut state, pkt) {
            shared.fail(reason);
            return;
        }
    }
}

fn supported_version(version: u32) -> bool {
    (PROTOCOL_VERSION..=CANVAS_INPUT_VERSION).contains(&version)
}

fn handle_packet(
    shared: &SurfaceShared,
    state: &mut ConnState,
    pkt: ToServer,
) -> Result<(), String> {
    match pkt {
        ToServer::Hello { version } => {
            if state.welcomed {
                return Err("yinelenen Hello".into());
            }
            if !supported_version(version) {
                return Err(format!(
                    "desteklenmeyen protokol sürümü: {version} (beklenen {PROTOCOL_VERSION}..={CANVAS_INPUT_VERSION}); nvgui ile SDK'yı aynı sürüme getirin"
                ));
            }
            state.welcomed = true;
            shared.version.store(version, Ordering::Release);
            if !shared.enqueue_welcome(Outgoing::Welcome {
                version,
                surface: shared.surface,
            }) {
                return Err("bağlantı kapandı".into());
            }
            shared
                .events
                .push_control(CanvasEvent::Connected(shared.surface));
            Ok(())
        }
        ToServer::Configure { layout, slots } => {
            if !state.welcomed {
                return Err("Hello öncesi Configure".into());
            }
            if slots == 0 || slots > MAX_SLOTS {
                return Err(format!("geçersiz slot sayısı: {slots} (1..={MAX_SLOTS})"));
            }
            let total_bytes =
                shm::validate_layout(&layout).map_err(|e| format!("geçersiz layout: {e}"))?;

            let mut new_slots = Vec::with_capacity(slots as usize);
            let mut fds = Vec::with_capacity(slots as usize);
            let mut initial_seqs = Vec::with_capacity(slots as usize);

            for slot_idx in 0..slots {
                let name_str = format!(
                    "nvgui-c{}-{}-s{slot_idx}",
                    shared.surface.id.0, shared.surface.generation
                );
                let name =
                    CString::new(name_str).map_err(|_| "memfd adı oluşturulamadı".to_string())?;
                let region = ShmRegion::create_readonly(&name, total_bytes)
                    .map_err(|e| format!("memfd oluşturulamadı: {e}"))?;
                let dup_fd = region
                    .as_fd()
                    .try_clone_to_owned()
                    .map_err(|e| format!("memfd kopyalanamadı: {e}"))?;
                let seq = state.alloc_seq();
                fds.push(dup_fd);
                initial_seqs.push(seq);
                new_slots.push(SlotState {
                    region,
                    seq,
                    owned_by_producer: true,
                });
            }

            // Eski tamponlar burada düşürülür ve yeni tamponlarla değiştirilir.
            state.layout = Some(layout);
            state.slots = new_slots;

            shared
                .enqueue(Outgoing::Buffers { layout, slots, fds })
                .map_err(|()| "üretici çıkış kuyruğu taştı".to_string())?;

            for (idx, seq) in initial_seqs.into_iter().enumerate() {
                shared
                    .enqueue(Outgoing::Release {
                        lease: Lease {
                            owner: shared.surface,
                            slot: idx as u32,
                            seq,
                        },
                    })
                    .map_err(|()| "üretici çıkış kuyruğu taştı".to_string())?;
            }
            Ok(())
        }
        ToServer::Present { lease, damage } => {
            if !state.welcomed {
                return Err("Hello öncesi Present".into());
            }
            let Some(layout) = state.layout else {
                return Err("Configure öncesi Present".into());
            };
            if lease.owner != shared.surface {
                return Err(format!(
                    "lease sahibi/generation uyuşmazlığı: {:?} != {:?}",
                    lease.owner, shared.surface
                ));
            }
            let slot_idx = lease.slot as usize;
            let Some(slot) = state.slots.get_mut(slot_idx) else {
                return Err(format!(
                    "slot aralık dışında: {} (toplam {})",
                    lease.slot,
                    state.slots.len()
                ));
            };
            if lease.seq != slot.seq {
                return Err(format!(
                    "eski veya çift present lease seq: gelen {}, beklenen {}",
                    lease.seq, slot.seq
                ));
            }
            if !slot.owned_by_producer {
                return Err(format!("çift present reddedildi: slot {}", lease.slot));
            }
            validate_damage(&damage, layout.width, layout.height)?;

            slot.owned_by_producer = false;
            let pixels = slot.region.copy_to_arc();

            // Kopyadan hemen sonra yeni seq ile slotu üreticiye iade et.
            let next_seq = state.next_seq;
            state.next_seq = state.next_seq.wrapping_add(1).max(1);
            slot.seq = next_seq;
            slot.owned_by_producer = true;

            shared
                .enqueue(Outgoing::Release {
                    lease: Lease {
                        owner: shared.surface,
                        slot: lease.slot,
                        seq: next_seq,
                    },
                })
                .map_err(|()| "üretici çıkış kuyruğu taştı".to_string())?;

            let frame = CpuFrame {
                key: ImageKey {
                    owner: shared.surface,
                    part: PartId(0),
                },
                seq: lease.seq,
                layout,
                pixels,
                damage,
            };
            shared.events.push_frame(shared.surface, frame);
            Ok(())
        }
        ToServer::Message(bytes) => {
            if !state.welcomed {
                return Err("Hello öncesi Message".into());
            }
            let _ = shared.events.push_bounded_control(
                shared.surface,
                CanvasEvent::Message(shared.surface, bytes),
                &shared.stopping,
            );
            Ok(())
        }
        ToServer::ContentSize(size) => {
            if !state.welcomed {
                return Err("Hello öncesi ContentSize".into());
            }
            let _ = shared.events.push_bounded_control(
                shared.surface,
                CanvasEvent::ContentSize(shared.surface, size),
                &shared.stopping,
            );
            Ok(())
        }
    }
}

fn validate_damage(damage: &[PixelRect], width: u32, height: u32) -> Result<(), String> {
    for r in damage {
        let end_x =
            r.x.checked_add(r.width)
                .ok_or_else(|| "damage x taşması".to_string())?;
        let end_y =
            r.y.checked_add(r.height)
                .ok_or_else(|| "damage y taşması".to_string())?;
        if end_x > width || end_y > height {
            return Err(format!(
                "damage tampon dışında: ({}, {}, {}x{}) > {}x{}",
                r.x, r.y, r.width, r.height, width, height
            ));
        }
    }
    Ok(())
}

fn lock_unpoison<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait_unpoison<'a, T>(
    cv: &Condvar,
    guard: std::sync::MutexGuard<'a, T>,
) -> std::sync::MutexGuard<'a, T> {
    cv.wait(guard).unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{CanvasClient, ClientError, Event};
    use nvgui_core::{
        frame::{AlphaMode, PixelFormat},
        id::SurfaceId,
    };
    use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    static NEXT_DIR_ID: AtomicUsize = AtomicUsize::new(0);

    struct TempRuntimeDir(PathBuf);

    impl TempRuntimeDir {
        fn new(mode: u32) -> Self {
            let n = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("nvgui-ipc-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            Self(path)
        }
    }

    impl Drop for TempRuntimeDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sref(id: u64, generation: u64) -> SurfaceRef {
        SurfaceRef {
            id: SurfaceId(id),
            generation,
        }
    }

    fn wait_event(server: &CanvasServer, timeout: Duration) -> CanvasEvent {
        let dl = Instant::now() + timeout;
        loop {
            if let Some(ev) = server.try_recv() {
                return ev;
            }
            assert!(Instant::now() < dl, "zaman aşımı: CanvasEvent gelmedi");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_failed(server: &CanvasServer, target: SurfaceRef, timeout: Duration) -> String {
        let dl = Instant::now() + timeout;
        loop {
            if let Some(ev) = server.try_recv() {
                match ev {
                    CanvasEvent::Failed(s, reason) if s == target => return reason,
                    CanvasEvent::Connected(s) if s == target => continue,
                    CanvasEvent::Frame(f) if f.key.owner == target => continue,
                    other => panic!("beklenmeyen olay: {other:?}"),
                }
            }
            assert!(Instant::now() < dl, "zaman aşımı: Failed gelmedi");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn fd_count() -> usize {
        fs::read_dir("/proc/self/fd").expect("proc fd").count()
    }

    fn run_self_isolated(test_name: &str, timeout: Duration) -> bool {
        const ENV_KEY: &str = "NVGUI_IPC_ISOLATED_FD_TEST";
        if std::env::var_os(ENV_KEY).as_deref() == Some(std::ffi::OsStr::new(test_name)) {
            return false;
        }
        let dir = TempRuntimeDir::new(0o700);
        let out_path = dir.0.join("child.log");
        let stdout_file = fs::File::create(&out_path).unwrap();
        let stderr_file = stdout_file.try_clone().unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args(["--exact", test_name, "--nocapture"])
            .env(ENV_KEY, test_name)
            .stdout(stdout_file)
            .stderr(stderr_file)
            .spawn()
            .unwrap();
        let dl = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= dl {
                let _ = child.kill();
                let _ = child.wait();
                let log = fs::read_to_string(&out_path).unwrap_or_default();
                panic!("izole test zaman aşımına uğradı: {test_name}\n{log}");
            }
            thread::sleep(Duration::from_millis(5));
        };
        let log = fs::read_to_string(&out_path).unwrap_or_default();
        assert!(
            status.success() && log.contains("1 passed"),
            "izole test başarısız ({status}): {test_name}\n{log}"
        );
        true
    }

    fn assert_peer_closed(rx: &UnixStream, label: &str) {
        use std::io::Read;
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = [0u8; 1];
        loop {
            match (&*rx).read(&mut buf) {
                Ok(0) => return,
                Ok(n) => panic!("{label}: beklenmeyen {n} bayt"),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => panic!("{label}: FD kapatılmadı (EOF gelmedi): {e}"),
            }
        }
    }

    #[test]
    fn rejects_insecure_runtime_dir() {
        let dir = TempRuntimeDir::new(0o755);
        assert!(matches!(
            CanvasServer::bind(&dir.0, Arc::new(|| {})),
            Err(ServerError::InvalidRuntimeDir(_))
        ));
    }

    #[test]
    fn end_to_end_pixel_equality_and_content_size() {
        let dir = TempRuntimeDir::new(0o700);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let server = CanvasServer::bind(
            &dir.0,
            Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
        let surf = sref(1, 1);
        let sock = server.open(surf).unwrap();
        assert!(sock.ends_with("c1-1.sock"));

        let expected: Vec<u8> = (0..(32 * 24 * 4)).map(|i| (i * 13 % 256) as u8).collect();
        let expected_tx = expected.clone();

        let client_thread = thread::spawn(move || {
            let mut client = CanvasClient::connect(&sock).unwrap();
            assert_eq!(client.surface(), surf);
            client
                .configure(32, 24, PixelFormat::Rgba8, AlphaMode::Opaque, 2)
                .unwrap();
            client
                .content_size(Size {
                    width: 640,
                    height: 480,
                })
                .unwrap();
            let mut frame = client
                .acquire(Some(Duration::from_secs(2)))
                .unwrap()
                .unwrap();
            assert_eq!(frame.stride(), 32 * 4);
            frame.pixels_mut().copy_from_slice(&expected_tx);
            frame
                .present(vec![PixelRect {
                    x: 0,
                    y: 0,
                    width: 32,
                    height: 24,
                }])
                .unwrap();
            match client
                .poll_event(Some(Duration::from_secs(2)))
                .unwrap()
                .unwrap()
            {
                Event::Closed => {}
                other => panic!("beklenmeyen istemci olayı: {other:?}"),
            }
        });

        assert!(matches!(
            wait_event(&server, Duration::from_secs(2)),
            CanvasEvent::Connected(s) if s == surf
        ));
        let mut got_size = false;
        let mut got_frame = false;
        while !(got_size && got_frame) {
            match wait_event(&server, Duration::from_secs(2)) {
                CanvasEvent::ContentSize(s, sz) => {
                    assert_eq!(s, surf);
                    assert_eq!(
                        sz,
                        Size {
                            width: 640,
                            height: 480
                        }
                    );
                    got_size = true;
                }
                CanvasEvent::Frame(f) => {
                    assert_eq!(
                        f.key,
                        ImageKey {
                            owner: surf,
                            part: PartId(0)
                        }
                    );
                    assert_eq!(f.layout.width, 32);
                    assert_eq!(f.layout.height, 24);
                    assert_eq!(f.pixels.as_ref(), expected.as_slice());
                    got_frame = true;
                }
                other => panic!("beklenmeyen sunucu olayı: {other:?}"),
            }
        }
        assert!(wakes.load(Ordering::Relaxed) >= 3);
        server.send(surf, CanvasCmd::Close).unwrap();
        client_thread.join().unwrap();
    }

    #[test]
    fn thousand_fast_frames_keep_fds_and_pending_bounded() {
        // Paralel testlerden etkilenmemek için FD sayımını izole alt süreçte koş.
        if run_self_isolated(
            "server::tests::thousand_fast_frames_keep_fds_and_pending_bounded",
            Duration::from_secs(30),
        ) {
            return;
        }
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let surf = sref(2, 1);
        let sock = server.open(surf).unwrap();

        let client_thread = thread::spawn(move || {
            let mut client = CanvasClient::connect(&sock).unwrap();
            client
                .configure(64, 64, PixelFormat::Rgba8, AlphaMode::Opaque, 2)
                .unwrap();
            let fds_before = fd_count();
            for i in 0..1000u32 {
                let mut frame = client
                    .acquire(Some(Duration::from_secs(5)))
                    .unwrap()
                    .unwrap();
                let b = (i % 251) as u8;
                frame.pixels_mut()[..4].copy_from_slice(&[b, 1, 2, 255]);
                frame
                    .present(vec![PixelRect {
                        x: i % 64,
                        y: 0,
                        width: 1,
                        height: 1,
                    }])
                    .unwrap();
            }
            let fds_after = fd_count();
            assert!(
                fds_after <= fds_before,
                "FD sızıntısı: before={fds_before}, after={fds_after}"
            );
        });

        let mut last_seq = 0u64;
        let mut saw_disconnect = false;
        let mut seen_frames = 0usize;
        let dl = Instant::now() + Duration::from_secs(15);
        while !saw_disconnect {
            if let Some(ev) = server.try_recv() {
                match ev {
                    CanvasEvent::Connected(_) => {}
                    CanvasEvent::Frame(f) => {
                        assert!(f.seq > last_seq);
                        last_seq = f.seq;
                        seen_frames += 1;
                    }
                    CanvasEvent::Disconnected(s) if s == surf => saw_disconnect = true,
                    other => panic!("beklenmeyen olay: {other:?}"),
                }
            } else {
                assert!(Instant::now() < dl, "1000 kare testi zaman aşımı");
                thread::sleep(Duration::from_micros(200));
            }
        }
        client_thread.join().unwrap();
        assert!((1..=1000).contains(&seen_frames));
        // Tek bekleyen kare birleştirme kontrolü: 1000 kare sonrası fazladan bekleyen yok.
        assert!(server.try_recv().is_none());
    }

    #[test]
    fn client_rejects_unsealed_fd() {
        let dir = TempRuntimeDir::new(0o700);
        let sock = dir.0.join("fake.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let surf = sref(3, 1);

        let srv = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = wire::recv_frame(&stream).unwrap(); // Hello
            let welcome = wire::encode_to_producer(&ToProducer::Welcome {
                version: PROTOCOL_VERSION,
                surface: surf,
            })
            .unwrap();
            wire::send_frame(&stream, &welcome, &[]).unwrap();

            let _ = wire::recv_frame(&stream).unwrap(); // Configure
            let unsealed = memfd_create(c"unsealed", MemfdFlags::CLOEXEC).unwrap();
            ftruncate(&unsealed, 16 * 16 * 4).unwrap();
            let buffers = wire::encode_to_producer(&ToProducer::Buffers {
                layout: PixelLayout {
                    width: 16,
                    height: 16,
                    stride: 64,
                    format: PixelFormat::Rgba8,
                    alpha: AlphaMode::Opaque,
                },
                slots: 1,
            })
            .unwrap();
            wire::send_frame(&stream, &buffers, &[unsealed.as_fd()]).unwrap();
        });

        let mut client = CanvasClient::connect(&sock).unwrap();
        let err = client
            .configure(16, 16, PixelFormat::Rgba8, AlphaMode::Opaque, 1)
            .unwrap_err();
        assert!(matches!(
            err,
            ClientError::Shm(shm::ShmError::MissingSeals { .. })
        ));
        srv.join().unwrap();
    }

    #[test]
    fn double_present_old_generation_bad_stride_and_damage_fail() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();

        // 1) Çift present.
        let s1 = sref(10, 2);
        let p1 = server.open(s1).unwrap();
        let c1 = UnixStream::connect(&p1).unwrap();
        let hello = wire::encode_to_server(&ToServer::Hello {
            version: PROTOCOL_VERSION,
        })
        .unwrap();
        wire::send_frame(&c1, &hello, &[]).unwrap();
        let _ = wire::recv_frame(&c1).unwrap(); // Welcome
        let cfg = wire::encode_to_server(&ToServer::Configure {
            layout: PixelLayout {
                width: 8,
                height: 8,
                stride: 32,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            slots: 1,
        })
        .unwrap();
        wire::send_frame(&c1, &cfg, &[]).unwrap();
        let _ = wire::recv_frame(&c1).unwrap(); // Buffers
        let rel = wire::recv_frame(&c1).unwrap();
        let lease = match wire::decode_to_producer(&rel.payload).unwrap() {
            ToProducer::Release { lease } => lease,
            other => panic!("beklenen Release, gelen {other:?}"),
        };
        let pres = wire::encode_to_server(&ToServer::Present {
            lease,
            damage: vec![PixelRect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }],
        })
        .unwrap();
        // Aynı seq ile arka arkaya iki Present.
        wire::send_frame(&c1, &pres, &[]).unwrap();
        wire::send_frame(&c1, &pres, &[]).unwrap();
        let _ = wait_failed(&server, s1, Duration::from_secs(2));

        // 2) Eski generation.
        let s2 = sref(11, 5);
        let p2 = server.open(s2).unwrap();
        let c2 = UnixStream::connect(&p2).unwrap();
        wire::send_frame(&c2, &hello, &[]).unwrap();
        let _ = wire::recv_frame(&c2).unwrap();
        wire::send_frame(&c2, &cfg, &[]).unwrap();
        let _ = wire::recv_frame(&c2).unwrap();
        let _ = wire::recv_frame(&c2).unwrap();
        let stale = wire::encode_to_server(&ToServer::Present {
            lease: Lease {
                owner: sref(11, 4),
                slot: 0,
                seq: 1,
            },
            damage: vec![],
        })
        .unwrap();
        wire::send_frame(&c2, &stale, &[]).unwrap();
        assert!(wait_failed(&server, s2, Duration::from_secs(2)).contains("generation"));

        // 3) Hatalı stride.
        let s3 = sref(12, 1);
        let p3 = server.open(s3).unwrap();
        let c3 = UnixStream::connect(&p3).unwrap();
        wire::send_frame(&c3, &hello, &[]).unwrap();
        let _ = wire::recv_frame(&c3).unwrap();
        let bad_cfg = wire::encode_to_server(&ToServer::Configure {
            layout: PixelLayout {
                width: 8,
                height: 8,
                stride: 31,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            slots: 1,
        })
        .unwrap();
        wire::send_frame(&c3, &bad_cfg, &[]).unwrap();
        assert!(wait_failed(&server, s3, Duration::from_secs(2)).contains("layout"));

        // 4) Tampon dışı damage.
        let s4 = sref(13, 1);
        let p4 = server.open(s4).unwrap();
        let c4 = UnixStream::connect(&p4).unwrap();
        wire::send_frame(&c4, &hello, &[]).unwrap();
        let _ = wire::recv_frame(&c4).unwrap();
        wire::send_frame(&c4, &cfg, &[]).unwrap();
        let _ = wire::recv_frame(&c4).unwrap();
        let rel4 = wire::recv_frame(&c4).unwrap();
        let lease4 = match wire::decode_to_producer(&rel4.payload).unwrap() {
            ToProducer::Release { lease } => lease,
            other => panic!("beklenen Release, gelen {other:?}"),
        };
        let bad_dmg = wire::encode_to_server(&ToServer::Present {
            lease: lease4,
            damage: vec![PixelRect {
                x: 4,
                y: 0,
                width: 5,
                height: 8,
            }],
        })
        .unwrap();
        wire::send_frame(&c4, &bad_dmg, &[]).unwrap();
        assert!(wait_failed(&server, s4, Duration::from_secs(2)).contains("damage"));
    }

    #[test]
    fn large_10mb_message_both_directions() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let surf = sref(20, 1);
        let sock = server.open(surf).unwrap();

        let len = 10 * 1024 * 1024;
        let to_srv: Vec<u8> = (0..len).map(|i| (i * 7 % 253) as u8).collect();
        let to_cli: Vec<u8> = (0..len).map(|i| (i * 11 % 251) as u8).collect();
        let to_srv_tx = to_srv.clone();
        let to_cli_exp = to_cli.clone();

        let client_thread = thread::spawn(move || {
            let mut client = CanvasClient::connect(&sock).unwrap();
            client.send_message(&to_srv_tx).unwrap();
            match client
                .poll_event(Some(Duration::from_secs(10)))
                .unwrap()
                .unwrap()
            {
                Event::Message(got) => assert_eq!(got, to_cli_exp),
                other => panic!("beklenmeyen olay: {other:?}"),
            }
        });

        assert!(matches!(
            wait_event(&server, Duration::from_secs(2)),
            CanvasEvent::Connected(s) if s == surf
        ));
        server.send(surf, CanvasCmd::Message(to_cli)).unwrap();
        match wait_event(&server, Duration::from_secs(10)) {
            CanvasEvent::Message(s, got) => {
                assert_eq!(s, surf);
                assert_eq!(got, to_srv);
            }
            other => panic!("beklenmeyen olay: {other:?}"),
        }
        client_thread.join().unwrap();
    }

    #[test]
    fn producer_crash_and_corrupted_frame() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();

        // Ani kopma -> Disconnected.
        let s1 = sref(30, 1);
        let p1 = server.open(s1).unwrap();
        let client = CanvasClient::connect(&p1).unwrap();
        assert!(matches!(
            wait_event(&server, Duration::from_secs(2)),
            CanvasEvent::Connected(s) if s == s1
        ));
        drop(client);
        assert!(matches!(
            wait_event(&server, Duration::from_secs(2)),
            CanvasEvent::Disconnected(s) if s == s1
        ));

        // Bozuk msgpack -> Failed (panik yok).
        let s2 = sref(31, 1);
        let p2 = server.open(s2).unwrap();
        let c2 = UnixStream::connect(&p2).unwrap();
        wire::send_frame(&c2, &[0xC1, 0xFF, 0xEE], &[]).unwrap();
        let _ = wait_failed(&server, s2, Duration::from_secs(2));

        // Hatalı Hello sürümü -> Failed.
        let s3 = sref(32, 1);
        let p3 = server.open(s3).unwrap();
        let c3 = UnixStream::connect(&p3).unwrap();
        let bad_hello = wire::encode_to_server(&ToServer::Hello { version: 99 }).unwrap();
        wire::send_frame(&c3, &bad_hello, &[]).unwrap();
        assert!(wait_failed(&server, s3, Duration::from_secs(2)).contains("sürüm"));

        // Beklenmeyen FD -> Failed ve FD kapatılır.
        let s4 = sref(33, 1);
        let p4 = server.open(s4).unwrap();
        let c4 = UnixStream::connect(&p4).unwrap();
        let good_hello = wire::encode_to_server(&ToServer::Hello {
            version: PROTOCOL_VERSION,
        })
        .unwrap();
        let (extra_tx, extra_rx) = UnixStream::pair().unwrap();
        wire::send_frame(&c4, &good_hello, &[extra_tx.as_fd()]).unwrap();
        drop(extra_tx);
        assert!(wait_failed(&server, s4, Duration::from_secs(2)).contains("FD"));
        assert_peer_closed(&extra_rx, "unexpected-fd");

        // MAX_FRAME_BYTES üstü çerçeve -> Failed.
        let s5 = sref(34, 1);
        let p5 = server.open(s5).unwrap();
        let mut c5 = UnixStream::connect(&p5).unwrap();
        use std::io::Write;
        c5.write_all(&((wire::MAX_FRAME_BYTES + 1) as u32).to_le_bytes())
            .unwrap();
        assert!(wait_failed(&server, s5, Duration::from_secs(2)).contains("büyük"));
    }

    #[test]
    fn frame_damage_coalesces_when_server_drains_late() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let surf = sref(45, 1);
        let sock = server.open(surf).unwrap();

        let mut client = CanvasClient::connect(&sock).unwrap();
        client
            .configure(32, 32, PixelFormat::Rgba8, AlphaMode::Opaque, 2)
            .unwrap();
        assert!(matches!(
            wait_event(&server, Duration::from_secs(2)),
            CanvasEvent::Connected(s) if s == surf
        ));

        for rect in [
            PixelRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            PixelRect {
                x: 20,
                y: 20,
                width: 5,
                height: 5,
            },
        ] {
            let mut f = client
                .acquire(Some(Duration::from_secs(2)))
                .unwrap()
                .unwrap();
            f.pixels_mut()[..4].copy_from_slice(&[rect.x as u8, 0, 0, 255]);
            f.present(vec![rect]).unwrap();
        }
        // İki karenin de işlenip tek bekleyen karede birleşmesini bekle.
        let dl = Instant::now() + Duration::from_secs(2);
        let f = client
            .acquire(Some(Duration::from_secs(2)))
            .unwrap()
            .unwrap();
        drop(f);
        thread::sleep(Duration::from_millis(20));
        assert!(Instant::now() < dl);

        let ev = wait_event(&server, Duration::from_secs(2));
        match ev {
            CanvasEvent::Frame(frame) => {
                assert_eq!(&frame.pixels[..4], &[20, 0, 0, 255]);
                assert_eq!(frame.damage.len(), 2);
            }
            other => panic!("beklenmeyen olay: {other:?}"),
        }
        assert!(server.try_recv().is_none());
    }

    #[test]
    fn viewport_coalescing_and_acquire_queues_events() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let surf = sref(40, 1);
        let sock = server.open(surf).unwrap();

        let mut client = CanvasClient::connect(&sock).unwrap();
        client
            .configure(8, 8, PixelFormat::Rgba8, AlphaMode::Opaque, 1)
            .unwrap();
        assert!(matches!(
            wait_event(&server, Duration::from_secs(2)),
            CanvasEvent::Connected(s) if s == surf
        ));

        // Sunucu acquire öncesi olaylar ve çok sayıda Viewport göndersin.
        server
            .send(
                surf,
                CanvasCmd::Resized {
                    size: Size {
                        width: 100,
                        height: 50,
                    },
                    scale: 2.0,
                },
            )
            .unwrap();
        server.send(surf, CanvasCmd::Visible(true)).unwrap();
        server
            .send(
                surf,
                CanvasCmd::Click {
                    u: 0.5,
                    v: 0.5,
                    button: 1,
                },
            )
            .unwrap();
        for i in 0..40u32 {
            server
                .send(
                    surf,
                    CanvasCmd::Viewport(Viewport {
                        scroll_x: i as f32,
                        scroll_y: 0.0,
                        zoom: 1.0,
                        size: Size {
                            width: 100,
                            height: 50,
                        },
                    }),
                )
                .unwrap();
        }

        // İlk acquire tüm ara olayları kaybetmeden kuyruklamalı.
        let frame = client
            .acquire(Some(Duration::from_secs(2)))
            .unwrap()
            .unwrap();
        frame.present(vec![]).unwrap();

        let mut saw_resized = false;
        let mut saw_visible = false;
        let mut saw_click = false;
        let mut last_vp_x = None;
        let dl = Instant::now() + Duration::from_secs(2);
        while Instant::now() < dl {
            match client.poll_event(Some(Duration::from_millis(100))).unwrap() {
                Some(Event::Resized { size, scale }) => {
                    assert_eq!(
                        size,
                        Size {
                            width: 100,
                            height: 50
                        }
                    );
                    assert_eq!(scale, 2.0);
                    saw_resized = true;
                }
                Some(Event::Visible(true)) => saw_visible = true,
                Some(Event::Click { button: 1, .. }) => saw_click = true,
                Some(Event::Viewport(vp)) => last_vp_x = Some(vp.scroll_x),
                Some(other) => panic!("beklenmeyen olay: {other:?}"),
                None => {
                    if saw_resized && saw_visible && saw_click && last_vp_x == Some(39.0) {
                        break;
                    }
                }
            }
        }
        assert!(saw_resized && saw_visible && saw_click);
        assert_eq!(last_vp_x, Some(39.0));
    }

    #[test]
    fn slow_producer_does_not_block_other_surface() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let slow = sref(50, 1);
        let fast = sref(51, 1);
        let slow_sock = server.open(slow).unwrap();
        let fast_sock = server.open(fast).unwrap();

        // Yavaş üretici bağlanır ama hiç okumaz.
        let _slow_stream = CanvasClient::connect(&slow_sock).unwrap();
        let mut fast_client = CanvasClient::connect(&fast_sock).unwrap();
        fast_client
            .configure(8, 8, PixelFormat::Rgba8, AlphaMode::Opaque, 1)
            .unwrap();

        // Soket tamponunu aşacak büyük mesajlarla çıkış kuyruğunu deterministik taşır;
        // send bloklamamalı.
        let chunk = vec![0u8; 1024 * 1024];
        let start = Instant::now();
        let mut overflowed = false;
        for _ in 0..128 {
            if matches!(
                server.send(slow, CanvasCmd::Message(chunk.clone())),
                Err(ServerError::QueueFull(s) | ServerError::UnknownSurface(s)) if s == slow
            ) {
                overflowed = true;
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "yavaş üreticiye send blokladı"
            );
        }
        assert!(overflowed, "yavaş üretici kuyruğu taşmalı");
        assert!(start.elapsed() < Duration::from_secs(2));

        // Sağlıklı surface kesintisiz çalışmalı.
        let mut frame = fast_client
            .acquire(Some(Duration::from_secs(2)))
            .unwrap()
            .unwrap();
        frame.pixels_mut()[..4].copy_from_slice(&[9, 8, 7, 255]);
        frame
            .present(vec![PixelRect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }])
            .unwrap();

        let mut fast_ok = false;
        let mut slow_failed = false;
        let dl = Instant::now() + Duration::from_secs(2);
        while !(fast_ok && slow_failed) && Instant::now() < dl {
            if let Some(ev) = server.try_recv() {
                match ev {
                    CanvasEvent::Frame(f) if f.key.owner == fast => {
                        assert_eq!(&f.pixels[..4], &[9, 8, 7, 255]);
                        fast_ok = true;
                    }
                    CanvasEvent::Failed(s, _) if s == slow => slow_failed = true,
                    _ => {}
                }
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(fast_ok && slow_failed);
    }

    #[test]
    fn reconfigure_invalidates_old_lease() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let surf = sref(60, 1);
        let sock = server.open(surf).unwrap();
        let c = UnixStream::connect(&sock).unwrap();

        let hello = wire::encode_to_server(&ToServer::Hello {
            version: PROTOCOL_VERSION,
        })
        .unwrap();
        wire::send_frame(&c, &hello, &[]).unwrap();
        let _ = wire::recv_frame(&c).unwrap(); // Welcome

        let cfg1 = wire::encode_to_server(&ToServer::Configure {
            layout: PixelLayout {
                width: 8,
                height: 8,
                stride: 32,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            slots: 1,
        })
        .unwrap();
        wire::send_frame(&c, &cfg1, &[]).unwrap();
        let _ = wire::recv_frame(&c).unwrap(); // Buffers 1
        let rel1 = wire::recv_frame(&c).unwrap();
        let old_lease = match wire::decode_to_producer(&rel1.payload).unwrap() {
            ToProducer::Release { lease } => lease,
            other => panic!("beklenen Release, gelen {other:?}"),
        };

        let cfg2 = wire::encode_to_server(&ToServer::Configure {
            layout: PixelLayout {
                width: 16,
                height: 16,
                stride: 64,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            slots: 1,
        })
        .unwrap();
        wire::send_frame(&c, &cfg2, &[]).unwrap();
        let _ = wire::recv_frame(&c).unwrap(); // Buffers 2
        let _ = wire::recv_frame(&c).unwrap(); // Release 2

        let stale = wire::encode_to_server(&ToServer::Present {
            lease: old_lease,
            damage: vec![],
        })
        .unwrap();
        wire::send_frame(&c, &stale, &[]).unwrap();
        assert!(wait_failed(&server, surf, Duration::from_secs(2)).contains("seq"));
    }

    fn raw_hello(path: &Path, version: u32) -> (UnixStream, ToProducer) {
        let stream = UnixStream::connect(path).unwrap();
        let hello = wire::encode_to_server(&ToServer::Hello { version }).unwrap();
        wire::send_frame(&stream, &hello, &[]).unwrap();
        let reply = wire::recv_frame(&stream).unwrap();
        let msg = wire::decode_to_producer(&reply.payload).unwrap();
        (stream, msg)
    }

    #[test]
    fn input_version_is_opt_in_and_unsupported_version_is_named() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();

        // Akışlar açık kalmalı; yoksa `Disconnected` olayları araya girer.
        let mut open_streams = Vec::new();
        for (id, version, wants) in [
            (1, PROTOCOL_VERSION, false),
            (2, CANVAS_INPUT_VERSION, true),
        ] {
            let surface = sref(id, 1);
            let path = server.open(surface).unwrap();
            let (stream, msg) = raw_hello(&path, version);
            open_streams.push(stream);
            assert!(matches!(msg, ToProducer::Welcome { version: v, .. } if v == version));
            wait_event(&server, Duration::from_secs(2));
            assert_eq!(server.wants_input(surface), wants);
        }

        let surface = sref(3, 1);
        let path = server.open(surface).unwrap();
        let (stream, msg) = raw_hello(&path, 9);
        assert!(
            matches!(msg, ToProducer::Welcome { version, .. } if version == CANVAS_INPUT_VERSION)
        );
        let reason = wait_failed(&server, surface, Duration::from_secs(2));
        assert!(reason.contains('9'), "{reason}");
        assert_peer_closed(&stream, "sürüm");
    }

    #[test]
    fn pointer_motion_and_scroll_coalesce_but_buttons_do_not() {
        let pointer = |kind, x| {
            Outgoing::Pointer(Pointer {
                kind,
                x,
                y: 0.0,
                button: 0,
                mods: Default::default(),
            })
        };
        let scroll = |dy| {
            Outgoing::Scroll(Scroll {
                x: 0.0,
                y: 0.0,
                dx: 0.0,
                dy,
                mods: Default::default(),
            })
        };
        let mut out = Outbox::new();
        for i in 0..10_000 {
            out.push(pointer(PointerKind::Motion, i as f32)).unwrap();
        }
        out.push(pointer(PointerKind::Press, 1.0)).unwrap();
        out.push(pointer(PointerKind::Motion, 2.0)).unwrap();
        for _ in 0..1000 {
            out.push(scroll(2.0)).unwrap();
        }
        assert_eq!(out.items.len(), 4);
        assert!(matches!(&out.items[0], Outgoing::Pointer(p) if p.x == 9999.0));
        assert!(matches!(&out.items[3], Outgoing::Scroll(s) if s.dy == 2000.0));
    }

    #[test]
    fn outbox_coalesces_consecutive_motion_clicks() {
        let mut outbox = Outbox::new();
        outbox.set_welcome(Outgoing::Welcome {
            version: PROTOCOL_VERSION,
            surface: sref(70, 1),
        });
        let _ = outbox.pop_next();

        for i in 0..320u32 {
            outbox
                .push(Outgoing::Click {
                    u: i as f32,
                    v: (i * 2) as f32,
                    button: 0,
                })
                .unwrap();
        }
        assert_eq!(outbox.items.len(), 1);
        assert_eq!(outbox.queued_bytes, 64);
        match outbox.pop_next() {
            Some(Outgoing::Click { u, v, button }) => {
                assert_eq!(button, 0);
                assert_eq!(u, 319.0);
                assert_eq!(v, 638.0);
            }
            _ => panic!("beklenen birleşmiş hareket tıklaması"),
        }
        assert!(outbox.pop_next().is_none());
        assert_eq!(outbox.queued_bytes, 0);
    }

    #[test]
    fn outbox_preserves_nonzero_clicks_and_order() {
        let mut outbox = Outbox::new();
        outbox.set_welcome(Outgoing::Welcome {
            version: PROTOCOL_VERSION,
            surface: sref(71, 1),
        });
        let _ = outbox.pop_next();

        for msg in [
            Outgoing::Click {
                u: 0.1,
                v: 0.2,
                button: 0,
            },
            Outgoing::Click {
                u: 0.3,
                v: 0.4,
                button: 0,
            },
            Outgoing::Click {
                u: 0.5,
                v: 0.6,
                button: 1,
            },
            Outgoing::Click {
                u: 0.7,
                v: 0.8,
                button: 1,
            },
            Outgoing::Click {
                u: 0.9,
                v: 1.0,
                button: 0,
            },
            Outgoing::Message(vec![42]),
            Outgoing::Click {
                u: 1.1,
                v: 1.2,
                button: 0,
            },
            Outgoing::Click {
                u: 1.3,
                v: 1.4,
                button: 2,
            },
        ] {
            outbox.push(msg).unwrap();
        }

        let mut got = Vec::new();
        while let Some(msg) = outbox.pop_next() {
            match msg {
                Outgoing::Click { u, v, button } => got.push((u, v, button)),
                Outgoing::Message(data) => {
                    assert_eq!(data, vec![42]);
                    got.push((-1.0, -1.0, u32::MAX));
                }
                _ => panic!("beklenmeyen giden mesaj"),
            }
        }
        assert_eq!(
            got,
            vec![
                (0.3, 0.4, 0),
                (0.5, 0.6, 1),
                (0.7, 0.8, 1),
                (0.9, 1.0, 0),
                (-1.0, -1.0, u32::MAX),
                (1.1, 1.2, 0),
                (1.3, 1.4, 2),
            ]
        );
        assert_eq!(outbox.queued_bytes, 0);
    }

    #[test]
    fn outbox_overflow_before_connect_stops_accept_loop_and_removes_socket() {
        let dir = TempRuntimeDir::new(0o700);
        let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
        let surf = sref(80, 1);
        let sock = server.open(surf).unwrap();
        assert!(sock.exists());
        let weak = Arc::downgrade(lock_unpoison(&server.surfaces).get(&surf).unwrap());

        let mut overflowed = false;
        for i in 0..=MAX_OUTBOX_ITEMS {
            match server.send(surf, CanvasCmd::Visible(i % 2 == 0)) {
                Ok(()) => {}
                Err(ServerError::QueueFull(s)) => {
                    assert_eq!(s, surf);
                    assert_eq!(i, MAX_OUTBOX_ITEMS);
                    overflowed = true;
                    break;
                }
                Err(other) => panic!("beklenmeyen hata: {other:?}"),
            }
        }
        assert!(overflowed, "bağlantı öncesi kuyruk taşmalı");
        assert!(!sock.exists(), "soket dosyası silinmeli");

        let dl = Instant::now() + Duration::from_secs(1);
        while weak.strong_count() > 0 {
            assert!(
                Instant::now() < dl,
                "accept_loop thread'i 1 sn içinde sonlanmadı"
            );
            thread::sleep(Duration::from_millis(2));
        }
        let _ = wait_failed(&server, surf, Duration::from_secs(1));
    }

    #[test]
    fn outbox_reserves_capacity_for_buffers_and_releases() {
        let surf = sref(81, 1);
        let layout = PixelLayout {
            width: 8,
            height: 8,
            stride: 32,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Opaque,
        };
        let key = || {
            Outgoing::Key(KeyEvent {
                evdev: 30,
                keysym: "a".into(),
                text: Some("a".into()),
                modifiers: Default::default(),
                pressed: true,
                repeat: false,
            })
        };
        let mut out = Outbox::new();
        out.set_welcome(Outgoing::Welcome {
            version: CANVAS_INPUT_VERSION,
            surface: surf,
        });
        let _ = out.pop_next();

        for i in 0..MAX_OUTBOX_ITEMS {
            let msg = match i % 4 {
                0 => Outgoing::Resized {
                    size: Size {
                        width: 10,
                        height: 10,
                    },
                    scale: 1.0,
                },
                1 => Outgoing::Visible(true),
                2 => key(),
                _ => Outgoing::Message(vec![i as u8]),
            };
            out.push(msg).unwrap();
        }
        assert!(out.push(Outgoing::Visible(false)).is_err());

        out.push(Outgoing::Buffers {
            layout,
            slots: MAX_SLOTS,
            fds: Vec::new(),
        })
        .unwrap();
        for slot in 0..MAX_SLOTS {
            out.push(Outgoing::Release {
                lease: Lease {
                    owner: surf,
                    slot,
                    seq: u64::from(slot) + 1,
                },
            })
            .unwrap();
        }
        // Aynı slot için tekrar Release mevcut girdiyi günceller.
        out.push(Outgoing::Release {
            lease: Lease {
                owner: surf,
                slot: 0,
                seq: 99,
            },
        })
        .unwrap();
        assert_eq!(out.items.len(), MAX_OUTBOX_ITEMS + MAX_SLOTS as usize + 1);
        assert_eq!(
            out.items.iter().find_map(|m| match m {
                Outgoing::Release { lease } if lease.slot == 0 => Some(lease.seq),
                _ => None,
            }),
            Some(99)
        );
        while out.pop_next().is_some() {}
        assert_eq!(out.queued_bytes, 0);

        // 32 MiB mesaj kuyruğu doluyken de Buffers ve Release kabul edilmeli.
        let half = MAX_OUTBOX_BYTES / 2 - 32;
        out.push(Outgoing::Message(vec![0u8; half])).unwrap();
        out.push(Outgoing::Message(vec![0u8; half])).unwrap();
        assert_eq!(out.queued_bytes, MAX_OUTBOX_BYTES);
        assert!(out.push(Outgoing::Visible(true)).is_err());
        out.push(Outgoing::Buffers {
            layout,
            slots: MAX_SLOTS,
            fds: Vec::new(),
        })
        .unwrap();
        for slot in 0..MAX_SLOTS {
            out.push(Outgoing::Release {
                lease: Lease {
                    owner: surf,
                    slot,
                    seq: u64::from(slot) + 10,
                },
            })
            .unwrap();
        }
        assert_eq!(
            out.queued_bytes,
            MAX_OUTBOX_BYTES + (MAX_SLOTS as usize + 1) * 64
        );
        while out.pop_next().is_some() {}
        assert_eq!(out.queued_bytes, 0);
    }

    #[test]
    fn outbox_replaces_pending_buffers_and_releases_and_tracks_bytes() {
        let surf = sref(82, 1);
        let layout1 = PixelLayout {
            width: 8,
            height: 8,
            stride: 32,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Opaque,
        };
        let layout2 = PixelLayout {
            width: 16,
            height: 16,
            stride: 64,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Opaque,
        };
        let mut out = Outbox::new();
        out.set_welcome(Outgoing::Welcome {
            version: CANVAS_INPUT_VERSION,
            surface: surf,
        });
        let _ = out.pop_next();

        out.push(Outgoing::Message(vec![1u8; 100])).unwrap();
        out.push(Outgoing::Buffers {
            layout: layout1,
            slots: 2,
            fds: Vec::new(),
        })
        .unwrap();
        out.push(Outgoing::Release {
            lease: Lease {
                owner: surf,
                slot: 0,
                seq: 1,
            },
        })
        .unwrap();
        out.push(Outgoing::Release {
            lease: Lease {
                owner: surf,
                slot: 1,
                seq: 2,
            },
        })
        .unwrap();
        assert_eq!(out.queued_bytes, 132 + 3 * 64);

        // İkinci Buffers, önceki Buffers ve Release öğelerini temizlemeli.
        out.push(Outgoing::Buffers {
            layout: layout2,
            slots: 1,
            fds: Vec::new(),
        })
        .unwrap();
        out.push(Outgoing::Release {
            lease: Lease {
                owner: surf,
                slot: 0,
                seq: 10,
            },
        })
        .unwrap();
        assert_eq!(out.items.len(), 3);
        assert_eq!(out.queued_bytes, 132 + 2 * 64);
        assert!(matches!(out.pop_next(), Some(Outgoing::Message(_))));
        assert!(matches!(
            out.pop_next(),
            Some(Outgoing::Buffers { layout, slots: 1, .. }) if layout == layout2
        ));
        assert!(matches!(
            out.pop_next(),
            Some(Outgoing::Release { lease }) if lease.slot == 0 && lease.seq == 10
        ));
        assert!(out.pop_next().is_none());
        assert_eq!(out.queued_bytes, 0);
    }

    #[test]
    fn event_queue_delivers_terminal_and_trailing_control_before_hot_frames() {
        let make_frame = |owner: SurfaceRef, seq: u64| CpuFrame {
            key: ImageKey {
                owner,
                part: PartId(0),
            },
            seq,
            layout: PixelLayout {
                width: 1,
                height: 1,
                stride: 4,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            pixels: Arc::from([0u8; 4].as_slice()),
            damage: Vec::new(),
        };

        let s1 = sref(90, 1);
        let s2 = sref(91, 1);
        let s3 = sref(92, 1);
        let q = EventQueue::new(Arc::new(|| {}));

        // S2 önce kare bassın, S1'in kendi bekleyen karesi ve Failed olayı arkasına gelsin.
        q.push_frame(s2, make_frame(s2, 1));
        q.push_frame(s1, make_frame(s1, 1));
        q.push_control(CanvasEvent::Failed(s1, "bozuk".into()));
        q.push_control(CanvasEvent::Message(s3, vec![7]));

        q.push_frame(s2, make_frame(s2, 2));
        assert!(matches!(q.pop(), Some(CanvasEvent::Frame(f)) if f.key.owner == s1 && f.seq == 1));
        q.push_frame(s2, make_frame(s2, 3));
        assert!(matches!(q.pop(), Some(CanvasEvent::Failed(s, _)) if s == s1));
        q.push_frame(s2, make_frame(s2, 4));
        assert!(matches!(q.pop(), Some(CanvasEvent::Message(s, data)) if s == s3 && data == [7]));
        assert!(matches!(q.pop(), Some(CanvasEvent::Frame(f)) if f.key.owner == s2 && f.seq == 4));
        assert!(q.pop().is_none());

        // Disconnected da S2 kareleriyle aç bırakılmamalı.
        q.push_frame(s2, make_frame(s2, 5));
        q.push_control(CanvasEvent::Disconnected(s1));
        q.push_control(CanvasEvent::Message(s3, vec![9]));
        q.push_frame(s2, make_frame(s2, 6));
        assert!(matches!(q.pop(), Some(CanvasEvent::Disconnected(s)) if s == s1));
        assert!(matches!(q.pop(), Some(CanvasEvent::Message(s, data)) if s == s3 && data == [9]));
        assert!(matches!(q.pop(), Some(CanvasEvent::Frame(f)) if f.key.owner == s2 && f.seq == 6));
        assert!(q.pop().is_none());
    }

    #[test]
    fn outbox_coalesces_interleaved_motion_and_scroll_until_barrier() {
        let surf = sref(95, 1);
        let motion = |x, y| {
            Outgoing::Pointer(Pointer {
                kind: PointerKind::Motion,
                x,
                y,
                button: 0,
                mods: Default::default(),
            })
        };
        let scroll = |x, y, dx, dy| {
            Outgoing::Scroll(Scroll {
                x,
                y,
                dx,
                dy,
                mods: Default::default(),
            })
        };
        let release = |slot, seq| Outgoing::Release {
            lease: Lease {
                owner: surf,
                slot,
                seq,
            },
        };
        let press = |x| {
            Outgoing::Pointer(Pointer {
                kind: PointerKind::Press,
                x,
                y: 0.0,
                button: 0x110,
                mods: Default::default(),
            })
        };
        let key = || {
            Outgoing::Key(KeyEvent {
                evdev: 30,
                keysym: "a".into(),
                text: Some("a".into()),
                modifiers: Default::default(),
                pressed: true,
                repeat: false,
            })
        };

        let mut out = Outbox::new();
        out.set_welcome(Outgoing::Welcome {
            version: CANVAS_INPUT_VERSION,
            surface: surf,
        });
        let _ = out.pop_next();

        for i in 0..500u32 {
            let f = i as f32;
            out.push(motion(f, f * 2.0)).unwrap();
            out.push(scroll(f, 1.0, 1.0, 2.0)).unwrap();
            if i % 10 == 0 {
                out.push(release(0, u64::from(i) + 1)).unwrap();
            }
            out.push(motion(f + 0.5, f * 2.0 + 1.0)).unwrap();
            out.push(scroll(f + 0.5, 2.0, 3.0, 4.0)).unwrap();
        }
        assert_eq!(out.items.len(), 3);
        assert!(matches!(
            out.items[0],
            Outgoing::Pointer(p) if p.kind == PointerKind::Motion && p.x == 499.5 && p.y == 999.0
        ));
        assert!(matches!(
            out.items[1],
            Outgoing::Scroll(s) if s.x == 499.5 && s.y == 2.0 && s.dx == 2000.0 && s.dy == 3000.0
        ));
        assert!(matches!(
            out.items[2],
            Outgoing::Release { lease } if lease.slot == 0 && lease.seq == 491
        ));

        // Pointer(Press) bariyeri aşılmasın.
        out.push(press(10.0)).unwrap();
        out.push(motion(11.0, 12.0)).unwrap();
        out.push(scroll(13.0, 14.0, 5.0, 6.0)).unwrap();
        assert_eq!(out.items.len(), 6);
        assert!(matches!(
            out.items[0],
            Outgoing::Pointer(p) if p.kind == PointerKind::Motion && p.x == 499.5
        ));
        assert!(matches!(out.items[1], Outgoing::Scroll(s) if s.dx == 2000.0 && s.dy == 3000.0));
        assert!(matches!(
            out.items[4],
            Outgoing::Pointer(p) if p.kind == PointerKind::Motion && p.x == 11.0 && p.y == 12.0
        ));
        assert!(matches!(out.items[5], Outgoing::Scroll(s) if s.dx == 5.0 && s.dy == 6.0));

        // Key bariyeri aşılmasın.
        out.push(key()).unwrap();
        out.push(motion(21.0, 22.0)).unwrap();
        out.push(scroll(23.0, 24.0, 7.0, 8.0)).unwrap();
        assert_eq!(out.items.len(), 9);
        assert!(matches!(
            out.items[4],
            Outgoing::Pointer(p) if p.kind == PointerKind::Motion && p.x == 11.0
        ));
        assert!(matches!(out.items[5], Outgoing::Scroll(s) if s.dx == 5.0 && s.dy == 6.0));
        assert!(matches!(
            out.items[7],
            Outgoing::Pointer(p) if p.kind == PointerKind::Motion && p.x == 21.0 && p.y == 22.0
        ));
        assert!(matches!(out.items[8], Outgoing::Scroll(s) if s.dx == 7.0 && s.dy == 8.0));
    }
}
