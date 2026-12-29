//! Arka plan çözme işçisi: tek yuvalı overwrite slot, 256 MiB LRU önbellek ve eski `id` düşürme.

use crate::cache::ImageCache;
use crate::decode::{
    DecodedAsset, ImageFormatKind, LoadedImage, LoadedPayload, detect_format, load_image_from_path,
    open_regular_file,
};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

struct DecodeRequest {
    seq: u64,
    client_id: u64,
    path: PathBuf,
    source: Option<Vec<u8>>,
}

/// Arka plan işçisinin ürettiği sonuç.
#[derive(Debug)]
pub struct DecodeOutcome {
    pub seq: u64,
    pub client_id: u64,
    pub path: PathBuf,
    pub live: bool,
    pub result: Result<LoadedImage, String>,
}

type Cache = Mutex<ImageCache<CachedEntry>>;
struct Shared {
    cache: Cache,
    neighbors: Mutex<Option<(u64, [PathBuf; 2])>>,
    idle: Condvar,
    stopping: std::sync::atomic::AtomicBool,
    pending: Mutex<(Option<DecodeRequest>, bool)>,
    cv: Condvar,
    latest_seq: AtomicU64,
    completed_seq: AtomicU64,
}

/// Ayrı thread'de resim çözen işçi.
///
/// Art arda gelen `submit` çağrılarında yalnızca en yeni istek yuvada kalır; aradaki
/// eski istekler çözülmeden atılır ve bitmiş olsa bile eski `seq` sonucu asla iletilmez.
pub struct DecodeWorker {
    shared: Arc<Shared>,
    rx: Receiver<DecodeOutcome>,
    next_seq: u64,
    join: Option<JoinHandle<()>>,
    background: Option<JoinHandle<()>>,
}

impl DecodeWorker {
    pub fn spawn(cache_max_bytes: usize) -> Self {
        let shared = Arc::new(Shared {
            cache: Mutex::new(ImageCache::new(cache_max_bytes)),
            neighbors: Mutex::new(None),
            idle: Condvar::new(),
            stopping: false.into(),
            pending: Mutex::new((None, false)),
            cv: Condvar::new(),
            latest_seq: AtomicU64::new(0),
            completed_seq: AtomicU64::new(0),
        });
        let (tx, rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let join = thread::Builder::new()
            .name("nvgui-image-decode".into())
            .spawn(move || worker_loop(worker_shared, tx))
            .ok();
        let bg = shared.clone();
        let background = thread::Builder::new()
            .name("nvgui-image-prefetch".into())
            .spawn(move || prefetch_loop(bg))
            .map_err(|e| eprintln!("ön yükleme başlatılamadı: {e}"))
            .ok();
        Self {
            background,
            shared,
            rx,
            next_seq: 0,
            join,
        }
    }

    /// Yeni bir resim yükleme isteği gönderir. Döner: işçinin monotonik `seq` kimliği.
    pub fn submit(&mut self, client_id: u64, path: PathBuf) -> u64 {
        self.submit_source(client_id, path, None)
    }

    pub fn prefetch(&self, paths: [PathBuf; 2]) {
        if let Ok(mut next) = self.shared.neighbors.lock() {
            *next = Some((self.latest_seq(), paths));
            self.shared.idle.notify_one();
        }
    }

    pub fn submit_source(&mut self, client_id: u64, path: PathBuf, source: Option<Vec<u8>>) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        let seq = self.next_seq;
        self.shared.latest_seq.store(seq, Ordering::Release);
        if let Ok(mut guard) = self.shared.pending.lock() {
            guard.0 = Some(DecodeRequest {
                seq,
                client_id,
                source,
                path,
            });
            self.shared.cv.notify_one();
        }
        seq
    }

    /// Hâlâ tamamlanmamış (kuyrukta veya çözülmekte olan) en yeni istek var mı?
    pub fn has_pending(&self) -> bool {
        self.shared.completed_seq.load(Ordering::Acquire)
            < self.shared.latest_seq.load(Ordering::Acquire)
    }

    /// Şu anki en güncel `seq` kimliğini döndürür.
    pub fn latest_seq(&self) -> u64 {
        self.shared.latest_seq.load(Ordering::Acquire)
    }

    /// Hazır olan en güncel sonucu döndürür (eski `seq` sonuçları elenir).
    pub fn try_recv_latest(&self) -> Option<DecodeOutcome> {
        let latest = self.latest_seq();
        let mut chosen = None;
        while let Ok(item) = self.rx.try_recv() {
            if item.seq == latest {
                chosen = Some(item);
            }
        }
        chosen
    }

    /// Belirli süre içinde hazır olan sonraki sonucu bekler (testler için).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<DecodeOutcome> {
        self.rx.recv_timeout(timeout).ok()
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.pending.lock() {
            guard.1 = true;
            guard.0 = None;
            self.shared.cv.notify_all();
        }
        if let Ok(mut next) = self.shared.neighbors.lock() {
            self.shared.stopping.store(true, Ordering::Release);
            *next = None;
            self.shared.idle.notify_one();
        }
        if let Some(handle) = self.background.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

// Çözme sırasında önbellek kilidi alınmaz. Kullanıcı isteği komşuyu beklemez.
fn prefetch_loop(shared: Arc<Shared>) {
    while let Ok(mut slot) = shared.neighbors.lock() {
        while !shared.stopping.load(Ordering::Acquire) && slot.is_none() {
            let Ok(next) = shared.idle.wait(slot) else {
                return;
            };
            slot = next;
        }
        let Some((seq, paths)) = slot.take() else {
            return;
        };
        drop(slot);
        let stale = || {
            shared.stopping.load(Ordering::Acquire)
                || shared.latest_seq.load(Ordering::Acquire) != seq
        };
        while !stale() && shared.completed_seq.load(Ordering::Acquire) != seq {
            thread::sleep(Duration::from_millis(10));
        }
        if stale() {
            continue;
        }
        thread::sleep(Duration::from_millis(80));
        for path in paths {
            if stale() {
                break;
            }
            if let Err(e) = try_load_cached(&shared.cache, &path, Instant::now()) {
                eprintln!("komşu resim çözülemedi: {e}");
            }
        }
    }
}

fn worker_loop(shared: Arc<Shared>, tx: Sender<DecodeOutcome>) {
    loop {
        let req = {
            let Ok(mut guard) = shared.pending.lock() else {
                break;
            };
            while guard.0.is_none() && !guard.1 {
                guard = match shared.cv.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if guard.1 {
                break;
            }
            guard.0.take()
        };
        let Some(req) = req else {
            continue;
        };
        if req.seq < shared.latest_seq.load(Ordering::Acquire) {
            continue;
        }

        let start = Instant::now();
        let result = match &req.source {
            Some(bytes) => crate::decode::load_svg_source(&req.path, bytes),
            None => try_load_cached(&shared.cache, &req.path, start),
        };
        if req.seq < shared.latest_seq.load(Ordering::Acquire) {
            // Daha yeni bir `open` geldi; eski sonucu önbelleğe/ekrana uygulamadan düşür.
            continue;
        }
        if tx
            .send(DecodeOutcome {
                seq: req.seq,
                client_id: req.client_id,
                live: req.source.is_some(),
                path: req.path,
                result,
            })
            .is_err()
        {
            break;
        }
        // Sonuç kanala girdikten sonra işaretle: tersi, ana döngüyü sonuç gelmeden uyutabilir.
        shared.completed_seq.store(req.seq, Ordering::Release);
    }
}

struct CachedEntry {
    format: ImageFormatKind,
    asset: Arc<DecodedAsset>,
}

fn try_load_cached(cache: &Cache, path: &Path, start: Instant) -> Result<LoadedImage, String> {
    if let Ok((mut file, stamp)) = open_regular_file(path)
        && let Some(entry) = cache.lock().ok().and_then(|mut c| c.get(path, stamp))
    {
        // Biçim hâlâ geçerli mi hızlıca doğrula.
        let mut head = [0u8; 16];
        let n = file.read(&mut head).unwrap_or(0);
        let _ = file.seek(SeekFrom::Start(0));
        if n > 0
            && (detect_format(&head[..n]) == Some(entry.format)
                || entry.format == ImageFormatKind::Svg)
        {
            let (width, height) = entry.asset.dimensions();
            let frames = entry.asset.frame_count();
            return Ok(LoadedImage {
                path: path.to_path_buf(),
                format: entry.format,
                width,
                height,
                frames,
                ms: start.elapsed().as_millis() as u64,
                stamp,
                cache_bytes: 0,
                payload: LoadedPayload::Cached(Arc::clone(&entry.asset)),
            });
        }
    }

    let loaded = load_image_from_path(path)?;
    if let LoadedPayload::Cached(asset) = &loaded.payload
        && loaded.cache_bytes > 0
    {
        cache.lock().map_err(|_| "önbellek kilidi bozuldu")?.insert(
            loaded.path.clone(),
            loaded.stamp,
            Arc::new(CachedEntry {
                format: loaded.format,
                asset: Arc::clone(asset),
            }),
            loaded.cache_bytes,
        );
    }
    Ok(loaded)
}
