//! Kaydedilmemiş SVG metni: göreli `<image href>` kısıtları, hata satırı ve görünümün korunması.

use nvgui_core::geometry::Size;
use nvgui_image::decode::{DecodedAsset, LoadedPayload, load_svg_source};
use nvgui_image::protocol::{InboundMsg, decode_inbound};
use nvgui_image::render::Renderer;
use nvgui_image::view::{ImageRect, ViewState};
use nvgui_image::worker::DecodeWorker;
use rmpv::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("nvgui-svg-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("iç/alt")).expect("dizin");
        Self(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn red_png(path: &Path) {
    // Alt resim de SVG: test PNG kodlayıcı gerektirmez.
    fs::write(
        path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#f00"/></svg>"##,
    )
    .expect("alt resim");
}

fn center_pixel(svg_path: &Path, href: &str) -> [u8; 4] {
    let src = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image href="{href}" width="8" height="8"/></svg>"##
    );
    let loaded = load_svg_source(svg_path, src.as_bytes()).expect("yüklenmeli");
    let LoadedPayload::Cached(asset) = loaded.payload else {
        panic!("tek kare bekleniyordu");
    };
    let DecodedAsset::Svg(doc) = asset.as_ref() else {
        panic!("svg bekleniyordu");
    };
    let mut buf = vec![0u8; 8 * 8 * 4];
    let size = Size {
        width: 8,
        height: 8,
    };
    let rect = ImageRect {
        origin_x: 0.0,
        origin_y: 0.0,
        drawn_w: 8.0,
        drawn_h: 8.0,
        scale: 1.0,
    };
    Renderer::new().render_svg(doc, rect, size, &mut buf, 32);
    let at = (4 * 8 + 4) * 4;
    [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]
}

#[test]
fn relative_href_stays_inside_buffer_directory() {
    let dir = Dir::new("href");
    let svg = dir.0.join("iç/çizim.svg");
    red_png(&dir.0.join("iç/alt/kare.svg"));
    red_png(&dir.0.join("dış.svg"));
    std::os::unix::fs::symlink(dir.0.join("dış.svg"), dir.0.join("iç/bağ.svg")).expect("bağ");
    assert_eq!(center_pixel(&svg, "alt/kare.svg"), [255, 0, 0, 255]);
    let absolute = dir.0.join("iç/alt/kare.svg");
    for href in [
        "../dış.svg",
        "bağ.svg",
        "yok.svg",
        absolute.to_str().expect("utf8"),
        "http://example.invalid/a.png",
        "file:///etc/hostname",
    ] {
        assert_ne!(center_pixel(&svg, href), [255, 0, 0, 255], "{href}");
    }
    // Kaydedilmemiş yeni dosya: kendisi diskte olmasa da dizini tabandır.
    assert!(!svg.exists());
}

#[test]
fn invalid_xml_reports_line_number() {
    let dir = Dir::new("satir");
    let err = load_svg_source(
        &dir.0.join("a.svg"),
        b"<svg xmlns=\"http://www.w3.org/2000/svg\">\n<rect>\n</svg>",
    )
    .expect_err("geçersiz");
    assert!(err.contains("satır 3"), "{err}");
    assert!(load_svg_source(Path::new("göreli.svg"), b"<svg/>").is_err());
    assert!(load_svg_source(&dir.0.join("a.svg"), &[31, 139, 8, 0]).is_err());
}

#[test]
fn live_update_keeps_zoom_and_clamps_scroll() {
    let mut view = ViewState::new(Size {
        width: 100,
        height: 100,
    });
    view.set_image(400, 400);
    view.set_actual();
    view.zoom_by(2.0);
    view.pan_by(300.0, 300.0);
    let (zoom, scroll) = (view.zoom(), view.scroll());
    view.update_image(420, 410);
    assert_eq!((view.zoom(), view.scroll()), (zoom, scroll));
    // zoom 8x (sığdırmaya göre): 10 piksellik resim pencereden küçük kalır.
    view.update_image(10, 10);
    assert_eq!(view.zoom(), zoom);
    assert_eq!(view.scroll(), (0.0, 0.0));
}

fn encode(fields: Vec<(&str, Value)>) -> Vec<u8> {
    let map = Value::Map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect());
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, &map).expect("kodlama");
    out
}

#[test]
fn source_and_prefetch_messages() {
    let msg = decode_inbound(&encode(vec![
        ("type", "source".into()),
        ("id", 4.into()),
        ("path", "/a.svg".into()),
        ("offset", 0.into()),
        ("text", "<svg/>".into()),
        ("final", true.into()),
    ]));
    assert!(matches!(
        msg,
        Ok(InboundMsg::Source {
            id: 4,
            last: true,
            ..
        })
    ));
    let msg = decode_inbound(&encode(vec![
        ("type", "prefetch".into()),
        ("id", 4.into()),
        ("prev", "/a".into()),
        ("next", "/b".into()),
    ]));
    assert!(matches!(msg, Ok(InboundMsg::Prefetch { id: 4, .. })));
    assert!(decode_inbound(&encode(vec![("type", "source".into()), ("id", 1.into())])).is_err());
}

fn wait(worker: &mut DecodeWorker) -> nvgui_image::DecodeOutcome {
    let start = Instant::now();
    loop {
        if let Some(out) = worker.try_recv_latest() {
            return out;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "zaman aşımı");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn prefetch_does_not_block_requests_and_latest_wins() {
    let dir = Dir::new("on");
    let paths: Vec<PathBuf> = (0..4).map(|i| dir.0.join(format!("{i}.svg"))).collect();
    paths.iter().for_each(|p| red_png(p));
    let mut worker = DecodeWorker::spawn(1 << 20);
    worker.submit(1, paths[0].clone());
    assert_eq!(wait(&mut worker).client_id, 1);
    worker.prefetch([paths[1].clone(), paths[2].clone()]);
    worker.submit(2, paths[3].clone());
    worker.submit(3, paths[1].clone());
    let out = wait(&mut worker);
    assert_eq!(out.client_id, 3);
    assert!(out.result.is_ok() && !out.live);
    worker.submit_source(4, paths[0].clone(), Some(b"<svg".to_vec()));
    let out = wait(&mut worker);
    assert!(out.live && out.result.is_err());
    worker.prefetch([paths[1].clone(), dir.0.join("yok.svg")]);
    // Bekleyen ön yükleme varken kapanış takılmaz.
    drop(worker);
}
