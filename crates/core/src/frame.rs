//! Alt sistemlerden renderer'a giden piksel verisi.

use crate::{geometry::PixelRect, id::ImageKey};
use std::{fmt, os::fd::OwnedFd, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8,
    Bgra8,
    Rgbx8,
    Bgrx8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Straight,
    /// `wl_shm` ARGB8888 her zaman budur.
    Premultiplied,
}

/// `stride * height` taşma kontrolüyle ve tampon sınırında doğrulanmış olmalıdır.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelLayout {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
    pub alpha: AlphaMode,
}

/// Sahipli CPU karesi. İçinde istemci belleğine işaretçi yoktur.
/// Kuyrukta ImageKey başına en çok bir kare bekler; atlanan karenin damage'ı birleştirilir.
#[derive(Debug, Clone)]
pub struct CpuFrame {
    pub key: ImageKey,
    pub seq: u64,
    pub layout: PixelLayout,
    pub pixels: Arc<[u8]>,
    pub damage: Vec<PixelRect>,
}

/// İstemcinin GPU belleğindeki tek düzlemli görüntü (DMA-BUF).
#[derive(Debug, Clone)]
pub struct DmabufImage {
    pub layout: PixelLayout,
    pub fd: Arc<OwnedFd>,
    pub offset: u32,
    pub modifier: u64,
}

/// Son kopyası düşünce tamponu istemciye geri verir.
/// Renderer GPU kopyası bitene kadar elinde tutar.
#[derive(Clone)]
pub struct BufferLease {
    _inner: Arc<LeaseInner>,
}

struct LeaseInner(Option<Box<dyn FnOnce() + Send + Sync>>);

impl BufferLease {
    pub fn new(release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self {
            _inner: Arc::new(LeaseInner(Some(Box::new(release)))),
        }
    }
}

impl Drop for LeaseInner {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

impl fmt::Debug for BufferLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BufferLease")
    }
}

/// CPU'ya uğramadan GPU'da kopyalanan kare.
#[derive(Debug, Clone)]
pub struct DmabufFrame {
    pub key: ImageKey,
    pub seq: u64,
    pub image: DmabufImage,
    pub lease: BufferLease,
}

pub type ImportCheck = Arc<dyn Fn(&DmabufImage) -> bool + Send + Sync>;

/// Renderer'ın içe aktarabildiği DMA-BUF'lar; compositor istemcilere bunları duyurur.
#[derive(Clone)]
pub struct DmabufSupport {
    /// Çizim aygıtının `dev_t` değeri.
    pub device: u64,
    /// DRM fourcc ve modifier çiftleri.
    pub formats: Vec<(u32, u64)>,
    pub can_import: ImportCheck,
}

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

/// Desteklenen DRM biçimleri. Alfa taşıyanlar Wayland'da premultiplied'dır.
pub const DRM_FORMATS: [(u32, PixelFormat, AlphaMode); 4] = [
    (
        fourcc(b"AR24"),
        PixelFormat::Bgra8,
        AlphaMode::Premultiplied,
    ),
    (fourcc(b"XR24"), PixelFormat::Bgrx8, AlphaMode::Opaque),
    (
        fourcc(b"AB24"),
        PixelFormat::Rgba8,
        AlphaMode::Premultiplied,
    ),
    (fourcc(b"XB24"), PixelFormat::Rgbx8, AlphaMode::Opaque),
];
