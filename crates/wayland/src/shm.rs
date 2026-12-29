//! `wl_shm` doğrulama, sahipli belleğe kopyalama ve damage birleştirme yardımcıları.

use std::{ptr, sync::Arc};

use nvgui_core::{
    frame::{AlphaMode, PixelFormat, PixelLayout},
    geometry::PixelRect,
};
use smithay::{
    reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm},
    wayland::{
        compositor::Damage,
        shm::{BufferAccessError, with_buffer_contents},
    },
};

const MAX_DAMAGE_RECTS: usize = 64;
pub(crate) const MAX_SHM_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct CopiedBuffer {
    pub(crate) layout: PixelLayout,
    pub(crate) pixels: Arc<[u8]>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CopyError {
    #[error("wl_shm olmayan tampon")]
    NotShm,
    #[error("desteklenmeyen wl_shm formatı: {0:?}")]
    UnsupportedFormat(wl_shm::Format),
    #[error("geçersiz tampon boyut/stride/ofset bilgisi")]
    InvalidGeometry,
    #[error("istemci shm belleği erişilemez (SIGBUS / geçersiz boyut)")]
    BadMap,
}

pub(crate) fn alloc_shm_dst(
    row_bytes: usize,
    height: usize,
    max_bytes: usize,
) -> Result<Vec<u8>, CopyError> {
    let dst_len = row_bytes
        .checked_mul(height)
        .filter(|&n| n <= max_bytes)
        .ok_or(CopyError::InvalidGeometry)?;
    let mut dst = Vec::new();
    dst.try_reserve_exact(dst_len)
        .map_err(|_| CopyError::InvalidGeometry)?;
    dst.resize(dst_len, 0);
    Ok(dst)
}

/// `wl_shm` tamponunu doğrular ve sıkıştırılmış (`width * 4` stride) sahipli belleğe kopyalar.
/// Bu fonksiyon döndükten sonra `wl_buffer.release` hemen gönderilebilir.
pub(crate) fn copy_shm_buffer(buffer: &WlBuffer) -> Result<CopiedBuffer, CopyError> {
    let inner = with_buffer_contents(buffer, |ptr, pool_len, data| {
        let (format, alpha) = match data.format {
            wl_shm::Format::Argb8888 => (PixelFormat::Bgra8, AlphaMode::Premultiplied),
            wl_shm::Format::Xrgb8888 => (PixelFormat::Bgrx8, AlphaMode::Opaque),
            other => return Err(CopyError::UnsupportedFormat(other)),
        };

        let width = u32::try_from(data.width).map_err(|_| CopyError::InvalidGeometry)?;
        let height = u32::try_from(data.height).map_err(|_| CopyError::InvalidGeometry)?;
        let offset = usize::try_from(data.offset).map_err(|_| CopyError::InvalidGeometry)?;
        let src_stride = usize::try_from(data.stride).map_err(|_| CopyError::InvalidGeometry)?;
        if width == 0 || height == 0 {
            return Err(CopyError::InvalidGeometry);
        }

        let dst_stride_u32 = width.checked_mul(4).ok_or(CopyError::InvalidGeometry)?;
        let row_bytes = usize::try_from(dst_stride_u32).map_err(|_| CopyError::InvalidGeometry)?;
        let height_usize = usize::try_from(height).map_err(|_| CopyError::InvalidGeometry)?;
        if src_stride < row_bytes {
            return Err(CopyError::InvalidGeometry);
        }

        let last_row_off = height_usize
            .checked_sub(1)
            .and_then(|r| r.checked_mul(src_stride))
            .and_then(|n| n.checked_add(offset))
            .ok_or(CopyError::InvalidGeometry)?;
        let last_row_end = last_row_off
            .checked_add(row_bytes)
            .ok_or(CopyError::InvalidGeometry)?;
        if last_row_end > pool_len {
            return Err(CopyError::InvalidGeometry);
        }

        let mut dst = alloc_shm_dst(row_bytes, height_usize, MAX_SHM_BYTES)?;

        for row in 0..height_usize {
            let src_off = offset + row * src_stride;
            let dst_off = row * row_bytes;
            // SAFETY: `ptr` smithay'in SIGBUS korumalı wl_shm mmap alanıdır ve `pool_len`
            // uzunluğundadır. Yukarıdaki taşma kontrollü aritmetik her satır için
            // `src_off + row_bytes <= pool_len` ve `dst_off + row_bytes <= dst.len()`
            // koşullarını garanti eder. Paylaşımlı istemci belleğine Rust slice oluşturulmaz;
            // doğrudan sahipli `dst` tamponuna satır satır kopyalanır.
            unsafe {
                ptr::copy_nonoverlapping(
                    ptr.add(src_off),
                    dst.as_mut_ptr().add(dst_off),
                    row_bytes,
                );
            }
        }

        Ok(CopiedBuffer {
            layout: PixelLayout {
                width,
                height,
                stride: dst_stride_u32,
                format,
                alpha,
            },
            pixels: Arc::from(dst),
        })
    });

    match inner {
        Ok(res) => res,
        Err(BufferAccessError::NotManaged) => Err(CopyError::NotShm),
        Err(
            BufferAccessError::BadMap
            | BufferAccessError::NotReadable
            | BufferAccessError::NotWritable,
        ) => Err(CopyError::BadMap),
    }
}

pub(crate) fn convert_damage(
    raw: &[Damage],
    width: u32,
    height: u32,
    buffer_scale: i32,
) -> Vec<PixelRect> {
    let scale = i64::from(buffer_scale.max(1));
    let mut out = Vec::with_capacity(raw.len().min(MAX_DAMAGE_RECTS));
    for d in raw {
        let (x, y, w, h) = match d {
            Damage::Buffer(r) => (
                i64::from(r.loc.x),
                i64::from(r.loc.y),
                i64::from(r.size.w),
                i64::from(r.size.h),
            ),
            Damage::Surface(r) => (
                i64::from(r.loc.x).saturating_mul(scale),
                i64::from(r.loc.y).saturating_mul(scale),
                i64::from(r.size.w).saturating_mul(scale),
                i64::from(r.size.h).saturating_mul(scale),
            ),
        };
        if let Some(clamped) = clamp_rect(x, y, w, h, width, height) {
            out.push(clamped);
        }
    }
    normalize_damage(&mut out, width, height);
    out
}

pub(crate) fn merge_damage(
    existing: &mut Vec<PixelRect>,
    incoming: Vec<PixelRect>,
    width: u32,
    height: u32,
) {
    existing.extend(incoming);
    normalize_damage(existing, width, height);
}

fn clamp_rect(x: i64, y: i64, w: i64, h: i64, max_w: u32, max_h: u32) -> Option<PixelRect> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let mw = i64::from(max_w);
    let mh = i64::from(max_h);
    let x0 = x.clamp(0, mw);
    let y0 = y.clamp(0, mh);
    let x1 = x.saturating_add(w).clamp(0, mw);
    let y1 = y.saturating_add(h).clamp(0, mh);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(PixelRect {
        x: x0 as u32,
        y: y0 as u32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

fn normalize_damage(rects: &mut Vec<PixelRect>, width: u32, height: u32) {
    let full = PixelRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    if rects.len() > MAX_DAMAGE_RECTS || rects.contains(&full) {
        rects.clear();
        if width > 0 && height > 0 {
            rects.push(full);
        }
    }
}
