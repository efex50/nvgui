//! Başlatma, çalışma dizini doğrulaması, olay kuyruğu ve dış tutamaç.

use std::{
    any::Any,
    collections::{HashMap, VecDeque},
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use calloop::channel;
use nvgui_core::{
    frame::{CpuFrame, DmabufFrame, DmabufSupport},
    geometry::{PixelRect, Size},
    id::ImageKey,
};
use thiserror::Error;

use crate::{WaylandCmd, WaylandEvent, server, shm};

pub struct Config {
    /// 0700 izinleriyle oluşturulur; mevcutsa sembolik bağ olmamalı ve bu uid'e ait olmalıdır.
    pub runtime_dir: PathBuf,
    pub waker: Arc<dyn Fn() + Send + Sync>,
    pub output_size: Size,
    /// İsteğe bağlı XKB keymap metni (XKB_KEYMAP_FORMAT_TEXT_V1).
    pub keymap: Option<String>,
    /// `None`: istemcilere yalnızca `wl_shm` sunulur.
    pub dmabuf: Option<DmabufSupport>,
}

#[derive(Debug, Error)]
pub enum WaylandError {
    #[error("çalışma dizini hatası: {0}")]
    RuntimeDir(String),
    #[error("wayland display başlatılamadı: {0}")]
    DisplayInit(String),
    #[error("calloop başlatılamadı: {0}")]
    EventLoop(String),
    #[error("seat/keymap başlatılamadı: {0}")]
    Seat(String),
    #[error("compositor thread'i başlatılamadı: {0}")]
    SpawnThread(String),
}

/// Dışa açık compositor tutamacı. `Drop`'ta `Shutdown` gönderir ve thread'i bekler.
pub struct WaylandHandle {
    cmd_tx: channel::Sender<WaylandCmd>,
    events: Arc<EventQueue>,
    alive: Arc<AtomicBool>,
    pending_callbacks: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WaylandHandle {
    pub fn send(&self, cmd: WaylandCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<WaylandEvent> {
        self.events.pop()
    }

    /// Görünür bir surface'te yanıt bekleyen `wl_surface.frame` callback'i varsa `true`.
    pub fn has_pending_callbacks(&self) -> bool {
        self.pending_callbacks.load(Ordering::Acquire)
    }

    /// Compositor thread'i çalışıyorsa `true`; kapandıysa veya paniklediyse `false`.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
}

impl Drop for WaylandHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WaylandCmd::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// `Frame` olaylarını `ImageKey` başına tek bekleyen karede birleştiren, diğer olayları
/// sıralı ve kayıpsız saklayan kuyruk.
pub(crate) struct EventQueue {
    inner: Mutex<QueueInner>,
    waker: Arc<dyn Fn() + Send + Sync>,
}

enum PendingFrame {
    Cpu(CpuFrame),
    Dmabuf(DmabufFrame),
}

#[derive(Default)]
struct QueueInner {
    events: VecDeque<WaylandEvent>,
    frames: HashMap<ImageKey, PendingFrame>,
    frame_order: VecDeque<ImageKey>,
}

impl EventQueue {
    pub(crate) fn new(waker: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            inner: Mutex::new(QueueInner::default()),
            waker,
        }
    }

    pub(crate) fn push(&self, event: WaylandEvent) {
        // Atlanan karenin tamponu kilit bırakıldıktan sonra düşer.
        let mut replaced = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match event {
                WaylandEvent::Frame(mut new_frame) => {
                    let key = new_frame.key;
                    if let Some(slot) = inner.frames.get_mut(&key) {
                        if let PendingFrame::Cpu(old) = slot
                            && old.layout.width == new_frame.layout.width
                            && old.layout.height == new_frame.layout.height
                            && old.layout.format == new_frame.layout.format
                            && old.layout.alpha == new_frame.layout.alpha
                        {
                            let mut merged = std::mem::take(&mut old.damage);
                            shm::merge_damage(
                                &mut merged,
                                new_frame.damage,
                                new_frame.layout.width,
                                new_frame.layout.height,
                            );
                            new_frame.damage = merged;
                        } else {
                            // Yerleşim değişti ya da atlanan kare DMA-BUF'tı: tümünü yükle.
                            new_frame.damage = vec![PixelRect {
                                x: 0,
                                y: 0,
                                width: new_frame.layout.width,
                                height: new_frame.layout.height,
                            }];
                        }
                        *slot = PendingFrame::Cpu(new_frame);
                    } else {
                        inner.frames.insert(key, PendingFrame::Cpu(new_frame));
                        inner.frame_order.push_back(key);
                    }
                }
                WaylandEvent::Dmabuf(frame) => {
                    let key = frame.key;
                    replaced = inner.frames.insert(key, PendingFrame::Dmabuf(frame));
                    if replaced.is_none() {
                        inner.frame_order.push_back(key);
                    }
                }
                other => inner.events.push_back(other),
            }
        }
        drop(replaced);
        // Waker mutex dışında çağrılır; böylece içeriden `try_recv` deadlock yapmaz.
        (self.waker)();
    }

    pub(crate) fn wake(&self) {
        (self.waker)();
    }

    pub(crate) fn pop(&self) -> Option<WaylandEvent> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(event) = inner.events.pop_front() {
            return Some(event);
        }
        while let Some(key) = inner.frame_order.pop_front() {
            if let Some(frame) = inner.frames.remove(&key) {
                return Some(match frame {
                    PendingFrame::Cpu(f) => WaylandEvent::Frame(f),
                    PendingFrame::Dmabuf(f) => WaylandEvent::Dmabuf(f),
                });
            }
        }
        None
    }
}

struct AliveGuard {
    alive: Arc<AtomicBool>,
    initialized: Arc<AtomicBool>,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if self.initialized.load(Ordering::Acquire) {
            (self.waker)();
        }
    }
}

pub(crate) fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "bilinmeyen panik".to_owned()
    }
}

pub fn start(config: Config) -> Result<WaylandHandle, WaylandError> {
    start_inner(
        config,
        true,
        #[cfg(test)]
        None,
    )
}

#[cfg(test)]
pub(crate) fn start_with_panic_trigger(
    config: Config,
    panic_on_tick: Arc<AtomicBool>,
) -> Result<WaylandHandle, WaylandError> {
    start_inner(config, true, Some(panic_on_tick))
}

/// `start` gibi, ama hazır olmasını beklemez; o arada gönderilen komutlar sıraya girer.
/// Açılamazsa hata günlüğe yazılır ve `is_alive` `false` döner.
pub fn start_in_background(config: Config) -> Result<WaylandHandle, WaylandError> {
    start_inner(
        config,
        false,
        #[cfg(test)]
        None,
    )
}

fn start_inner(
    config: Config,
    wait: bool,
    #[cfg(test)] panic_on_tick: Option<Arc<AtomicBool>>,
) -> Result<WaylandHandle, WaylandError> {
    let runtime_dir = ensure_runtime_dir(&config.runtime_dir)?;
    let waker = Arc::clone(&config.waker);
    let events = Arc::new(EventQueue::new(config.waker));
    let (cmd_tx, cmd_rx) = channel::channel::<WaylandCmd>();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), WaylandError>>(1);
    let (wait_rx, log_rx) = if wait {
        (Some(init_rx), None)
    } else {
        (None, Some(init_rx))
    };
    let alive = Arc::new(AtomicBool::new(true));
    let pending_callbacks = Arc::new(AtomicBool::new(false));
    let initialized = Arc::new(AtomicBool::new(false));

    let events_for_thread = Arc::clone(&events);
    let alive_for_thread = Arc::clone(&alive);
    let pending_callbacks_for_thread = Arc::clone(&pending_callbacks);
    let initialized_for_thread = Arc::clone(&initialized);
    let output_size = config.output_size;
    let keymap = config.keymap;
    let dmabuf = config.dmabuf;
    let cmd_tx_for_state = cmd_tx.clone();

    let thread = thread::Builder::new()
        .name("nvgui-wayland".to_owned())
        .spawn(move || {
            let _guard = AliveGuard {
                alive: alive_for_thread,
                initialized: Arc::clone(&initialized_for_thread),
                waker,
            };
            let res = catch_unwind(AssertUnwindSafe(|| {
                server::run_loop(
                    runtime_dir,
                    output_size,
                    keymap,
                    dmabuf,
                    cmd_tx_for_state,
                    events_for_thread,
                    pending_callbacks_for_thread,
                    cmd_rx,
                    init_tx,
                    initialized_for_thread,
                    #[cfg(test)]
                    panic_on_tick,
                );
            }));
            if let Err(payload) = res {
                let msg = panic_message(payload);
                tracing::error!(panic = %msg, "compositor thread'i beklenmedik şekilde panikledi");
            }
            if let Some(Ok(Err(err))) = log_rx.map(|rx| rx.try_recv()) {
                tracing::error!(error = %err, "gömülü wayland compositor başlatılamadı");
            }
        })
        .map_err(|e| WaylandError::SpawnThread(e.to_string()))?;

    match wait_rx.map_or(Ok(Ok(())), |rx| rx.recv()) {
        Ok(Ok(())) => Ok(WaylandHandle {
            cmd_tx,
            events,
            alive,
            pending_callbacks,
            thread: Some(thread),
        }),
        Ok(Err(err)) => {
            let _ = thread.join();
            Err(err)
        }
        Err(_) => {
            let _ = thread.join();
            Err(WaylandError::SpawnThread(
                "compositor thread'i hazır sinyali göndermeden kapandı".to_owned(),
            ))
        }
    }
}

pub(crate) fn ensure_runtime_dir(path: &Path) -> Result<PathBuf, WaylandError> {
    if path.as_os_str().is_empty() {
        return Err(WaylandError::RuntimeDir("boş dizin yolu".to_owned()));
    }

    let abs_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| WaylandError::RuntimeDir(e.to_string()))?
            .join(path)
    };

    if !abs_path.exists() {
        // Sembolik bağ mevcutsa `exists()` false dönebilir; önce `symlink_metadata` ile kontrol et.
        if let Ok(meta) = fs::symlink_metadata(&abs_path)
            && meta.file_type().is_symlink()
        {
            return Err(WaylandError::RuntimeDir(format!(
                "{} sembolik bağ olamaz",
                abs_path.display()
            )));
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&abs_path)
            .map_err(|e| WaylandError::RuntimeDir(format!("{}: {e}", abs_path.display())))?;
    }

    let meta = fs::symlink_metadata(&abs_path)
        .map_err(|e| WaylandError::RuntimeDir(format!("{}: {e}", abs_path.display())))?;
    if meta.file_type().is_symlink() {
        return Err(WaylandError::RuntimeDir(format!(
            "{} sembolik bağ olamaz",
            abs_path.display()
        )));
    }
    if !meta.is_dir() {
        return Err(WaylandError::RuntimeDir(format!(
            "{} bir dizin değil",
            abs_path.display()
        )));
    }

    let my_uid = rustix::process::getuid().as_raw();
    if meta.uid() != my_uid {
        return Err(WaylandError::RuntimeDir(format!(
            "{} sahibi uid {} (beklenen {})",
            abs_path.display(),
            meta.uid(),
            my_uid
        )));
    }

    if (meta.mode() & 0o777) != 0o700 {
        fs::set_permissions(&abs_path, fs::Permissions::from_mode(0o700)).map_err(|e| {
            WaylandError::RuntimeDir(format!("{} chmod 0700 başarısız: {e}", abs_path.display()))
        })?;
        let updated = fs::symlink_metadata(&abs_path)
            .map_err(|e| WaylandError::RuntimeDir(format!("{}: {e}", abs_path.display())))?;
        if (updated.mode() & 0o777) != 0o700 {
            return Err(WaylandError::RuntimeDir(format!(
                "{} izinleri 0700 olarak ayarlanamadı",
                abs_path.display()
            )));
        }
    }

    Ok(abs_path)
}
