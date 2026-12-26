//! Başlatma, çalışma dizini doğrulaması, olay kuyruğu ve dış tutamaç.

use std::{
    collections::{HashMap, VecDeque},
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

use calloop::channel;
use nvgui_core::{
    frame::CpuFrame,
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
    thread: Option<JoinHandle<()>>,
}

impl WaylandHandle {
    pub fn send(&self, cmd: WaylandCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<WaylandEvent> {
        self.events.pop()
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

#[derive(Default)]
struct QueueInner {
    events: VecDeque<WaylandEvent>,
    frames: HashMap<ImageKey, CpuFrame>,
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
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match event {
                WaylandEvent::Frame(mut new_frame) => {
                    let key = new_frame.key;
                    if let Some(old) = inner.frames.get_mut(&key) {
                        let same_layout = old.layout.width == new_frame.layout.width
                            && old.layout.height == new_frame.layout.height
                            && old.layout.format == new_frame.layout.format
                            && old.layout.alpha == new_frame.layout.alpha;
                        if same_layout {
                            let mut merged = std::mem::take(&mut old.damage);
                            shm::merge_damage(
                                &mut merged,
                                new_frame.damage,
                                new_frame.layout.width,
                                new_frame.layout.height,
                            );
                            new_frame.damage = merged;
                        } else {
                            new_frame.damage = vec![PixelRect {
                                x: 0,
                                y: 0,
                                width: new_frame.layout.width,
                                height: new_frame.layout.height,
                            }];
                        }
                        *old = new_frame;
                    } else {
                        inner.frames.insert(key, new_frame);
                        inner.frame_order.push_back(key);
                    }
                }
                other => inner.events.push_back(other),
            }
        }
        // Waker mutex dışında çağrılır; böylece içeriden `try_recv` deadlock yapmaz.
        (self.waker)();
    }

    pub(crate) fn pop(&self) -> Option<WaylandEvent> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(event) = inner.events.pop_front() {
            return Some(event);
        }
        while let Some(key) = inner.frame_order.pop_front() {
            if let Some(frame) = inner.frames.remove(&key) {
                return Some(WaylandEvent::Frame(frame));
            }
        }
        None
    }
}

pub fn start(config: Config) -> Result<WaylandHandle, WaylandError> {
    let runtime_dir = ensure_runtime_dir(&config.runtime_dir)?;
    let events = Arc::new(EventQueue::new(config.waker));
    let (cmd_tx, cmd_rx) = channel::channel::<WaylandCmd>();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), WaylandError>>(1);

    let events_for_thread = Arc::clone(&events);
    let output_size = config.output_size;
    let keymap = config.keymap;

    let thread = thread::Builder::new()
        .name("nvgui-wayland".to_owned())
        .spawn(move || {
            server::run_loop(
                runtime_dir,
                output_size,
                keymap,
                events_for_thread,
                cmd_rx,
                init_tx,
            );
        })
        .map_err(|e| WaylandError::SpawnThread(e.to_string()))?;

    match init_rx.recv() {
        Ok(Ok(())) => Ok(WaylandHandle {
            cmd_tx,
            events,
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
