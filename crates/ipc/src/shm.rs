//! Mühürlü `memfd` paylaşılan bellek yönetimi.
//!
//! Bu modül, crate içindeki tek `unsafe` kod bölgesidir (`mmap`, `munmap`,
//! ham pointer ile yarışa dayanıklı kopya ve üretici tarafında münhasır lease dilimi).
//! Sunucu `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL` mühürlerini uygulayarak `SIGBUS`
//! riskini ortadan kaldırır; alıcı taraf mühürleri ve boyutu eşlemeden önce doğrular.

use nvgui_core::frame::PixelLayout;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{
    MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fstat, ftruncate, memfd_create,
};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::ffi::CStr;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use thiserror::Error;

/// İzin verilen en büyük genişlik veya yükseklik (piksel).
pub const MAX_DIM: u32 = 16_384;
/// Tek bir tampon için izin verilen en büyük bayt sayısı (512 MiB).
pub const MAX_BUFFER_BYTES: usize = 512 * 1024 * 1024;
/// Bir surface için izin verilen en fazla slot sayısı.
pub const MAX_SLOTS: u32 = 4;

#[derive(Debug, Error)]
pub enum ShmError {
    #[error("geçersiz boyut: {width}x{height} (1..={MAX_DIM})")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("geçersiz stride: {stride} (en az {min_stride})")]
    InvalidStride { stride: u32, min_stride: u32 },
    #[error("tampon boyutu taşması")]
    SizeOverflow,
    #[error("tampon boyutu sınır dışı: {bytes} bayt (1..={MAX_BUFFER_BYTES})")]
    InvalidSize { bytes: usize },
    #[error("memfd oluşturulamadı veya boyutlandırılamadı: {0}")]
    Io(#[from] rustix::io::Errno),
    #[error("FD mühürleri okunamadı (memfd değil mi?): {0}")]
    SealCheckFailed(rustix::io::Errno),
    #[error("eksik memfd mührü: {actual:?} (gerekli: SHRINK | GROW | SEAL)")]
    MissingSeals { actual: SealFlags },
    #[error("memfd boyut uyuşmazlığı: beklenen {expected}, gerçek {actual}")]
    SizeMismatch { expected: usize, actual: usize },
    #[error("mmap null döndürdü")]
    NullMapping,
    #[error("bu eşleme yazılabilir değil")]
    ReadOnly,
}

/// `PixelLayout` değerlerini doğrular ve toplam bayt boyutunu döndürür.
pub fn validate_layout(layout: &PixelLayout) -> Result<usize, ShmError> {
    if layout.width == 0 || layout.width > MAX_DIM || layout.height == 0 || layout.height > MAX_DIM
    {
        return Err(ShmError::InvalidDimensions {
            width: layout.width,
            height: layout.height,
        });
    }
    let min_stride = layout.width.checked_mul(4).ok_or(ShmError::SizeOverflow)?;
    if layout.stride < min_stride {
        return Err(ShmError::InvalidStride {
            stride: layout.stride,
            min_stride,
        });
    }
    let total_u64 = u64::from(layout.stride)
        .checked_mul(u64::from(layout.height))
        .ok_or(ShmError::SizeOverflow)?;
    let total = usize::try_from(total_u64).map_err(|_| ShmError::SizeOverflow)?;
    if total == 0 || total > MAX_BUFFER_BYTES {
        return Err(ShmError::InvalidSize { bytes: total });
    }
    Ok(total)
}

fn required_seals() -> SealFlags {
    SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL
}

/// Alınan FD'nin gerekli tüm mühürlere ve tam beklenen boyuta sahip olduğunu doğrular.
pub fn verify_sealed_memfd(fd: BorrowedFd<'_>, expected_len: usize) -> Result<(), ShmError> {
    if expected_len == 0 || expected_len > MAX_BUFFER_BYTES {
        return Err(ShmError::InvalidSize {
            bytes: expected_len,
        });
    }
    let seals = fcntl_get_seals(fd).map_err(ShmError::SealCheckFailed)?;
    let required = required_seals();
    if !seals.contains(required) {
        return Err(ShmError::MissingSeals { actual: seals });
    }
    let st = fstat(fd)?;
    if st.st_size < 0 {
        return Err(ShmError::SizeMismatch {
            expected: expected_len,
            actual: 0,
        });
    }
    let actual = usize::try_from(st.st_size).map_err(|_| ShmError::SizeOverflow)?;
    if actual != expected_len {
        return Err(ShmError::SizeMismatch {
            expected: expected_len,
            actual,
        });
    }
    Ok(())
}

/// Mühürlü ve eşlenmiş paylaşılan bellek bölgesi.
pub struct ShmRegion {
    fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
    writable: bool,
}

// SAFETY: `ShmRegion` kendi `mmap` aralığının ve `OwnedFd` tutamacının tek yerel
// sahibidir; başka thread'e taşınması yalnızca bu sahipliği devreder (`munmap`
// yalnızca `Drop` sırasında bir kez çağrılır).
unsafe impl Send for ShmRegion {}

impl ShmRegion {
    /// Sunucu tarafı için mühürlü bir `memfd` oluşturur ve salt okunur eşler.
    /// Üreticiye gönderilen FD aynı `memfd`'nin `O_RDWR` açık dosya tanımını taşır.
    pub fn create_readonly(name: &CStr, len: usize) -> Result<Self, ShmError> {
        Self::create_inner(name, len, false)
    }

    /// Testler ve yerel kullanım için mühürlü ve yazılabilir `memfd` oluşturur.
    pub fn create_writable(name: &CStr, len: usize) -> Result<Self, ShmError> {
        Self::create_inner(name, len, true)
    }

    fn create_inner(name: &CStr, len: usize, writable: bool) -> Result<Self, ShmError> {
        if len == 0 || len > MAX_BUFFER_BYTES {
            return Err(ShmError::InvalidSize { bytes: len });
        }
        let fd = memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        ftruncate(&fd, len as u64)?;
        fcntl_add_seals(&fd, required_seals())?;
        Self::map_verified(fd, len, writable)
    }

    /// Soketten gelen FD'yi mühür ve boyut doğrulamasından geçirip eşler.
    pub fn from_fd(fd: OwnedFd, expected_len: usize, writable: bool) -> Result<Self, ShmError> {
        verify_sealed_memfd(fd.as_fd(), expected_len)?;
        Self::map_verified(fd, expected_len, writable)
    }

    fn map_verified(fd: OwnedFd, len: usize, writable: bool) -> Result<Self, ShmError> {
        let prot = if writable {
            ProtFlags::READ | ProtFlags::WRITE
        } else {
            ProtFlags::READ
        };
        // SAFETY: `fd` mühürlü (SHRINK | GROW | SEAL) ve boyutu `len` olarak doğrulandı;
        // `ptr = null` çekirdeğin yeni ve ayrık bir sayfa-hizalı sanal adres aralığı
        // seçmesini sağlar. Eşleme ömrü `Drop` içindeki `munmap` ile sınırlıdır.
        let raw = unsafe { mmap(ptr::null_mut(), len, prot, MapFlags::SHARED, &fd, 0)? };
        let ptr = NonNull::new(raw.cast::<u8>()).ok_or(ShmError::NullMapping)?;
        Ok(Self {
            fd,
            ptr,
            len,
            writable,
        })
    }

    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Üretici eşzamanlı yazabilse bile `&[u8]` referansı oluşturmadan ham pointer
    /// üzerinden `dst` dilimine kopyalar.
    pub fn copy_to(&self, dst: &mut [u8]) -> Result<(), ShmError> {
        if dst.len() != self.len {
            return Err(ShmError::SizeMismatch {
                expected: self.len,
                actual: dst.len(),
            });
        }
        let base = self.ptr.as_ptr();
        let mut chunks = dst.chunks_exact_mut(8);
        let mut off = 0usize;
        for out in &mut chunks {
            // SAFETY: `base` `mmap` kaynaklı olduğundan sayfa-hizalıdır (8 bayt hizalı),
            // `off + 8 <= self.len` ve memfd küçülmeye karşı mühürlüdür. `read_volatile`
            // paylaşılan bellekten `&[u8]` referansı oluşturmadan okuma yapar.
            let word = unsafe { base.add(off).cast::<u64>().read_volatile() };
            out.copy_from_slice(&word.to_ne_bytes());
            off += 8;
        }
        for out in chunks.into_remainder() {
            // SAFETY: Aynı değişmezler geçerli; `off < self.len`.
            *out = unsafe { base.add(off).read_volatile() };
            off += 1;
        }
        Ok(())
    }

    /// Paylaşılan bellekten sahipli bir `Arc<[u8]>` kopyası üretir.
    pub fn copy_to_arc(&self) -> Arc<[u8]> {
        let mut buf = vec![0u8; self.len];
        // `buf.len() == self.len` olduğu için hata dönmez.
        let _ = self.copy_to(&mut buf);
        Arc::from(buf)
    }

    /// Yalnızca yazılabilir üretici eşlemesi için münhasır lease altında `&mut [u8]` döndürür.
    pub fn as_mut_slice(&mut self) -> Result<&mut [u8], ShmError> {
        if !self.writable {
            return Err(ShmError::ReadOnly);
        }
        // SAFETY: Bu metot yalnızca üretici tarafında münhasır lease sahibi olan
        // `FrameMut` üzerinden `&mut self` ile çağrılır; sunucu eşlemesi salt okunurdur
        // ve memfd boyut mühürleri nedeniyle `len` sabit kalır.
        Ok(unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) })
    }
}

impl Drop for ShmRegion {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` ve `self.len` başarılı bir `mmap` çağrısından gelmiştir ve
        // `ShmRegion` ömrü dışına hiçbir referans taşmaz.
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::frame::{AlphaMode, PixelFormat};

    #[test]
    fn sealed_roundtrip_and_unaligned_copy() {
        for len in [37usize, 64, 101, 4096] {
            let mut writer = ShmRegion::create_writable(c"nvgui-test", len).unwrap();
            let fd = writer.as_fd().try_clone_to_owned().unwrap();
            let pattern: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
            writer.as_mut_slice().unwrap().copy_from_slice(&pattern);

            let reader = ShmRegion::from_fd(fd, len, false).unwrap();
            assert!(reader.copy_to_arc().as_ref() == pattern.as_slice());
            let mut out = vec![0u8; len];
            reader.copy_to(&mut out).unwrap();
            assert_eq!(out, pattern);
        }
    }

    #[test]
    fn rejects_unsealed_partial_seal_and_wrong_size_fds() {
        // Mühürsüz (MFD_ALLOW_SEALING yok).
        let no_allow = memfd_create(c"no-allow", MemfdFlags::CLOEXEC).unwrap();
        ftruncate(&no_allow, 64).unwrap();
        assert!(matches!(
            ShmRegion::from_fd(no_allow, 64, false),
            Err(ShmError::MissingSeals { .. })
        ));

        // Eksik mühür (yalnız SHRINK).
        let partial =
            memfd_create(c"partial", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).unwrap();
        ftruncate(&partial, 64).unwrap();
        fcntl_add_seals(&partial, SealFlags::SHRINK).unwrap();
        assert!(matches!(
            ShmRegion::from_fd(partial, 64, false),
            Err(ShmError::MissingSeals { .. })
        ));

        // Yanlış boyut.
        let wrong =
            memfd_create(c"wrong", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).unwrap();
        ftruncate(&wrong, 128).unwrap();
        fcntl_add_seals(&wrong, required_seals()).unwrap();
        assert!(matches!(
            ShmRegion::from_fd(wrong, 64, false),
            Err(ShmError::SizeMismatch {
                expected: 64,
                actual: 128
            })
        ));
    }

    #[test]
    fn layout_validation_catches_invalid_dimensions_stride_and_limits() {
        let base = PixelLayout {
            width: 16,
            height: 16,
            stride: 64,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Opaque,
        };
        assert_eq!(validate_layout(&base).unwrap(), 1024);

        assert!(validate_layout(&PixelLayout { width: 0, ..base }).is_err());
        assert!(
            validate_layout(&PixelLayout {
                height: MAX_DIM + 1,
                ..base
            })
            .is_err()
        );
        assert!(validate_layout(&PixelLayout { stride: 63, ..base }).is_err());
        assert!(
            validate_layout(&PixelLayout {
                width: 16384,
                height: 16384,
                stride: 16384 * 4,
                ..base
            })
            .is_err()
        );
        assert!(
            validate_layout(&PixelLayout {
                width: 16384,
                height: 2,
                stride: u32::MAX,
                ..base
            })
            .is_err()
        );
    }
}
