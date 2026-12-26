//! Alt sistemlerden renderer'a giden piksel verisi.

use crate::{geometry::PixelRect, id::ImageKey};
use std::sync::Arc;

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
