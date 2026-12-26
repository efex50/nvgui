use image::codecs::bmp::BmpEncoder;
use image::codecs::gif::GifEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};
use nvgui_core::frame::PixelLayout;
use nvgui_core::geometry::Size;
use nvgui_core::id::{SurfaceId, SurfaceRef};
use nvgui_image::cache::{CACHE_MAX_BYTES, FileStamp, ImageCache};
use nvgui_image::decode::{DecodedAsset, ImageFormatKind, LoadedPayload, load_image_from_path};
use nvgui_image::render::{BG_COLOR, CHECKER_DARK, CHECKER_LIGHT, Renderer, composite_premul_over};
use nvgui_image::view::ImageRect;
use nvgui_image::worker::DecodeWorker;
use nvgui_ipc::PROTOCOL_VERSION;
use nvgui_ipc::canvas::{Lease, ToProducer, ToServer};
use nvgui_ipc::shm::ShmRegion;
use nvgui_ipc::wire::{self, FrameReader};
use rmpv::Value;
use std::fs;
use std::io::Cursor;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("nvgui-image-test-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn solid_rgba(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
    let mut buf = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        buf.extend_from_slice(&color);
    }
    buf
}

fn solid_rgb(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let mut buf = Vec::with_capacity((w * h * 3) as usize);
    for _ in 0..(w * h) {
        buf.extend_from_slice(&color);
    }
    buf
}

fn first_pixel(asset: &DecodedAsset) -> [u8; 4] {
    match asset {
        DecodedAsset::Static(img) => [img.pixels[0], img.pixels[1], img.pixels[2], img.pixels[3]],
        DecodedAsset::Animated(anim) => {
            let p = &anim.frames[0].image.pixels;
            [p[0], p[1], p[2], p[3]]
        }
        DecodedAsset::Svg(_) => panic!("raster bekleniyordu"),
    }
}

fn expect_close(actual: [u8; 4], expected: [u8; 4], tol: u8) {
    for i in 0..4 {
        let diff = actual[i].abs_diff(expected[i]);
        assert!(
            diff <= tol,
            "piksel uyumsuzluğu kanal {i}: beklenen {expected:?}, gelen {actual:?} (tolerans {tol})"
        );
    }
}

#[test]
fn five_formats_decode_correct_color_ignoring_extension() {
    let dir = TempDir::new("formats");
    let color_rgb = [220u8, 40, 60];
    let color_rgba = [220u8, 40, 60, 255];

    // 1. PNG (yanlış uzantı: .txt)
    let png_path = dir.join("a.txt");
    {
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(&solid_rgba(8, 8, color_rgba), 8, 8, ColorType::Rgba8.into())
            .unwrap();
        fs::write(&png_path, out).unwrap();
    }

    // 2. JPEG (yanlış uzantı: .png)
    let jpg_path = dir.join("b.png");
    {
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 95)
            .write_image(&solid_rgb(8, 8, color_rgb), 8, 8, ColorType::Rgb8.into())
            .unwrap();
        fs::write(&jpg_path, out).unwrap();
    }

    // 3. WebP (yanlış uzantı: .bin)
    let webp_path = dir.join("c.bin");
    {
        let mut out = Vec::new();
        WebPEncoder::new_lossless(&mut out)
            .write_image(&solid_rgba(8, 8, color_rgba), 8, 8, ColorType::Rgba8.into())
            .unwrap();
        fs::write(&webp_path, out).unwrap();
    }

    // 4. GIF (yanlış uzantı: .jpg)
    let gif_path = dir.join("d.jpg");
    {
        let mut out = Vec::new();
        let img = RgbaImage::from_pixel(8, 8, Rgba(color_rgba));
        GifEncoder::new(&mut out)
            .encode_frame(image::Frame::new(img))
            .unwrap();
        fs::write(&gif_path, out).unwrap();
    }

    // 5. BMP (yanlış uzantı: .webp)
    let bmp_path = dir.join("e.webp");
    {
        let mut out = Vec::new();
        BmpEncoder::new(&mut out)
            .write_image(&solid_rgb(8, 8, color_rgb), 8, 8, ColorType::Rgb8.into())
            .unwrap();
        fs::write(&bmp_path, out).unwrap();
    }

    let cases = [
        (&png_path, ImageFormatKind::Png, 0),
        (&jpg_path, ImageFormatKind::Jpeg, 12),
        (&webp_path, ImageFormatKind::Webp, 0),
        (&gif_path, ImageFormatKind::Gif, 6),
        (&bmp_path, ImageFormatKind::Bmp, 0),
    ];

    for (path, expected_fmt, tol) in cases {
        let loaded = load_image_from_path(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        assert_eq!(loaded.format, expected_fmt);
        assert_eq!((loaded.width, loaded.height), (8, 8));
        let LoadedPayload::Cached(asset) = loaded.payload else {
            panic!("önbellekli payload bekleniyordu");
        };
        expect_close(first_pixel(&asset), color_rgba, tol);
    }
}

/// Minimal JPEG içerisine little-endian EXIF Orientation etiketi taşıyan APP1 segmenti ekler.
fn inject_jpeg_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    assert!(jpeg.starts_with(&[0xFF, 0xD8]));
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II"); // little-endian
    tiff.extend_from_slice(&42u16.to_le_bytes()); // magic
    tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
    tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
    tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation tag
    tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_le_bytes()); // count
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]); // padding
    tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD

    let mut payload = Vec::new();
    payload.extend_from_slice(b"Exif\0\0");
    payload.extend_from_slice(&tiff);
    let seg_len = (payload.len() + 2) as u16;

    let mut out = Vec::with_capacity(jpeg.len() + payload.len() + 4);
    out.extend_from_slice(&[0xFF, 0xD8]); // SOI
    out.extend_from_slice(&[0xFF, 0xE1]); // APP1
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn make_quad_rgb(w: u32, h: u32) -> Vec<u8> {
    // Sol üst: kırmızı, Sağ üst: yeşil, Sol alt: mavi, Sağ alt: sarı.
    let mut buf = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let color = match (x < w / 2, y < h / 2) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 255, 0],
                (true, false) => [0, 0, 255],
                (false, false) => [255, 255, 0],
            };
            buf.extend_from_slice(&color);
        }
    }
    buf
}

fn px_at(img: &nvgui_image::decode::RasterImage, x: u32, y: u32) -> [u8; 4] {
    let off = ((y * img.width + x) * 4) as usize;
    [
        img.pixels[off],
        img.pixels[off + 1],
        img.pixels[off + 2],
        img.pixels[off + 3],
    ]
}

#[test]
fn exif_orientation_6_and_8_rotate_dimensions_and_corners() {
    let dir = TempDir::new("exif");
    let mut base_jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut base_jpeg, 98)
        .write_image(&make_quad_rgb(32, 16), 32, 16, ColorType::Rgb8.into())
        .unwrap();

    // Orientation 6: 90° saat yönünde -> 16x32
    // Yeni sol üst = eski sol alt (mavi)
    // Yeni sağ üst = eski sol üst (kırmızı)
    // Yeni sol alt = eski sağ alt (sarı)
    // Yeni sağ alt = eski sağ üst (yeşil)
    let p6 = dir.join("o6.jpg");
    fs::write(&p6, inject_jpeg_exif_orientation(&base_jpeg, 6)).unwrap();
    let l6 = load_image_from_path(&p6).unwrap();
    assert_eq!((l6.width, l6.height), (16, 32));
    let LoadedPayload::Cached(a6) = l6.payload else {
        panic!("static bekleniyordu");
    };
    let DecodedAsset::Static(img6) = a6.as_ref() else {
        panic!("static bekleniyordu");
    };
    expect_close(px_at(img6, 2, 2), [0, 0, 255, 255], 15);
    expect_close(px_at(img6, 13, 2), [255, 0, 0, 255], 15);
    expect_close(px_at(img6, 2, 29), [255, 255, 0, 255], 15);
    expect_close(px_at(img6, 13, 29), [0, 255, 0, 255], 15);

    // Orientation 8: 270° saat yönünde (90° CCW) -> 16x32
    // Yeni sol üst = eski sağ üst (yeşil)
    // Yeni sağ üst = eski sağ alt (sarı)
    // Yeni sol alt = eski sol üst (kırmızı)
    // Yeni sağ alt = eski sol alt (mavi)
    let p8 = dir.join("o8.jpg");
    fs::write(&p8, inject_jpeg_exif_orientation(&base_jpeg, 8)).unwrap();
    let l8 = load_image_from_path(&p8).unwrap();
    assert_eq!((l8.width, l8.height), (16, 32));
    let LoadedPayload::Cached(a8) = l8.payload else {
        panic!("static bekleniyordu");
    };
    let DecodedAsset::Static(img8) = a8.as_ref() else {
        panic!("static bekleniyordu");
    };
    expect_close(px_at(img8, 2, 2), [0, 255, 0, 255], 15);
    expect_close(px_at(img8, 13, 2), [255, 255, 0, 255], 15);
    expect_close(px_at(img8, 2, 29), [255, 0, 0, 255], 15);
    expect_close(px_at(img8, 13, 29), [0, 0, 255, 255], 15);
}

#[test]
fn translucent_pixels_blend_premultiplied_over_checkerboard() {
    let dir = TempDir::new("alpha");
    let path = dir.join("alpha.png");
    let mut pixels = vec![0u8; 24 * 24 * 4];
    for y in 0..24u32 {
        for x in 0..24u32 {
            let off = ((y * 24 + x) * 4) as usize;
            if y < 12 {
                // Üst yarı tamamen saydam.
                pixels[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                // Alt yarı yarı saydam kırmızı.
                pixels[off..off + 4].copy_from_slice(&[255, 0, 0, 128]);
            }
        }
    }
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(&pixels, 24, 24, ColorType::Rgba8.into())
        .unwrap();
    fs::write(&path, out).unwrap();

    let loaded = load_image_from_path(&path).unwrap();
    let LoadedPayload::Cached(asset) = loaded.payload else {
        panic!("static");
    };
    let DecodedAsset::Static(img) = asset.as_ref() else {
        panic!("static");
    };
    let mut renderer = Renderer::new();
    let win = Size {
        width: 24,
        height: 24,
    };
    let rect = ImageRect {
        origin_x: 0.0,
        origin_y: 0.0,
        drawn_w: 24.0,
        drawn_h: 24.0,
        scale: 1.0,
    };
    let mut buf = vec![0u8; 24 * 24 * 4];
    renderer.render_raster(img, rect, win, &mut buf, 24 * 4);

    let sample = |x: usize, y: usize| {
        let o = (y * 24 + x) * 4;
        [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
    };

    // Üst yarıda dama deseni açık/koyu kareleri.
    assert_eq!(sample(2, 2), CHECKER_LIGHT);
    assert_eq!(sample(14, 2), CHECKER_DARK);

    // Alt yarıda yarı saydam kırmızı premultiplied `over` dama.
    let premul_red = [((255u32 * 128 + 127) / 255) as u8, 0, 0, 128];
    assert_eq!(
        sample(2, 14),
        composite_premul_over(premul_red, CHECKER_DARK)
    );
    assert_eq!(
        sample(14, 14),
        composite_premul_over(premul_red, CHECKER_LIGHT)
    );
    assert_ne!(sample(2, 14), sample(14, 14));
    // Tüm çıktı opak olmalı.
    assert!(buf.chunks_exact(4).all(|px| px[3] == 255));
}

#[test]
fn corrupt_truncated_oversized_dir_dev_and_fifo_return_errors() {
    let dir = TempDir::new("errors");

    // 1. Bozuk veri
    let corrupt = dir.join("corrupt.png");
    fs::write(&corrupt, b"bu kesinlikle resim degil").unwrap();
    assert!(load_image_from_path(&corrupt).is_err());

    // 2. Kırpılmış PNG
    let trunc = dir.join("trunc.png");
    let mut valid_png = Vec::new();
    PngEncoder::new(&mut valid_png)
        .write_image(
            &solid_rgba(16, 16, [10, 20, 30, 255]),
            16,
            16,
            ColorType::Rgba8.into(),
        )
        .unwrap();
    fs::write(&trunc, &valid_png[..valid_png.len() / 2]).unwrap();
    assert!(load_image_from_path(&trunc).is_err());

    // 3. Dev boyutlu PNG başlığı (20000x20000 = 400 MP > 268 MP)
    let huge_png = dir.join("huge.png");
    let mut fake_png = Vec::new();
    fake_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    fake_png.extend_from_slice(&13u32.to_be_bytes());
    fake_png.extend_from_slice(b"IHDR");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&20_000u32.to_be_bytes());
    ihdr.extend_from_slice(&20_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    fake_png.extend_from_slice(&ihdr);
    // CRC (yanlış olsa da veya doğru olsa da başlık boyut sınırı reddetmeli)
    fake_png.extend_from_slice(&0u32.to_be_bytes());
    fs::write(&huge_png, fake_png).unwrap();
    assert!(load_image_from_path(&huge_png).is_err());

    // 4. Dev boyutlu GIF başlığı (20000x20000)
    let huge_gif = dir.join("huge.gif");
    let mut fake_gif = Vec::new();
    fake_gif.extend_from_slice(b"GIF89a");
    fake_gif.extend_from_slice(&20_000u16.to_le_bytes());
    fake_gif.extend_from_slice(&20_000u16.to_le_bytes());
    fake_gif.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0x3B]);
    fs::write(&huge_gif, fake_gif).unwrap();
    assert!(load_image_from_path(&huge_gif).is_err());

    // 5. Dev boyutlu BMP başlığı (30000x30000)
    let huge_bmp = dir.join("huge.bmp");
    let mut fake_bmp = vec![0u8; 54];
    fake_bmp[0..2].copy_from_slice(b"BM");
    fake_bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    fake_bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    fake_bmp[18..22].copy_from_slice(&30_000i32.to_le_bytes());
    fake_bmp[22..26].copy_from_slice(&30_000i32.to_le_bytes());
    fake_bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    fake_bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    fs::write(&huge_bmp, fake_bmp).unwrap();
    assert!(load_image_from_path(&huge_bmp).is_err());

    // 6. Dizin ve /dev/null
    assert!(load_image_from_path(&dir.path).is_err());
    assert!(load_image_from_path(Path::new("/dev/null")).is_err());

    // 7. FIFO bloklamadan hata döndürmeli
    let fifo = dir.join("pipe.png");
    let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success());
    let start = Instant::now();
    assert!(load_image_from_path(&fifo).is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn rapid_fifty_opens_deliver_only_latest() {
    let dir = TempDir::new("rapid50");
    let mut paths = Vec::new();
    for i in 0..50u8 {
        let p = dir.join(&format!("img_{i:02}.png"));
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(
                &solid_rgba(32, 32, [i * 5, 100, 200, 255]),
                32,
                32,
                ColorType::Rgba8.into(),
            )
            .unwrap();
        fs::write(&p, out).unwrap();
        paths.push(p);
    }

    let mut worker = DecodeWorker::spawn(CACHE_MAX_BYTES);
    let mut last_seq = 0;
    for (idx, p) in paths.iter().enumerate() {
        last_seq = worker.submit((idx + 1) as u64, p.clone());
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = None;
    while Instant::now() < deadline {
        if let Some(outcome) = worker.recv_timeout(Duration::from_millis(50)) {
            got = Some(outcome);
            if !worker.has_pending() {
                break;
            }
        }
    }
    let last = got.expect("sonuç bekleniyordu");
    assert_eq!(last.seq, last_seq);
    assert_eq!(last.client_id, 50);
    let loaded = last.result.unwrap();
    let LoadedPayload::Cached(asset) = loaded.payload else {
        panic!("static");
    };
    assert_eq!(first_pixel(&asset), [49 * 5, 100, 200, 255]);
}

/// 2x2 GIF89a üretici (3 renk paleti + isteğe bağlı transparent index + dispose).
fn build_disposal_gif() -> Vec<u8> {
    // Palet: 0 = kırmızı, 1 = yeşil, 2 = mavi, 3 = siyah
    let mut out = Vec::new();
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&2u16.to_le_bytes()); // width = 2
    out.extend_from_slice(&2u16.to_le_bytes()); // height = 2
    out.push(0x91); // GCT flag=1, color res=1, sort=0, size=1 (4 colors)
    out.push(0); // bg index
    out.push(0); // pixel aspect
    // GCT: 4 x RGB
    out.extend_from_slice(&[255, 0, 0]); // 0: kırmızı
    out.extend_from_slice(&[0, 255, 0]); // 1: yeşil
    out.extend_from_slice(&[0, 0, 255]); // 2: mavi
    out.extend_from_slice(&[0, 0, 0]); // 3: siyah

    let push_gce = |buf: &mut Vec<u8>, dispose: u8, transparent_idx: Option<u8>, delay_cs: u16| {
        buf.push(0x21);
        buf.push(0xF9);
        buf.push(4);
        let packed = (dispose << 2) | u8::from(transparent_idx.is_some());
        buf.push(packed);
        buf.extend_from_slice(&delay_cs.to_le_bytes());
        buf.push(transparent_idx.unwrap_or(0));
        buf.push(0);
    };

    // LZW min code size = 2; tek-piksel renkler için clear=4, semboller 0..3, EOI=5 (3 bit paket).
    let push_image_2x2 = |buf: &mut Vec<u8>, pixels: [u8; 4]| {
        buf.push(0x2C);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.push(0); // no LCT
        buf.push(2); // LZW min code size
        // 3-bit LSB-first stream: her piksel sonrası clear=4 ile kod genişliği hep 3 bit kalır.
        let codes = [
            4u32,
            u32::from(pixels[0]),
            4,
            u32::from(pixels[1]),
            4,
            u32::from(pixels[2]),
            4,
            u32::from(pixels[3]),
            5,
        ];
        let mut bits = 0u32;
        for (i, c) in codes.iter().enumerate() {
            bits |= c << (i * 3);
        }
        buf.push(4);
        buf.extend_from_slice(&bits.to_le_bytes());
        buf.push(0); // block terminator
    };

    // Kare 0: tam kırmızı, dispose = 1 (Keep)
    push_gce(&mut out, 1, None, 10);
    push_image_2x2(&mut out, [0, 0, 0, 0]);
    // Kare 1: tam yeşil, dispose = 3 (Previous -> kare 0'ın kırmızısına döner)
    push_gce(&mut out, 3, None, 10);
    push_image_2x2(&mut out, [1, 1, 1, 1]);
    // Kare 2: tam şeffaf (index 3), dispose = 2 (Background -> şeffafa temizlenir)
    push_gce(&mut out, 2, Some(3), 10);
    push_image_2x2(&mut out, [3, 3, 3, 3]);
    // Kare 3: tam şeffaf (index 3), dispose = 1 (Keep) -> Background sonrası saydam kalmalı!
    push_gce(&mut out, 1, Some(3), 10);
    push_image_2x2(&mut out, [3, 3, 3, 3]);

    out.push(0x3B); // Trailer
    out
}

#[test]
fn gif_disposal_keep_previous_and_background_work() {
    let dir = TempDir::new("gif-dispose");
    let path = dir.join("dispose.gif");
    fs::write(&path, build_disposal_gif()).unwrap();

    let loaded = load_image_from_path(&path).unwrap();
    assert_eq!(loaded.format, ImageFormatKind::Gif);
    assert_eq!(loaded.frames, 4);
    let LoadedPayload::Cached(asset) = loaded.payload else {
        panic!("animasyon önbellekte bekleniyordu");
    };
    let DecodedAsset::Animated(anim) = asset.as_ref() else {
        panic!("animasyon bekleniyordu");
    };

    let p0 = px_at(&anim.frames[0].image, 0, 0);
    let p1 = px_at(&anim.frames[1].image, 0, 0);
    let p2 = px_at(&anim.frames[2].image, 0, 0);
    let p3 = px_at(&anim.frames[3].image, 0, 0);

    assert_eq!(p0, [255, 0, 0, 255], "kare 0 kırmızı olmalı");
    assert_eq!(p1, [0, 255, 0, 255], "kare 1 yeşil olmalı");
    assert_eq!(
        p2,
        [255, 0, 0, 255],
        "kare 2 Previous sonrası kırmızıya dönmeli"
    );
    assert_eq!(p3, [0, 0, 0, 0], "kare 3 Background sonrası saydam olmalı");
}

#[test]
fn svg_is_sharp_at_4x_and_ignores_external_resources() {
    let dir = TempDir::new("svg");
    // Gizli yeşil PNG dosyası: SVG dış href ile yüklemeye çalışsa da engellenmeli.
    let secret_png = dir.join("secret.png");
    let mut png_bytes = Vec::new();
    PngEncoder::new(&mut png_bytes)
        .write_image(
            &solid_rgba(20, 20, [0, 255, 0, 255]),
            20,
            20,
            ColorType::Rgba8.into(),
        )
        .unwrap();
    fs::write(&secret_png, png_bytes).unwrap();

    // Uzantı özellikle .txt verildi -> içerikten tanınmalı.
    let svg_path = dir.join("sharp.txt");
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20">
            <rect x="0" y="0" width="10" height="20" fill="#ff0000"/>
            <rect x="10" y="0" width="10" height="20" fill="#0000ff"/>
            <image x="0" y="0" width="20" height="20" href="{}"/>
            <image x="0" y="0" width="20" height="20" href="http://127.0.0.1:1/nope.png"/>
        </svg>"##,
        secret_png.display()
    );
    fs::write(&svg_path, svg).unwrap();

    let loaded = load_image_from_path(&svg_path).unwrap();
    assert_eq!(loaded.format, ImageFormatKind::Svg);
    assert_eq!((loaded.width, loaded.height), (20, 20));
    let LoadedPayload::Cached(asset) = loaded.payload else {
        panic!("svg bekleniyordu");
    };
    let DecodedAsset::Svg(doc) = asset.as_ref() else {
        panic!("svg bekleniyordu");
    };

    let mut renderer = Renderer::new();
    let win = Size {
        width: 80,
        height: 80,
    };
    let rect = ImageRect {
        origin_x: 0.0,
        origin_y: 0.0,
        drawn_w: 80.0,
        drawn_h: 80.0,
        scale: 4.0,
    };
    let mut buf = vec![0u8; 80 * 80 * 4];
    renderer.render_svg(doc, rect, win, &mut buf, 80 * 4);

    let px = |x: usize, y: usize| {
        let o = (y * 80 + x) * 4;
        [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
    };
    // 4x ölçekte x=39 kırmızı, x=40 mavi: ara geçiş/bulanıklık ve gizli yeşil yok.
    assert_eq!(px(39, 40), [255, 0, 0, 255]);
    assert_eq!(px(40, 40), [0, 0, 255, 255]);
    assert_eq!(px(10, 10), [255, 0, 0, 255]);
    assert_eq!(px(70, 70), [0, 0, 255, 255]);
}

#[test]
fn raster_downscale_area_average_and_upscale_nearest() {
    let mut renderer = Renderer::new();
    // 2x2: [kırmızı, yeşil; mavi, beyaz]
    let src = nvgui_image::decode::RasterImage {
        width: 2,
        height: 2,
        pixels: Arc::from(vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ]),
    };

    // Küçültme 0.5x -> 1x1 alan ortalaması: (255+0+0+255)/4 = 128
    let mut down = vec![0u8; 4];
    renderer.render_raster(
        &src,
        ImageRect {
            origin_x: 0.0,
            origin_y: 0.0,
            drawn_w: 1.0,
            drawn_h: 1.0,
            scale: 0.5,
        },
        Size {
            width: 1,
            height: 1,
        },
        &mut down,
        4,
    );
    expect_close(
        [down[0], down[1], down[2], down[3]],
        [128, 128, 128, 255],
        1,
    );

    // 4x büyütme -> nearest neighbor (sınırda karışım olmamalı).
    let mut up = vec![0u8; 8 * 8 * 4];
    renderer.render_raster(
        &src,
        ImageRect {
            origin_x: 0.0,
            origin_y: 0.0,
            drawn_w: 8.0,
            drawn_h: 8.0,
            scale: 4.0,
        },
        Size {
            width: 8,
            height: 8,
        },
        &mut up,
        8 * 4,
    );
    let px = |x: usize, y: usize| {
        let o = (y * 8 + x) * 4;
        [up[o], up[o + 1], up[o + 2], up[o + 3]]
    };
    assert_eq!(px(3, 3), [255, 0, 0, 255]);
    assert_eq!(px(4, 3), [0, 255, 0, 255]);
    assert_eq!(px(3, 4), [0, 0, 255, 255]);
    assert_eq!(px(4, 4), [255, 255, 255, 255]);
}

#[test]
fn cache_enforces_256mib_budget_and_lru() {
    let mut cache: ImageCache<Vec<u8>> = ImageCache::new(CACHE_MAX_BYTES);
    assert_eq!(CACHE_MAX_BYTES, 256 * 1024 * 1024);
    let stamp = FileStamp {
        len: 1,
        modified: None,
    };
    let chunk = 64 * 1024 * 1024;
    for i in 0..6u32 {
        let p = PathBuf::from(format!("/mem/{i}.png"));
        cache.insert(p, stamp, Arc::new(vec![i as u8; 16]), chunk);
        assert!(cache.total_bytes() <= CACHE_MAX_BYTES);
    }
    assert_eq!(cache.total_bytes(), 4 * chunk);
    assert!(cache.get(&PathBuf::from("/mem/0.png"), stamp).is_none());
    assert!(cache.get(&PathBuf::from("/mem/1.png"), stamp).is_none());
    assert!(cache.get(&PathBuf::from("/mem/5.png"), stamp).is_some());
}

#[test]
fn cli_ppm_and_live_socket_error_recovery_and_rapid_open() {
    let dir = TempDir::new("cli-ipc");
    let bin = env!("CARGO_BIN_EXE_nvgui-image");

    let red_path = dir.join("red.png");
    let mut red_png = Vec::new();
    PngEncoder::new(&mut red_png)
        .write_image(
            &solid_rgba(40, 20, [255, 0, 0, 255]),
            40,
            20,
            ColorType::Rgba8.into(),
        )
        .unwrap();
    fs::write(&red_path, red_png).unwrap();

    let blue_path = dir.join("blue.png");
    let mut blue_png = Vec::new();
    PngEncoder::new(&mut blue_png)
        .write_image(
            &solid_rgba(40, 20, [0, 0, 255, 255]),
            40,
            20,
            ColorType::Rgba8.into(),
        )
        .unwrap();
    fs::write(&blue_path, blue_png).unwrap();

    let bad_path = dir.join("bad.png");
    fs::write(&bad_path, b"not an image").unwrap();

    // 1. `--ppm` testi
    let ppm_path = dir.join("out.ppm");
    let ppm_status = Command::new(bin)
        .args([
            red_path.to_str().unwrap(),
            "--ppm",
            ppm_path.to_str().unwrap(),
            "--size",
            "80x60",
            "--zoom",
            "1",
        ])
        .status()
        .unwrap();
    assert!(ppm_status.success());
    let ppm = fs::read(&ppm_path).unwrap();
    assert!(ppm.starts_with(b"P6\n80 60\n255\n"));

    // 2. Canlı Unix soket testi: hata sonrası yaşamaya devam + hızlı 50 open
    let sock_path = dir.join("canvas.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(false).unwrap();

    let mut child = Command::new(bin)
        .env("NVGUI_CANVAS_SOCKET", &sock_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let (stream, _) = listener.accept().unwrap();
    let mut reader = FrameReader::new();
    let sref = SurfaceRef {
        id: SurfaceId(1),
        generation: 1,
    };

    // Hello -> Welcome
    let raw = reader
        .recv_with_timeout(&stream, Some(Duration::from_secs(5)))
        .unwrap()
        .unwrap();
    let ToServer::Hello { version } = wire::decode_to_server(&raw.payload).unwrap() else {
        panic!("Hello bekleniyordu");
    };
    assert_eq!(version, PROTOCOL_VERSION);
    let welcome = wire::encode_to_producer(&ToProducer::Welcome {
        version: PROTOCOL_VERSION,
        surface: sref,
    })
    .unwrap();
    wire::send_frame(&stream, &welcome, &[]).unwrap();

    let mut shms: Vec<ShmRegion> = Vec::new();
    let mut cur_layout: Option<PixelLayout> = None;
    let mut last_loaded_id: Option<u64> = None;
    let mut saw_error = false;
    let mut sent_bad = false;
    let mut sent_rapid = false;
    let mut last_frame_center = [0u8; 4];

    let send_lua = |s: &std::os::unix::net::UnixStream, entries: Vec<(&str, Value)>| {
        let mut msg = Vec::new();
        let val = Value::Map(
            entries
                .into_iter()
                .map(|(k, v)| (Value::from(k), v))
                .collect(),
        );
        rmpv::encode::write_value(&mut msg, &val).unwrap();
        let wire_bytes = wire::encode_to_producer(&ToProducer::Message(msg)).unwrap();
        wire::send_frame(s, &wire_bytes, &[]).unwrap();
    };

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let Some(frame) = reader
            .recv_with_timeout(&stream, Some(Duration::from_millis(500)))
            .unwrap()
        else {
            continue;
        };
        match wire::decode_to_server(&frame.payload).unwrap() {
            ToServer::Configure { layout, slots } => {
                let bytes = (layout.stride as usize) * (layout.height as usize);
                shms.clear();
                let mut fds = Vec::new();
                for _i in 0..slots {
                    let region = ShmRegion::create_writable(c"nvgui-img-test", bytes).unwrap();
                    fds.push(region.as_fd().try_clone_to_owned().unwrap());
                    shms.push(region);
                }
                let buffers_msg =
                    wire::encode_to_producer(&ToProducer::Buffers { layout, slots }).unwrap();
                let borrowed: Vec<_> = fds.iter().map(|fd| std::os::fd::AsFd::as_fd(fd)).collect();
                wire::send_frame(&stream, &buffers_msg, &borrowed).unwrap();
                for i in 0..slots {
                    let release = wire::encode_to_producer(&ToProducer::Release {
                        lease: Lease {
                            owner: sref,
                            slot: i,
                            seq: i as u64 + 1,
                        },
                    })
                    .unwrap();
                    wire::send_frame(&stream, &release, &[]).unwrap();
                }
                cur_layout = Some(layout);
                if !sent_bad {
                    sent_bad = true;
                    send_lua(
                        &stream,
                        vec![
                            ("type", Value::from("open")),
                            ("path", Value::from(bad_path.to_str().unwrap())),
                            ("id", Value::from(1u64)),
                        ],
                    );
                }
            }
            ToServer::Present { lease, .. } => {
                if let Some(layout) = cur_layout {
                    let mut copy = vec![0u8; shms[lease.slot as usize].len()];
                    shms[lease.slot as usize].copy_to(&mut copy).unwrap();
                    let cx = (layout.width / 2) as usize;
                    let cy = (layout.height / 2) as usize;
                    let off = cy * layout.stride as usize + cx * 4;
                    last_frame_center.copy_from_slice(&copy[off..off + 4]);
                    let release = wire::encode_to_producer(&ToProducer::Release { lease }).unwrap();
                    wire::send_frame(&stream, &release, &[]).unwrap();
                    if saw_error
                        && last_loaded_id == Some(51)
                        && last_frame_center == [0, 0, 255, 255]
                    {
                        break;
                    }
                    if saw_error && !sent_rapid {
                        // Hata karesi düz zemin olmalı.
                        assert_eq!(last_frame_center, BG_COLOR);
                        sent_rapid = true;
                        for i in 2..=51u64 {
                            let target = if i == 51 { &blue_path } else { &red_path };
                            send_lua(
                                &stream,
                                vec![
                                    ("type", Value::from("open")),
                                    ("path", Value::from(target.to_str().unwrap())),
                                    ("id", Value::from(i)),
                                ],
                            );
                        }
                    }
                }
            }
            ToServer::Message(data) => {
                let val = rmpv::decode::read_value(&mut Cursor::new(&data)).unwrap();
                let map = val.as_map().unwrap();
                let kind = map
                    .iter()
                    .find_map(|(k, v)| (k.as_str() == Some("type")).then_some(v.as_str()))
                    .flatten();
                match kind {
                    Some("error") => {
                        saw_error = true;
                    }
                    Some("loaded") => {
                        let id = map
                            .iter()
                            .find_map(|(k, v)| (k.as_str() == Some("id")).then_some(v.as_u64()))
                            .flatten();
                        last_loaded_id = id;
                    }
                    _ => {}
                }
            }
            ToServer::ContentSize(_) | ToServer::Hello { .. } => {}
        }
    }

    let closed = wire::encode_to_producer(&ToProducer::Closed).unwrap();
    let _ = wire::send_frame(&stream, &closed, &[]);
    let _ = stream.shutdown(std::net::Shutdown::Both);
    let exit = child.wait().unwrap();
    assert!(exit.success(), "süreç temiz kapanmalı: {exit:?}");
    assert!(saw_error, "bozuk dosya error göndermeli");
    assert_eq!(last_loaded_id, Some(51), "son open (51) yüklenmeli");
    assert_eq!(last_frame_center, [0, 0, 255, 255], "son resim mavi olmalı");
}
