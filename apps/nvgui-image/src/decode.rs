//! Güvenli dosya açma, içerikten biçim tanıma, EXIF yönü, SVG ve animasyon çözme.

use crate::cache::FileStamp;
use gif::{ColorOutput, DecodeOptions, DisposalMethod, MemoryLimit};
use image::codecs::bmp::BmpDecoder;
use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder as ImageWebPDecoder;
use image::metadata::{LoopCount, Orientation};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, Limits};
use image_webp::WebPDecoder as RawWebPDecoder;
use resvg::usvg::{self, ImageHrefResolver, fontdb};
use rustix::fs::{Mode, OFlags, open as unix_open};
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::num::NonZeroU64;
use std::os::unix::fs::FileTypeExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// En büyük izin verilen kaynak dosya boyutu (512 MiB).
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// En büyük izin verilen çözülmüş piksel sayısı (268 megapiksel).
pub const MAX_PIXELS: u64 = 268_000_000;
/// En büyük izin verilen çözülmüş RGBA8 bellek boyutu (1 GiB).
pub const MAX_DECODED_BYTES: u64 = 1024 * 1024 * 1024;
/// Tek eksen için üst güvenlik sınırı.
pub const MAX_SINGLE_DIM: u32 = 65_536;
/// Tüm kareleri RAM'de tutulan animasyonlar için üst bellek bütçesi (64 MiB).
pub const ANIM_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Gömülü SVG `data:` URI için boyut sınırı (16 MiB).
const MAX_DATA_URI_BYTES: usize = 16 * 1024 * 1024;
/// `delay == 0` olduğunda varsayılan kare süresi.
const DEFAULT_FRAME_DELAY: Duration = Duration::from_millis(100);
/// Animasyon CPU kullanımını sınırlayan en kısa kare süresi.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormatKind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Bmp,
    Svg,
}

impl ImageFormatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Svg => "svg",
        }
    }
}

/// Straight (premultiplied olmayan) RGBA8 tek kare raster görüntü.
#[derive(Debug, Clone)]
pub struct RasterImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>,
}

/// Animasyonun tek karesi.
#[derive(Debug, Clone)]
pub struct AnimFrame {
    pub image: RasterImage,
    pub delay: Duration,
}

/// Tüm kareleri bellekte tutulan animasyon.
#[derive(Debug, Clone)]
pub struct AnimatedImage {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<AnimFrame>,
    pub repeat: RepeatPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatPolicy {
    Infinite,
    Finite(u32),
}

/// Ayrıştırılmış SVG ağacı.
#[derive(Debug)]
pub struct SvgDoc {
    pub tree: Arc<usvg::Tree>,
    pub width: f32,
    pub height: f32,
    pub int_width: u32,
    pub int_height: u32,
}

struct GifStream {
    path: PathBuf,
    width: u32,
    height: u32,
    decoder: gif::Decoder<BufReader<File>>,
    non_disposed: Vec<u8>,
}

impl GifStream {
    fn open(path: &Path) -> Result<Self, String> {
        let (file, _) = open_regular_file(path)?;
        let mut opts = DecodeOptions::new();
        opts.set_color_output(ColorOutput::RGBA);
        if let Some(limit) = NonZeroU64::new(MAX_DECODED_BYTES) {
            opts.set_memory_limit(MemoryLimit::Bytes(limit));
        }
        let decoder = opts
            .read_info(BufReader::new(file))
            .map_err(|e| format!("GIF başlığı okunamadı: {e}"))?;
        let width = u32::from(decoder.width());
        let height = u32::from(decoder.height());
        let frame_bytes = check_dimensions(width, height)? as usize;
        Ok(Self {
            path: path.to_path_buf(),
            width,
            height,
            decoder,
            non_disposed: vec![0u8; frame_bytes],
        })
    }

    fn next_frame(&mut self) -> Result<Option<AnimFrame>, String> {
        let Some(frame_info) = self
            .decoder
            .next_frame_info()
            .map_err(|e| format!("GIF karesi okunamadı: {e}"))?
        else {
            return Ok(None);
        };
        let fw = u32::from(frame_info.width);
        let fh = u32::from(frame_info.height);
        let left = u32::from(frame_info.left);
        let top = u32::from(frame_info.top);
        let dispose = frame_info.dispose;
        let delay = normalize_delay(Duration::from_millis(u64::from(frame_info.delay) * 10));

        let buf_len = self.decoder.buffer_size();
        let expected = (fw as usize)
            .checked_mul(fh as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| "GIF kare boyutu taşması".to_owned())?;
        if buf_len != expected || expected as u64 > MAX_DECODED_BYTES {
            return Err("GIF kare tamponu boyutu geçersiz veya sınırı aşıyor".into());
        }
        let mut frame_buf = vec![0u8; expected];
        self.decoder
            .read_into_buffer(&mut frame_buf)
            .map_err(|e| format!("GIF karesi çözülemedi: {e}"))?;

        let canvas_w = self.width as usize;
        let canvas_h = self.height as usize;
        let mut out = self.non_disposed.clone();
        for fy in 0..fh as usize {
            let cy = top as usize + fy;
            if cy >= canvas_h {
                break;
            }
            for fx in 0..fw as usize {
                let cx = left as usize + fx;
                if cx >= canvas_w {
                    break;
                }
                let src_off = (fy * fw as usize + fx) * 4;
                let dst_off = (cy * canvas_w + cx) * 4;
                let mut cur = [
                    frame_buf[src_off],
                    frame_buf[src_off + 1],
                    frame_buf[src_off + 2],
                    frame_buf[src_off + 3],
                ];
                let prev = &mut self.non_disposed[dst_off..dst_off + 4];
                if cur[3] == 0 {
                    cur.copy_from_slice(prev);
                }
                out[dst_off..dst_off + 4].copy_from_slice(&cur);
                match dispose {
                    DisposalMethod::Any | DisposalMethod::Keep => {
                        prev.copy_from_slice(&cur);
                    }
                    DisposalMethod::Background => {
                        prev.copy_from_slice(&[0, 0, 0, 0]);
                    }
                    DisposalMethod::Previous => {}
                }
            }
        }

        Ok(Some(AnimFrame {
            image: RasterImage {
                width: self.width,
                height: self.height,
                pixels: out.into(),
            },
            delay,
        }))
    }
}

enum StreamDecoder {
    Gif(Box<GifStream>),
    Webp {
        decoder: Box<RawWebPDecoder<BufReader<File>>>,
        next_index: u32,
        num_frames: u32,
        has_alpha: bool,
    },
}

/// Belleğe sığmayan büyük GIF/WebP animasyonları için akış çözücü.
pub struct StreamingAnim {
    pub width: u32,
    pub height: u32,
    pub frame_count: usize,
    pub repeat: RepeatPolicy,
    pub current: AnimFrame,
    completed_loops: u32,
    decoder: StreamDecoder,
}

impl std::fmt::Debug for StreamingAnim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingAnim")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("frame_count", &self.frame_count)
            .finish()
    }
}

impl StreamingAnim {
    /// Bir sonraki kareyi akarak çözer. Sonlu döngü bittiyse `Ok(None)` döndürür.
    pub fn advance(&mut self) -> Result<Option<&AnimFrame>, String> {
        let next = catch_unwind(AssertUnwindSafe(|| self.advance_inner()))
            .map_err(|_| "animasyon karesi çözülürken beklenmeyen hata oluştu".to_owned())??;
        if let Some(frame) = next {
            self.current = frame;
            Ok(Some(&self.current))
        } else {
            Ok(None)
        }
    }

    fn advance_inner(&mut self) -> Result<Option<AnimFrame>, String> {
        let repeat = self.repeat;
        let completed_loops = &mut self.completed_loops;
        let mut can_loop = || match repeat {
            RepeatPolicy::Infinite => true,
            RepeatPolicy::Finite(limit) => {
                *completed_loops = completed_loops.saturating_add(1);
                *completed_loops < limit
            }
        };

        match &mut self.decoder {
            StreamDecoder::Gif(gif_stream) => {
                if let Some(frame) = gif_stream.next_frame()? {
                    return Ok(Some(frame));
                }
                if !can_loop() {
                    return Ok(None);
                }
                let mut reopened = GifStream::open(&gif_stream.path)?;
                let Some(first) = reopened.next_frame()? else {
                    return Err("GIF dosyasında kare bulunamadı".into());
                };
                **gif_stream = reopened;
                Ok(Some(first))
            }
            StreamDecoder::Webp {
                decoder,
                next_index,
                num_frames,
                has_alpha,
            } => {
                if *next_index >= *num_frames {
                    if !can_loop() {
                        return Ok(None);
                    }
                    decoder.reset_animation();
                    *next_index = 0;
                }
                let (frame, delay) = read_webp_frame_rgba(decoder, *has_alpha)?;
                *next_index = next_index.saturating_add(1);
                Ok(Some(AnimFrame {
                    image: frame,
                    delay,
                }))
            }
        }
    }
}

/// Önbelleğe alınabilen (static, svg, küçük animasyon) çözülmüş görsel.
#[derive(Debug)]
pub enum DecodedAsset {
    Static(RasterImage),
    Animated(AnimatedImage),
    Svg(SvgDoc),
}

impl DecodedAsset {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Static(img) => (img.width, img.height),
            Self::Animated(anim) => (anim.width, anim.height),
            Self::Svg(svg) => (svg.int_width, svg.int_height),
        }
    }

    pub fn frame_count(&self) -> usize {
        match self {
            Self::Static(_) | Self::Svg(_) => 1,
            Self::Animated(anim) => anim.frames.len().max(1),
        }
    }
}

/// Yüklenen görselin önbellekli veya akış biçimindeki hali.
#[derive(Debug)]
pub enum LoadedPayload {
    Cached(Arc<DecodedAsset>),
    Streaming(Box<StreamingAnim>),
}

impl LoadedPayload {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Cached(asset) => asset.dimensions(),
            Self::Streaming(stream) => (stream.width, stream.height),
        }
    }

    pub fn frame_count(&self) -> usize {
        match self {
            Self::Cached(asset) => asset.frame_count(),
            Self::Streaming(stream) => stream.frame_count.max(1),
        }
    }
}

#[derive(Debug)]
pub struct LoadedImage {
    pub path: PathBuf,
    pub format: ImageFormatKind,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    pub ms: u64,
    pub stamp: FileStamp,
    pub cache_bytes: usize,
    pub payload: LoadedPayload,
}

fn system_fontdb() -> Arc<fontdb::Database> {
    static DB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    Arc::clone(DB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    }))
}

fn safe_svg_options(path: &Path) -> usvg::Options<'static> {
    let base = path.parent().and_then(|p| p.canonicalize().ok());
    let default_data = ImageHrefResolver::default_data_resolver();
    usvg::Options {
        resources_dir: None,
        fontdb: system_fontdb(),
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, opts| {
                if data.len() > MAX_DATA_URI_BYTES {
                    return None;
                }
                default_data(mime, data, opts)
            }),
            // Dış dosya ve ağ kaynaklarını tamamen kapat.
            resolve_string: Box::new(move |href, opts| {
                let base = base.as_ref()?;
                if href.contains(':') || Path::new(href).is_absolute() {
                    return None;
                }
                let path = base.join(href).canonicalize().ok()?;
                if !path.starts_with(base) {
                    return None;
                }
                let (mut f, stamp) = open_regular_file(&path).ok()?;
                if stamp.len > MAX_DATA_URI_BYTES as u64 {
                    return None;
                }
                let bytes = read_capped(&mut f, MAX_DATA_URI_BYTES as u64).ok()?;
                let mime = match detect_format(&bytes)? {
                    ImageFormatKind::Png => "image/png",
                    ImageFormatKind::Jpeg => "image/jpeg",
                    ImageFormatKind::Gif => "image/gif",
                    ImageFormatKind::Webp => "image/webp",
                    ImageFormatKind::Svg => "image/svg+xml",
                    _ => return None,
                };
                (opts.image_href_resolver.resolve_data)(mime, Arc::new(bytes), opts)
            }),
        },
        ..usvg::Options::default()
    }
}

fn normalize_delay(d: Duration) -> Duration {
    if d.is_zero() {
        DEFAULT_FRAME_DELAY
    } else {
        d.max(MIN_FRAME_DELAY)
    }
}

fn check_dimensions(width: u32, height: u32) -> Result<u64, String> {
    if width == 0 || height == 0 {
        return Err("resim boyutları geçersiz (sıfır olamaz)".into());
    }
    if width > MAX_SINGLE_DIM || height > MAX_SINGLE_DIM {
        return Err(format!(
            "resim boyutları sınırı aşıyor: {width}x{height} (en fazla {MAX_SINGLE_DIM})"
        ));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| "resim boyutları hesaplanırken taşma oluştu".to_owned())?;
    if pixels > MAX_PIXELS {
        return Err(format!(
            "resim piksel sayısı sınırı aşıyor: {width}x{height} (en fazla 268 megapiksel)"
        ));
    }
    let rgba_bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| "resim bellek boyutu taşması".to_owned())?;
    if rgba_bytes > MAX_DECODED_BYTES {
        return Err("çözülmüş resim boyutu sınırı aşıyor (en fazla 1 GiB)".into());
    }
    Ok(rgba_bytes)
}

fn decoder_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SINGLE_DIM);
    limits.max_image_height = Some(MAX_SINGLE_DIM);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    limits
}

/// Dosya uzantısına bakmaksızın ham başlık baytlarından biçimi belirler.
pub fn detect_format(bytes: &[u8]) -> Option<ImageFormatKind> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormatKind::Png);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormatKind::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(ImageFormatKind::Gif);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormatKind::Webp);
    }
    if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        return Some(ImageFormatKind::Bmp);
    }
    if looks_like_svg(bytes) {
        return Some(ImageFormatKind::Svg);
    }
    None
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let slice = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let trimmed = slice.trim_ascii_start();
    if trimmed.is_empty() || !trimmed.starts_with(b"<") {
        return false;
    }
    let prefix = &trimmed[..trimmed.len().min(64 * 1024)];
    let lower = prefix.to_ascii_lowercase();
    let mut i = 0;
    while i + 4 <= lower.len() {
        if &lower[i..i + 4] == b"<svg" {
            let next = lower.get(i + 4).copied();
            if matches!(
                next,
                None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
            ) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Dosyayı `/dev`, dizin, FIFO ve 512 MiB sınırlarına karşı güvenli biçimde açar.
pub fn open_regular_file(path: &Path) -> Result<(File, FileStamp), String> {
    if !path.is_absolute() {
        return Err("dosya yolu mutlak olmalı".into());
    }
    if path.starts_with("/dev") {
        return Err("/dev altındaki dosyalar açılamaz".into());
    }

    // `canonicalize` yalnızca `lstat`/`readlink` yapar; `/dev` yolu ve sembolik bağlar `open` öncesi reddedilir.
    let canon = fs::canonicalize(path).map_err(|e| format!("dosya yolu çözülemedi: {e}"))?;
    if canon.starts_with("/dev") {
        return Err("/dev altındaki dosyalar açılamaz".into());
    }

    // `O_NONBLOCK` ile FIFO'da bloklanmadan açıp hemen `fstat` ile tür doğrulanır.
    let owned = unix_open(
        &canon,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("dosya açılamadı: {e}"))?;
    let file = File::from(owned);
    let meta = file
        .metadata()
        .map_err(|e| format!("dosya bilgisi okunamadı: {e}"))?;
    let ft = meta.file_type();
    if ft.is_dir() {
        return Err("dizin bir resim dosyası değil".into());
    }
    if ft.is_fifo() {
        return Err("FIFO dosyaları desteklenmiyor".into());
    }
    if !ft.is_file() {
        return Err("yalnızca normal dosyalar destekleniyor".into());
    }

    if meta.len() > MAX_FILE_BYTES {
        return Err("dosya boyutu sınırı aşıyor (en fazla 512 MiB)".into());
    }
    Ok((file, FileStamp::from_metadata(&meta)))
}

fn read_capped(file: &mut File, max_bytes: u64) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("dosya başa sarılamadı: {e}"))?;
    let mut buf = Vec::new();
    let limit = max_bytes.saturating_add(1);
    file.take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| format!("dosya okunamadı: {e}"))?;
    if buf.len() as u64 > max_bytes {
        return Err("dosya boyutu sınırı aşıyor (en fazla 512 MiB)".into());
    }
    Ok(buf)
}

fn sniff_header(file: &mut File, file_len: u64) -> Result<Option<ImageFormatKind>, String> {
    let want = file_len.min(64 * 1024) as usize;
    let mut head = vec![0u8; want];
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("dosya başa sarılamadı: {e}"))?;
    let mut read_total = 0;
    while read_total < want {
        match file.read(&mut head[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total += n,
            Err(e) => return Err(format!("dosya başlığı okunamadı: {e}")),
        }
    }
    head.truncate(read_total);
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("dosya başa sarılamadı: {e}"))?;
    Ok(detect_format(&head))
}

fn image_frame_to_anim(frame: image::Frame) -> AnimFrame {
    let delay = normalize_delay(frame.delay().into());
    let buf = frame.into_buffer();
    let (width, height) = buf.dimensions();
    let pixels: Arc<[u8]> = buf.into_raw().into();
    AnimFrame {
        image: RasterImage {
            width,
            height,
            pixels,
        },
        delay,
    }
}

fn open_gif_stream(path: &Path) -> Result<(GifStream, AnimFrame), String> {
    let mut stream = GifStream::open(path)?;
    let Some(first) = stream.next_frame()? else {
        return Err("GIF dosyasında kare bulunamadı".into());
    };
    Ok((stream, first))
}

fn read_webp_frame_rgba<R: std::io::BufRead + Seek>(
    decoder: &mut RawWebPDecoder<R>,
    has_alpha: bool,
) -> Result<(RasterImage, Duration), String> {
    let (w, h) = decoder.dimensions();
    check_dimensions(w, h)?;
    let pixels_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "WebP kare boyutu taşması".to_owned())?;
    let (rgba, ms) = if has_alpha {
        let mut buf = vec![0u8; pixels_count * 4];
        let delay_ms = decoder
            .read_frame(&mut buf)
            .map_err(|e| format!("WebP karesi çözülemedi: {e}"))?;
        (buf, delay_ms)
    } else {
        let mut rgb = vec![0u8; pixels_count * 3];
        let delay_ms = decoder
            .read_frame(&mut rgb)
            .map_err(|e| format!("WebP karesi çözülemedi: {e}"))?;
        let mut rgba = Vec::with_capacity(pixels_count * 4);
        for px in rgb.chunks_exact(3) {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        (rgba, delay_ms)
    };
    Ok((
        RasterImage {
            width: w,
            height: h,
            pixels: rgba.into(),
        },
        normalize_delay(Duration::from_millis(u64::from(ms))),
    ))
}

fn map_webp_loop(lc: image_webp::LoopCount) -> RepeatPolicy {
    match lc {
        image_webp::LoopCount::Forever => RepeatPolicy::Infinite,
        image_webp::LoopCount::Times(n) => RepeatPolicy::Finite(u32::from(n.get())),
    }
}

/// GIF akışındaki kare sayısını ve döngü sayısını LZW çözmeden hızlıca sayar.
fn scan_gif_meta(bytes: &[u8]) -> (usize, RepeatPolicy) {
    if bytes.len() < 13 {
        return (0, RepeatPolicy::Infinite);
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        let gct_len = 3usize * (1usize << ((packed & 0x07) + 1));
        pos = pos.saturating_add(gct_len);
    }
    let mut frames = 0usize;
    let mut repeat = RepeatPolicy::Infinite;

    while pos < bytes.len() {
        match bytes[pos] {
            0x3B => break, // Trailer
            0x2C => {
                // Image Descriptor (10 bayt)
                if pos + 10 > bytes.len() {
                    break;
                }
                let local_packed = bytes[pos + 9];
                pos += 10;
                if local_packed & 0x80 != 0 {
                    let lct_len = 3usize * (1usize << ((local_packed & 0x07) + 1));
                    pos = pos.saturating_add(lct_len);
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // LZW minimum code size
                skip_gif_sub_blocks(bytes, &mut pos);
                frames += 1;
            }
            0x21 => {
                // Extension
                if pos + 2 > bytes.len() {
                    break;
                }
                let label = bytes[pos + 1];
                pos += 2;
                if label == 0xFF && pos + 12 <= bytes.len() && bytes[pos] == 11 {
                    let app_id = &bytes[pos + 1..pos + 12];
                    pos += 12;
                    if (app_id == b"NETSCAPE2.0" || app_id == b"ANIMEXTS1.0")
                        && pos + 4 <= bytes.len()
                        && bytes[pos] == 3
                        && bytes[pos + 1] == 1
                    {
                        let count = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
                        repeat = if count == 0 {
                            RepeatPolicy::Infinite
                        } else {
                            RepeatPolicy::Finite(u32::from(count).saturating_add(1))
                        };
                    }
                    skip_gif_sub_blocks(bytes, &mut pos);
                } else {
                    skip_gif_sub_blocks(bytes, &mut pos);
                }
            }
            _ => break,
        }
    }
    (frames, repeat)
}

fn skip_gif_sub_blocks(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() {
        let len = bytes[*pos] as usize;
        *pos += 1;
        if len == 0 {
            break;
        }
        *pos = pos.saturating_add(len);
    }
}

/// Dosya üzerinden LZW çözmeden GIF kare/döngü bilgisini sayar.
fn scan_gif_meta_file(file: &mut File) -> (usize, RepeatPolicy) {
    if file.seek(SeekFrom::Start(0)).is_err() {
        return (0, RepeatPolicy::Infinite);
    }
    let mut r = BufReader::new(file);
    let mut header = [0u8; 13];
    if r.read_exact(&mut header).is_err() {
        return (0, RepeatPolicy::Infinite);
    }
    let packed = header[10];
    if packed & 0x80 != 0 {
        let gct_len = 3u64 * (1u64 << ((packed & 0x07) + 1));
        if r.seek(SeekFrom::Current(gct_len as i64)).is_err() {
            return (0, RepeatPolicy::Infinite);
        }
    }
    let mut frames = 0usize;
    let mut repeat = RepeatPolicy::Infinite;
    let mut tag = [0u8; 1];

    loop {
        if r.read_exact(&mut tag).is_err() {
            break;
        }
        match tag[0] {
            0x3B => break,
            0x2C => {
                let mut desc = [0u8; 9];
                if r.read_exact(&mut desc).is_err() {
                    break;
                }
                if desc[8] & 0x80 != 0 {
                    let lct_len = 3u64 * (1u64 << ((desc[8] & 0x07) + 1));
                    if r.seek(SeekFrom::Current(lct_len as i64)).is_err() {
                        break;
                    }
                }
                if r.seek(SeekFrom::Current(1)).is_err() {
                    break;
                }
                if !skip_gif_sub_blocks_reader(&mut r) {
                    break;
                }
                frames += 1;
            }
            0x21 => {
                let mut label = [0u8; 1];
                if r.read_exact(&mut label).is_err() {
                    break;
                }
                if label[0] == 0xFF {
                    let mut size = [0u8; 1];
                    if r.read_exact(&mut size).is_err() {
                        break;
                    }
                    if size[0] == 11 {
                        let mut app = [0u8; 11];
                        if r.read_exact(&mut app).is_err() {
                            break;
                        }
                        if app == *b"NETSCAPE2.0" || app == *b"ANIMEXTS1.0" {
                            let mut sub_len = [0u8; 1];
                            if r.read_exact(&mut sub_len).is_err() {
                                break;
                            }
                            if sub_len[0] == 3 {
                                let mut payload = [0u8; 3];
                                if r.read_exact(&mut payload).is_err() {
                                    break;
                                }
                                if payload[0] == 1 {
                                    let count = u16::from_le_bytes([payload[1], payload[2]]);
                                    repeat = if count == 0 {
                                        RepeatPolicy::Infinite
                                    } else {
                                        RepeatPolicy::Finite(u32::from(count).saturating_add(1))
                                    };
                                }
                                if !skip_gif_sub_blocks_reader(&mut r) {
                                    break;
                                }
                                continue;
                            } else if sub_len[0] > 0 {
                                if r.seek(SeekFrom::Current(i64::from(sub_len[0]))).is_err() {
                                    break;
                                }
                                if !skip_gif_sub_blocks_reader(&mut r) {
                                    break;
                                }
                                continue;
                            }
                            continue;
                        }
                    } else if size[0] > 0 && r.seek(SeekFrom::Current(i64::from(size[0]))).is_err()
                    {
                        break;
                    }
                }
                if !skip_gif_sub_blocks_reader(&mut r) {
                    break;
                }
            }
            _ => break,
        }
    }
    (frames, repeat)
}

fn skip_gif_sub_blocks_reader<R: Read + Seek>(r: &mut R) -> bool {
    let mut len = [0u8; 1];
    loop {
        if r.read_exact(&mut len).is_err() {
            return false;
        }
        if len[0] == 0 {
            return true;
        }
        if r.seek(SeekFrom::Current(i64::from(len[0]))).is_err() {
            return false;
        }
    }
}

fn decode_static_with_orientation(
    img_result: image::ImageResult<DynamicImage>,
    orientation: Orientation,
    format_name: &str,
) -> Result<(RasterImage, usize), String> {
    let mut img = img_result.map_err(|e| format!("{format_name} çözülemedi: {e}"))?;
    img.apply_orientation(orientation);
    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    let bytes = check_dimensions(width, height)? as usize;
    Ok((
        RasterImage {
            width,
            height,
            pixels: rgba.into_raw().into(),
        },
        bytes,
    ))
}

/// Dosyayı diskten güvenli biçimde çözer. Tüm panikler yakalanıp Türkçe hataya çevrilir.
/// Çözmeden, yalnız başlıktan okunan boyut. SVG için `None`.
pub fn probe_dimensions(path: &Path) -> Result<Option<(u32, u32)>, String> {
    let (mut file, stamp) = open_regular_file(path)?;
    let format = match sniff_header(&mut file, stamp.len)? {
        Some(ImageFormatKind::Png) => image::ImageFormat::Png,
        Some(ImageFormatKind::Jpeg) => image::ImageFormat::Jpeg,
        Some(ImageFormatKind::Webp) => image::ImageFormat::WebP,
        Some(ImageFormatKind::Gif) => image::ImageFormat::Gif,
        Some(ImageFormatKind::Bmp) => image::ImageFormat::Bmp,
        Some(ImageFormatKind::Svg) => return Ok(None),
        None => return Err("desteklenmeyen veya tanınmayan resim biçimi".into()),
    };
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("dosya başa sarılamadı: {e}"))?;
    image::ImageReader::with_format(BufReader::new(file), format)
        .into_dimensions()
        .map(Some)
        .map_err(|e| format!("resim başlığı okunamadı: {e}"))
}

pub fn load_image_from_path(path: &Path) -> Result<LoadedImage, String> {
    let start = Instant::now();
    let res = catch_unwind(AssertUnwindSafe(|| load_inner(path, start)));
    match res {
        Ok(r) => r,
        Err(_) => Err("resim çözülürken beklenmeyen hata oluştu".into()),
    }
}

fn load_inner(path: &Path, start: Instant) -> Result<LoadedImage, String> {
    let (mut file, stamp) = open_regular_file(path)?;
    let Some(format) = sniff_header(&mut file, stamp.len)? else {
        return Err("desteklenmeyen veya tanınmayan resim biçimi".into());
    };

    match format {
        ImageFormatKind::Gif => load_gif(path, &mut file, stamp, start),
        ImageFormatKind::Webp => load_webp(path, &mut file, stamp, start),
        _ => {
            let bytes = read_capped(&mut file, MAX_FILE_BYTES)?;
            load_from_bytes(path, format, &bytes, stamp, start)
        }
    }
}

pub fn load_svg_source(path: &Path, bytes: &[u8]) -> Result<LoadedImage, String> {
    if !path.is_absolute() || bytes.len() as u64 > MAX_FILE_BYTES || bytes.starts_with(&[31, 139]) {
        return Err("SVG kaynağı geçersiz".into());
    }
    let stamp = FileStamp {
        len: bytes.len() as u64,
        modified: None,
    };
    catch_unwind(AssertUnwindSafe(|| {
        load_from_bytes(path, ImageFormatKind::Svg, bytes, stamp, Instant::now())
    }))
    .map_err(|_| "SVG ayrıştırılamadı".to_owned())?
}

fn load_from_bytes(
    path: &Path,
    format: ImageFormatKind,
    bytes: &[u8],
    stamp: FileStamp,
    start: Instant,
) -> Result<LoadedImage, String> {
    match format {
        ImageFormatKind::Png => {
            let limits = decoder_limits();
            let mut dec = PngDecoder::with_limits(Cursor::new(bytes), limits.clone())
                .map_err(|e| format!("PNG başlığı okunamadı: {e}"))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            let ori = dec.orientation().unwrap_or(Orientation::NoTransforms);
            let (img, cache_bytes) =
                decode_static_with_orientation(DynamicImage::from_decoder(dec), ori, "PNG")?;
            Ok(LoadedImage {
                path: path.to_path_buf(),
                format,
                width: img.width,
                height: img.height,
                frames: 1,
                ms: start.elapsed().as_millis() as u64,
                stamp,
                cache_bytes,
                payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Static(img))),
            })
        }
        ImageFormatKind::Jpeg => {
            let mut dec = JpegDecoder::new(Cursor::new(bytes))
                .map_err(|e| format!("JPEG başlığı okunamadı: {e}"))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            dec.set_limits(decoder_limits())
                .map_err(|e| format!("JPEG sınırları ayarlanamadı: {e}"))?;
            let ori = dec.orientation().unwrap_or(Orientation::NoTransforms);
            let (img, cache_bytes) =
                decode_static_with_orientation(DynamicImage::from_decoder(dec), ori, "JPEG")?;
            Ok(LoadedImage {
                path: path.to_path_buf(),
                format,
                width: img.width,
                height: img.height,
                frames: 1,
                ms: start.elapsed().as_millis() as u64,
                stamp,
                cache_bytes,
                payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Static(img))),
            })
        }
        ImageFormatKind::Bmp => {
            let mut dec = BmpDecoder::new(Cursor::new(bytes))
                .map_err(|e| format!("BMP başlığı okunamadı: {e}"))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            dec.set_limits(decoder_limits())
                .map_err(|e| format!("BMP sınırları ayarlanamadı: {e}"))?;
            let (img, cache_bytes) = decode_static_with_orientation(
                DynamicImage::from_decoder(dec),
                Orientation::NoTransforms,
                "BMP",
            )?;
            Ok(LoadedImage {
                path: path.to_path_buf(),
                format,
                width: img.width,
                height: img.height,
                frames: 1,
                ms: start.elapsed().as_millis() as u64,
                stamp,
                cache_bytes,
                payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Static(img))),
            })
        }
        ImageFormatKind::Svg => {
            let opts = safe_svg_options(path);
            let tree = usvg::Tree::from_data(bytes, &opts).map_err(|e| match e {
                usvg::Error::ParsingFailed(ref xml) => format!(
                    "SVG satır {}: XML geçersiz (sütun {})",
                    xml.pos().row,
                    xml.pos().col
                ),
                _ => format!("SVG satır 1: {e}"),
            })?;
            let sz = tree.size();
            let width = sz.width();
            let height = sz.height();
            if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
                return Err("SVG boyutları geçersiz".into());
            }
            let int_width = width.round().clamp(1.0, u32::MAX as f32) as u32;
            let int_height = height.round().clamp(1.0, u32::MAX as f32) as u32;
            check_dimensions(int_width, int_height)?;
            let cache_bytes = bytes.len().max(64 * 1024);
            Ok(LoadedImage {
                path: path.to_path_buf(),
                format,
                width: int_width,
                height: int_height,
                frames: 1,
                ms: start.elapsed().as_millis() as u64,
                stamp,
                cache_bytes,
                payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Svg(SvgDoc {
                    tree: Arc::new(tree),
                    width,
                    height,
                    int_width,
                    int_height,
                }))),
            })
        }
        ImageFormatKind::Gif | ImageFormatKind::Webp => {
            unreachable!("GIF ve WebP ayrı işlenir")
        }
    }
}

fn load_gif(
    path: &Path,
    file: &mut File,
    stamp: FileStamp,
    start: Instant,
) -> Result<LoadedImage, String> {
    let (frame_count, repeat_hint) = scan_gif_meta_file(file);
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("dosya başa sarılamadı: {e}"))?;

    let mut dec = GifDecoder::new(BufReader::new(&*file))
        .map_err(|e| format!("GIF başlığı okunamadı: {e}"))?;
    let (w, h) = dec.dimensions();
    let frame_bytes = check_dimensions(w, h)? as usize;
    dec.set_limits(decoder_limits())
        .map_err(|e| format!("GIF sınırları ayarlanamadı: {e}"))?;

    let repeat = match dec.loop_count() {
        LoopCount::Infinite => RepeatPolicy::Infinite,
        LoopCount::Finite(n) => RepeatPolicy::Finite(n.get().saturating_add(1)),
    };
    let repeat = match repeat_hint {
        RepeatPolicy::Finite(_) => repeat_hint,
        RepeatPolicy::Infinite => repeat,
    };

    let estimated = frame_bytes.saturating_mul(frame_count.max(1));
    if frame_count > 1 && estimated > ANIM_CACHE_BUDGET_BYTES {
        drop(dec);
        let (stream, current) = open_gif_stream(path)?;
        return Ok(LoadedImage {
            path: path.to_path_buf(),
            format: ImageFormatKind::Gif,
            width: w,
            height: h,
            frames: frame_count,
            ms: start.elapsed().as_millis() as u64,
            stamp,
            cache_bytes: 0,
            payload: LoadedPayload::Streaming(Box::new(StreamingAnim {
                width: w,
                height: h,
                frame_count,
                repeat,
                current,
                completed_loops: 0,
                decoder: StreamDecoder::Gif(Box::new(stream)),
            })),
        });
    }

    // Küçük veya tek kareli GIF: tüm kareleri bellekte tut.
    let bytes = read_capped(file, MAX_FILE_BYTES)?;
    let (exact_hint, _) = scan_gif_meta(&bytes);
    let mut mem_dec =
        GifDecoder::new(Cursor::new(bytes)).map_err(|e| format!("GIF başlığı okunamadı: {e}"))?;
    mem_dec
        .set_limits(decoder_limits())
        .map_err(|e| format!("GIF sınırları ayarlanamadı: {e}"))?;
    let mut frames = Vec::with_capacity(exact_hint.clamp(1, 64));
    let mut total_bytes = 0usize;
    for res in mem_dec.into_frames() {
        let frame = res.map_err(|e| format!("GIF karesi çözülemedi: {e}"))?;
        let anim = image_frame_to_anim(frame);
        total_bytes = total_bytes.saturating_add(anim.image.pixels.len());
        frames.push(anim);
        if total_bytes > ANIM_CACHE_BUDGET_BYTES && frames.len() > 1 {
            // Tahmin aşıldıysa akış kipine geç.
            drop(frames);
            let (stream, current) = open_gif_stream(path)?;
            let count = exact_hint.max(frame_count).max(2);
            return Ok(LoadedImage {
                path: path.to_path_buf(),
                format: ImageFormatKind::Gif,
                width: w,
                height: h,
                frames: count,
                ms: start.elapsed().as_millis() as u64,
                stamp,
                cache_bytes: 0,
                payload: LoadedPayload::Streaming(Box::new(StreamingAnim {
                    width: w,
                    height: h,
                    frame_count: count,
                    repeat,
                    current,
                    completed_loops: 0,
                    decoder: StreamDecoder::Gif(Box::new(stream)),
                })),
            });
        }
    }
    if frames.is_empty() {
        return Err("GIF dosyasında kare bulunamadı".into());
    }
    if frames.len() == 1 {
        let single = frames.pop().unwrap_or_else(|| unreachable!());
        return Ok(LoadedImage {
            path: path.to_path_buf(),
            format: ImageFormatKind::Gif,
            width: single.image.width,
            height: single.image.height,
            frames: 1,
            ms: start.elapsed().as_millis() as u64,
            stamp,
            cache_bytes: single.image.pixels.len(),
            payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Static(single.image))),
        });
    }
    let count = frames.len();
    Ok(LoadedImage {
        path: path.to_path_buf(),
        format: ImageFormatKind::Gif,
        width: w,
        height: h,
        frames: count,
        ms: start.elapsed().as_millis() as u64,
        stamp,
        cache_bytes: total_bytes,
        payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Animated(AnimatedImage {
            width: w,
            height: h,
            frames,
            repeat,
        }))),
    })
}

fn load_webp(
    path: &Path,
    file: &mut File,
    stamp: FileStamp,
    start: Instant,
) -> Result<LoadedImage, String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("dosya başa sarılamadı: {e}"))?;
    let mut raw_dec = RawWebPDecoder::new(BufReader::new(
        file.try_clone()
            .map_err(|e| format!("dosya kopyalanamadı: {e}"))?,
    ))
    .map_err(|e| format!("WebP başlığı okunamadı: {e}"))?;
    let (w, h) = raw_dec.dimensions();
    let frame_bytes = check_dimensions(w, h)? as usize;

    if !raw_dec.is_animated() {
        let bytes = read_capped(file, MAX_FILE_BYTES)?;
        let mut dec = ImageWebPDecoder::new(Cursor::new(bytes))
            .map_err(|e| format!("WebP başlığı okunamadı: {e}"))?;
        let ori = dec.orientation().unwrap_or(Orientation::NoTransforms);
        let (img, cache_bytes) =
            decode_static_with_orientation(DynamicImage::from_decoder(dec), ori, "WebP")?;
        return Ok(LoadedImage {
            path: path.to_path_buf(),
            format: ImageFormatKind::Webp,
            width: img.width,
            height: img.height,
            frames: 1,
            ms: start.elapsed().as_millis() as u64,
            stamp,
            cache_bytes,
            payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Static(img))),
        });
    }

    let num_frames = raw_dec.num_frames();
    if num_frames == 0 {
        return Err("WebP dosyasında kare bulunamadı".into());
    }
    let has_alpha = raw_dec.has_alpha();
    let repeat = map_webp_loop(raw_dec.loop_count());
    let estimated = frame_bytes.saturating_mul(num_frames as usize);

    if num_frames > 1 && estimated > ANIM_CACHE_BUDGET_BYTES {
        let (first_img, first_delay) = read_webp_frame_rgba(&mut raw_dec, has_alpha)?;
        return Ok(LoadedImage {
            path: path.to_path_buf(),
            format: ImageFormatKind::Webp,
            width: w,
            height: h,
            frames: num_frames as usize,
            ms: start.elapsed().as_millis() as u64,
            stamp,
            cache_bytes: 0,
            payload: LoadedPayload::Streaming(Box::new(StreamingAnim {
                width: w,
                height: h,
                frame_count: num_frames as usize,
                repeat,
                current: AnimFrame {
                    image: first_img,
                    delay: first_delay,
                },
                completed_loops: 0,
                decoder: StreamDecoder::Webp {
                    decoder: Box::new(raw_dec),
                    next_index: 1,
                    num_frames,
                    has_alpha,
                },
            })),
        });
    }

    let mut frames = Vec::with_capacity((num_frames as usize).min(256));
    let mut total_bytes = 0usize;
    for _ in 0..num_frames {
        let (img, delay) = read_webp_frame_rgba(&mut raw_dec, has_alpha)?;
        total_bytes = total_bytes.saturating_add(img.pixels.len());
        frames.push(AnimFrame { image: img, delay });
    }
    if frames.len() == 1 {
        let single = frames.pop().unwrap_or_else(|| unreachable!());
        return Ok(LoadedImage {
            path: path.to_path_buf(),
            format: ImageFormatKind::Webp,
            width: single.image.width,
            height: single.image.height,
            frames: 1,
            ms: start.elapsed().as_millis() as u64,
            stamp,
            cache_bytes: single.image.pixels.len(),
            payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Static(single.image))),
        });
    }
    let count = frames.len();
    Ok(LoadedImage {
        path: path.to_path_buf(),
        format: ImageFormatKind::Webp,
        width: w,
        height: h,
        frames: count,
        ms: start.elapsed().as_millis() as u64,
        stamp,
        cache_bytes: total_bytes,
        payload: LoadedPayload::Cached(Arc::new(DecodedAsset::Animated(AnimatedImage {
            width: w,
            height: h,
            frames,
            repeat,
        }))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disposal_gif_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GIF89a");
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&[0x91, 0, 0]);
        out.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0]);

        let push_frame = |buf: &mut Vec<u8>, dispose: u8, tr: Option<u8>, p: u32| {
            buf.extend_from_slice(&[0x21, 0xF9, 4, (dispose << 2) | u8::from(tr.is_some())]);
            buf.extend_from_slice(&10u16.to_le_bytes());
            buf.extend_from_slice(&[tr.unwrap_or(0), 0]);
            buf.push(0x2C);
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&2u16.to_le_bytes());
            buf.extend_from_slice(&2u16.to_le_bytes());
            buf.extend_from_slice(&[0, 2]);
            let codes = [4u32, p, 4, p, 4, p, 4, p, 5];
            let mut bits = 0u32;
            for (i, c) in codes.iter().enumerate() {
                bits |= c << (i * 3);
            }
            buf.push(4);
            buf.extend_from_slice(&bits.to_le_bytes());
            buf.push(0);
        };

        push_frame(&mut out, 1, None, 0); // kırmızı, Keep
        push_frame(&mut out, 3, None, 1); // yeşil, Previous
        push_frame(&mut out, 2, Some(3), 3); // saydam -> kırmızı görünür, Background
        push_frame(&mut out, 1, Some(3), 3); // saydam -> Background sonrası şeffaf kalır
        out.push(0x3B);
        out
    }

    #[test]
    fn gif_stream_matches_disposal_rules() {
        let dir = std::env::temp_dir().join(format!("nvgui-image-stream-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stream.gif");
        fs::write(&path, disposal_gif_bytes()).unwrap();

        let mut stream = GifStream::open(&path).unwrap();
        let f0 = stream.next_frame().unwrap().unwrap();
        let f1 = stream.next_frame().unwrap().unwrap();
        let f2 = stream.next_frame().unwrap().unwrap();
        let f3 = stream.next_frame().unwrap().unwrap();
        assert!(stream.next_frame().unwrap().is_none());

        assert_eq!(&f0.image.pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&f1.image.pixels[..4], &[0, 255, 0, 255]);
        assert_eq!(&f2.image.pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&f3.image.pixels[..4], &[0, 0, 0, 0]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_format_recognizes_svg_with_bom_and_xml_prolog() {
        let svg =
            b"\xEF\xBB\xBF<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";
        assert_eq!(detect_format(svg), Some(ImageFormatKind::Svg));
        assert_eq!(detect_format(b"<html><body>hello</body></html>"), None);
    }

    #[test]
    fn open_regular_file_rejects_dev_traversal_and_symlink() {
        let traversal = Path::new("/tmp/../dev/zero");
        let err = open_regular_file(traversal).unwrap_err();
        assert!(err.contains("/dev"), "beklenmeyen hata: {err}");

        let dir = std::env::temp_dir().join(format!("nvgui-image-dev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let link = dir.join("zero.png");
        let created = std::os::unix::fs::symlink("/dev/zero", &link);
        let res = created.map(|()| open_regular_file(&link));
        let _ = fs::remove_dir_all(&dir);
        let err = res.unwrap().unwrap_err();
        assert!(err.contains("/dev"), "beklenmeyen hata: {err}");
    }
}
