use nvgui_typst::compiler::{
    ClickAction, CompilerHandle, compile_once, resolve_click, resolve_cursor,
};
use nvgui_typst::protocol::DiagSeverity;
use nvgui_typst::render::{BG_COLOR, DocLayout, PageCache};
use nvgui_typst::world::{PreviewWorld, byte_to_line_col_bytes, embedded_fonts};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use typst::World;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("nvgui_typst_test_{pid}_{id}_{label}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir oluşturulamadı");
        Self { path }
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.path.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("parent dir oluşturulamadı");
        }
        fs::write(&p, content).expect("dosya yazılamadı");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn new_test_world(main: &std::path::Path, root: &std::path::Path) -> PreviewWorld {
    PreviewWorld::with_fonts(main, Some(root), embedded_fonts()).expect("test world oluşturulamadı")
}

fn render_to_rgba(
    cache: &mut PageCache,
    doc: &nvgui_typst::compiler::CompiledDoc,
    win_w: u32,
    win_h: u32,
    scroll_x: f32,
    scroll_y: f32,
    zoom: f32,
) -> (Vec<u8>, DocLayout) {
    let layout = DocLayout::compute(&doc.document, win_w, zoom);
    let stride = win_w * 4;
    let mut buf = vec![0u8; stride as usize * win_h as usize];
    cache.render_viewport(
        &doc.document,
        &doc.page_hashes,
        &layout,
        scroll_x,
        scroll_y,
        win_w,
        win_h,
        &mut buf,
        stride,
    );
    (buf, layout)
}

#[test]
fn overlay_overrides_disk() {
    let tmp = TempDir::new("overlay");
    let main = tmp.write(
        "main.typ",
        "#set page(width: 200pt, height: 120pt)\nDISK_ESKI",
    );
    let mut world = new_test_world(&main, &tmp.path);

    let disk_out = compile_once(&mut world, 1);
    let disk_doc = disk_out.compiled.expect("disk derlemesi başarısız");
    let mut cache = PageCache::default();
    let (disk_px, _) = render_to_rgba(&mut cache, &disk_doc, 240, 144, 0.0, 0.0, 1.0);

    let overlay_text = "#set page(width: 200pt, height: 120pt)\n#rect(width: 100%, height: 100%, fill: red)\nOVERLAY_YENI";
    world
        .set_overlay(&main, overlay_text.into())
        .expect("overlay ayarlanamadı");
    let ov_out = compile_once(&mut world, 2);
    let ov_doc = ov_out.compiled.expect("overlay derlemesi başarısız");

    let src = ov_doc
        .sources
        .source(ov_doc.sources.main())
        .expect("source yok");
    assert!(src.text().contains("OVERLAY_YENI"));
    assert!(!src.text().contains("DISK_ESKI"));

    let (ov_px, _) = render_to_rgba(&mut cache, &ov_doc, 240, 144, 0.0, 0.0, 1.0);
    assert_ne!(disk_px, ov_px, "overlay görüntüsü diskten farklı olmalı");
}

#[test]
fn long_document_100_pages_renders_only_visible_and_caches() {
    let tmp = TempDir::new("100pages");
    let mut src = String::from("#set page(width: 200pt, height: 200pt, margin: 16pt)\n");
    for i in 1..=100 {
        src.push_str(&format!("= Sayfa {i}\nMetin satırı {i}\n"));
        if i < 100 {
            src.push_str("#pagebreak()\n");
        }
    }
    let main = tmp.write("long.typ", &src);
    let mut world = new_test_world(&main, &tmp.path);
    let out = compile_once(&mut world, 1);
    let doc = out.compiled.expect("100 sayfalık belge derlenemedi");
    assert_eq!(doc.document.pages().len(), 100);

    let mut cache = PageCache::default();
    let (_, layout) = render_to_rgba(&mut cache, &doc, 300, 320, 0.0, 0.0, 1.0);
    assert!(
        cache.rasterized_count() <= 2,
        "ilk ekranda yalnızca görünen sayfalar çizilmeli, gerçek={}",
        cache.rasterized_count()
    );
    assert!(cache.last_rasterized_pages().contains(&0));

    // Aynı görünüm tekrar çizilince önbellek isabeti artmalı, yeniden rasterize olmamalı.
    let before = cache.rasterized_count();
    let hits_before = cache.cache_hits();
    let _ = render_to_rgba(&mut cache, &doc, 300, 320, 0.0, 0.0, 1.0);
    assert_eq!(cache.rasterized_count(), before);
    assert!(cache.cache_hits() > hits_before);

    // 50. sayfaya kaydır: yalnızca oradaki sayfalar çizilmeli, toplam 100'ün çok altında kalmalı.
    let page50_y = layout.pages[49].y as f32;
    let _ = render_to_rgba(&mut cache, &doc, 300, 320, 0.0, page50_y, 1.0);
    assert!(
        cache.last_rasterized_pages().contains(&49),
        "50. sayfa rasterize edilmeliydi: {:?}",
        cache.last_rasterized_pages()
    );
    assert!(
        cache.rasterized_count() <= 5,
        "toplam rasterize sayısı çok yüksek: {}",
        cache.rasterized_count()
    );
}

#[test]
fn error_keeps_last_document_and_fix_clears_diagnostics() {
    let tmp = TempDir::new("err_keep");
    let main = tmp.write("main.typ", "Geçerli belge");
    let mut world = new_test_world(&main, &tmp.path);

    let ok1 = compile_once(&mut world, 1);
    assert!(ok1.diagnostics.is_empty());
    let mut last_doc = ok1.compiled;
    assert!(last_doc.is_some());

    // Bozuk sözdizimi -> yeni derleme None döner, last_doc korunur, hata tanısı üretilir.
    world
        .set_overlay(&main, "#let x = (".into())
        .expect("overlay başarısız");
    let err_out = compile_once(&mut world, 2);
    assert!(err_out.compiled.is_none());
    assert!(
        err_out
            .diagnostics
            .iter()
            .any(|d| d.severity == DiagSeverity::Error)
    );
    if let Some(new_doc) = err_out.compiled {
        last_doc = Some(new_doc);
    }
    assert!(last_doc.is_some(), "son başarılı görüntü korunmalı");

    // Düzeltme -> yeniden derleme başarılı ve diagnostics boş.
    world
        .set_overlay(&main, "Düzelmiş belge".into())
        .expect("overlay başarısız");
    let ok2 = compile_once(&mut world, 3);
    assert!(ok2.compiled.is_some());
    assert!(ok2.diagnostics.is_empty());
}

fn horizontal_edge_energy(rgba: &[u8], w: u32, x0: u32, x1: u32, y0: u32, y1: u32) -> f64 {
    let mut max_grad = 0.0f64;
    for y in y0..y1 {
        for x in x0..x1.saturating_sub(1) {
            let i0 = (y * w + x) as usize * 4;
            let i1 = (y * w + x + 1) as usize * 4;
            let l0 = f64::from(rgba[i0]) * 0.299
                + f64::from(rgba[i0 + 1]) * 0.587
                + f64::from(rgba[i0 + 2]) * 0.114;
            let l1 = f64::from(rgba[i1]) * 0.299
                + f64::from(rgba[i1 + 1]) * 0.587
                + f64::from(rgba[i1 + 2]) * 0.114;
            max_grad = max_grad.max((l1 - l0).abs());
        }
    }
    max_grad
}

fn upscale_bilinear_4x(src: &[u8], sw: u32, sh: u32) -> (Vec<u8>, u32, u32) {
    let dw = sw * 4;
    let dh = sh * 4;
    let mut dst = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        let sy = (y as f32 + 0.5) / 4.0 - 0.5;
        let y0 = sy.floor().clamp(0.0, (sh - 1) as f32) as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = (sy - y0 as f32).clamp(0.0, 1.0);
        for x in 0..dw {
            let sx = (x as f32 + 0.5) / 4.0 - 0.5;
            let x0 = sx.floor().clamp(0.0, (sw - 1) as f32) as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = (sx - x0 as f32).clamp(0.0, 1.0);
            let di = (y * dw + x) as usize * 4;
            for c in 0..3 {
                let p00 = src[(y0 * sw + x0) as usize * 4 + c] as f32;
                let p10 = src[(y0 * sw + x1) as usize * 4 + c] as f32;
                let p01 = src[(y1 * sw + x0) as usize * 4 + c] as f32;
                let p11 = src[(y1 * sw + x1) as usize * 4 + c] as f32;
                let top = p00 * (1.0 - fx) + p10 * fx;
                let bot = p01 * (1.0 - fx) + p11 * fx;
                dst[di + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
            dst[di + 3] = 255;
        }
    }
    (dst, dw, dh)
}

#[test]
fn zoom_4x_is_sharper_than_upscaled_1x_and_giant_zoom_uses_region() {
    let tmp = TempDir::new("zoom_sharp");
    // Sayfanın tam ortasında keskin siyah-beyaz dikey kenar (anti-alias kenarı 1x'te bulanıklaşır).
    let main = tmp.write(
        "edge.typ",
        "#set page(width: 200pt, height: 200pt, margin: 0pt, fill: white)\n\
         #place(dx: 100.37pt, dy: 0pt, rect(width: 99.63pt, height: 200pt, fill: black))",
    );
    let mut world = new_test_world(&main, &tmp.path);
    let doc = compile_once(&mut world, 1)
        .compiled
        .expect("derleme hatası");

    let mut cache = PageCache::default();
    let (img_1x, layout_1x) = render_to_rgba(&mut cache, &doc, 200, 200, 0.0, 0.0, 1.0);
    let (upscaled, uw, uh) = upscale_bilinear_4x(&img_1x, 200, 200);

    let layout_4x = DocLayout::compute(&doc.document, 200, 4.0);
    let center_x = layout_4x.content_size.width as f32 * 0.5 - 100.0;
    let center_y = layout_4x.content_size.height as f32 * 0.5 - 100.0;
    let (img_4x, _) = render_to_rgba(&mut cache, &doc, 200, 200, center_x, center_y, 4.0);

    let _ = (layout_1x, uh);
    let up_energy = horizontal_edge_energy(
        &upscaled,
        uw,
        (center_x as u32) + 80,
        (center_x as u32) + 120,
        (center_y as u32) + 50,
        (center_y as u32) + 150,
    );
    let direct_energy = horizontal_edge_energy(&img_4x, 200, 80, 120, 50, 150);
    assert!(
        direct_energy > up_energy + 20.0,
        "4x doğrudan çizim 1x büyütmeden daha keskin olmalı: direct={direct_energy:.2}, upscaled={up_energy:.2}"
    );

    // Dev zoom (24x): tam sayfa ~4800x4800 px olurdu; yalnızca görünen bölge (200x200) çizilmeli.
    let mut big_cache = PageCache::default();
    let (img_24x, layout_24x) = render_to_rgba(
        &mut big_cache,
        &doc,
        200,
        200,
        layout_24x_scroll(&doc),
        layout_24x_scroll(&doc),
        24.0,
    );
    assert_eq!(img_24x.len(), 200 * 200 * 4);
    assert!(
        big_cache.region_renders() > 0,
        "dev zoom bölge modu kullanmalı"
    );
    assert!(big_cache.total_bytes() <= 200 * 200 * 4);
    assert!(layout_24x.content_size.width >= 4000);
    // Kenar pikselleri opak olmalı.
    assert_eq!(img_24x[3], 255);
}

fn layout_24x_scroll(doc: &nvgui_typst::compiler::CompiledDoc) -> f32 {
    let l = DocLayout::compute(&doc.document, 200, 24.0);
    l.content_size.width as f32 * 0.5 - 100.0
}

#[test]
fn click_jump_returns_exact_line_and_turkish_byte_col() {
    let tmp = TempDir::new("click_jump");
    let text = "\
#set page(width: 400pt, height: 300pt, margin: 20pt)

Birinci paragraf metni.

ŞĞÜÖÇ ışığı *buraya* tıkla.
";
    let main = tmp.write("jump.typ", text);
    let mut world = new_test_world(&main, &tmp.path);
    let doc = compile_once(&mut world, 1)
        .compiled
        .expect("derleme hatası");

    let target_needle = "buraya";
    let target_byte = text.find(target_needle).expect("hedef bulunamadı");
    let pos = resolve_cursor(&doc, &main, target_byte).expect("cursor konumu bulunamadı");

    let layout = DocLayout::compute(&doc.document, 400, 1.0);
    let rect = layout.pages[pos.page.get() - 1];
    let cx = rect.x as f32 + pos.point.x.to_pt() as f32 * layout.scale + 2.0;
    let cy = rect.y as f32 + pos.point.y.to_pt() as f32 * layout.scale - 2.0;
    let u = cx / 400.0;
    let v = cy / 300.0;

    let hit = layout
        .hit_test(u, v, 0.0, 0.0, 400, 300)
        .expect("hit_test boş döndü");
    let action = resolve_click(&doc, &hit).expect("click aksiyonu boş");
    let ClickAction::Source(jump) = action else {
        panic!("ClickAction::Source bekleniyordu, gelen: {action:?}");
    };
    assert_eq!(jump.line, 4, "0 tabanlı satır numarası yanlış");
    let src = doc.sources.source(doc.sources.main()).expect("source yok");
    let (_, expected_col) = byte_to_line_col_bytes(src.lines(), target_byte);
    assert!(
        expected_col > 10,
        "Türkçe UTF-8 çok baytlı sütun bekleniyordu: {expected_col}"
    );
    assert_eq!(
        jump.col, expected_col,
        "bayt sütun numarası eşleşmedi: {jump:?}"
    );
}

#[test]
fn turkish_text_compiles_and_renders() {
    let tmp = TempDir::new("turkish");
    let main = tmp.write(
        "tr.typ",
        "#set page(width: 320pt, height: 180pt, margin: 20pt)\n\
         = İstanbul'da Güzel Öğrenci\n\
         Çağrı, ışık, şehir, ağaç, öykü, üzüm: şğüöçİı.",
    );
    let mut world = new_test_world(&main, &tmp.path);
    let out = compile_once(&mut world, 1);
    assert!(
        out.diagnostics
            .iter()
            .all(|d| d.severity != DiagSeverity::Error),
        "Türkçe belge hata verdi: {:?}",
        out.diagnostics
    );
    let doc = out.compiled.expect("Türkçe belge derlenemedi");
    let mut cache = PageCache::default();
    let (px, _) = render_to_rgba(&mut cache, &doc, 320, 180, 0.0, 0.0, 1.0);
    assert!(px.chunks_exact(4).all(|p| p[3] == 255));
    // Sayfada koyu metin pikselleri bulunmalı (tümü beyaz veya zemin rengi olmamalı).
    let dark_count = px
        .chunks_exact(4)
        .filter(|p| p[0] < 80 && p[1] < 80 && p[2] < 80 && *p != BG_COLOR)
        .count();
    assert!(dark_count > 20, "metin pikselleri görünmüyor: {dark_count}");
}

#[test]
fn root_escape_rejected_for_overlay_include_read_and_symlink() {
    let outer = TempDir::new("outer");
    let root = outer.path.join("project");
    fs::create_dir_all(&root).expect("project dir");
    let secret = outer.write("secret.typ", "GIZLI_ICERIK");
    let main = root.join("main.typ");
    fs::write(&main, "Merhaba").expect("main yazılamadı");
    let link = root.join("escape_link.typ");
    symlink(&secret, &link).expect("symlink oluşturulamadı");

    let mut world = new_test_world(&main, &root);

    // 1. Overlay: mutlak dış yol ve göreceli yol reddedilmeli.
    assert!(world.set_overlay(&secret, "kötü".into()).is_err());
    assert!(world.set_overlay(&link, "kötü".into()).is_err());
    assert!(
        world
            .set_overlay(std::path::Path::new("main.typ"), "kötü".into())
            .is_err()
    );
    assert!(
        world
            .set_overlay(&root.join("../secret.typ"), "kötü".into())
            .is_err()
    );

    // 2. Typst `#include "../secret.typ"` reddedilmeli.
    world
        .set_overlay(&main, r#"#include "../secret.typ""#.into())
        .expect("overlay");
    let out_parent = compile_once(&mut world, 1);
    assert!(out_parent.compiled.is_none());
    assert!(!out_parent.diagnostics.is_empty());

    // 3. Typst `#read("../secret.typ")` reddedilmeli.
    world
        .set_overlay(&main, r#"#read("../secret.typ")"#.into())
        .expect("overlay");
    let out_read = compile_once(&mut world, 2);
    assert!(out_read.compiled.is_none());
    assert!(!out_read.diagnostics.is_empty());

    // 4. Root dışına işaret eden symlink `#include "escape_link.typ"` reddedilmeli.
    world
        .set_overlay(&main, r#"#include "escape_link.typ""#.into())
        .expect("overlay");
    let out_link = compile_once(&mut world, 3);
    assert!(out_link.compiled.is_none());
    assert!(!out_link.diagnostics.is_empty());
}

#[test]
fn lru_cache_respects_memory_limit() {
    let tmp = TempDir::new("lru");
    let mut src = String::from("#set page(width: 100pt, height: 100pt, margin: 10pt)\n");
    for i in 1..=10 {
        src.push_str(&format!("Sayfa {i}\n"));
        if i < 10 {
            src.push_str("#pagebreak()\n");
        }
    }
    let main = tmp.write("lru.typ", &src);
    let mut world = new_test_world(&main, &tmp.path);
    let doc = compile_once(&mut world, 1)
        .compiled
        .expect("derleme hatası");

    let one_page_bytes = 100 * 100 * 4;
    let limit = one_page_bytes * 2;
    let mut cache = PageCache::new(limit);
    let layout = DocLayout::compute(&doc.document, 100, 1.0);
    for i in 0..10 {
        let _ = render_to_rgba(
            &mut cache,
            &doc,
            100,
            100,
            0.0,
            layout.pages[i].y as f32,
            1.0,
        );
        assert!(
            cache.total_bytes() <= limit,
            "önbellek sınırı aşıldı: {} > {}",
            cache.total_bytes(),
            limit
        );
    }
}

#[test]
fn external_url_click_is_ignored() {
    let tmp = TempDir::new("ext_url");
    let text = "#set page(width: 200pt, height: 100pt, margin: 10pt)\n#link(\"https://example.com\")[Tikla]";
    let main = tmp.write("link.typ", text);
    let mut world = new_test_world(&main, &tmp.path);
    let doc = compile_once(&mut world, 1)
        .compiled
        .expect("derleme hatası");

    let byte = text.find("Tikla").expect("link metni yok");
    let pos = resolve_cursor(&doc, &main, byte).expect("link konumu yok");
    let action = resolve_click(&doc, &pos).expect("click aksiyonu yok");
    assert!(
        matches!(action, ClickAction::ExternalIgnored),
        "dış bağlantı yoksayılmalı, gelen: {action:?}"
    );
}

#[test]
fn compiler_thread_coalesces_updates_and_shuts_down_cleanly() {
    let tmp = TempDir::new("compiler_thread");
    let main = tmp.write("live.typ", "İlk");
    let world = new_test_world(&main, &tmp.path);
    let mut handle = CompilerHandle::spawn(world);

    // Art arda çok sayıda güncelleme gönder; en yenisi sonuçlanmalı.
    for i in 0..20 {
        handle
            .submit_source(main.clone(), format!("Sürüm {i}"))
            .expect("submit başarısız");
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last_text = String::new();
    while Instant::now() < deadline {
        if let Some(out) = handle.try_recv_latest()
            && let Some(doc) = out.compiled
            && let Ok(src) = doc.sources.source(doc.sources.main())
        {
            last_text = src.text().to_owned();
            if last_text == "Sürüm 19" {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(last_text, "Sürüm 19");
}

#[test]
fn ppm_cli_writes_valid_p6_image() {
    let tmp = TempDir::new("ppm_cli");
    let main = tmp.write("doc.typ", "= Merhaba\nTürkçe: şğüöçİı");
    let out_ppm = tmp.path.join("out.ppm");
    let bin = env!("CARGO_BIN_EXE_nvgui-typst");
    let status = Command::new(bin)
        .arg(&main)
        .arg("--root")
        .arg(&tmp.path)
        .arg("--ppm")
        .arg(&out_ppm)
        .arg("--size")
        .arg("160x120")
        .status()
        .expect("nvgui-typst çalıştırılamadı");
    assert!(status.success(), "nvgui-typst hata koduyla çıktı: {status}");

    let data = fs::read(&out_ppm).expect("ppm okunamadı");
    let header = b"P6\n160 120\n255\n";
    assert!(data.starts_with(header), "geçersiz PPM başlığı");
    assert_eq!(data.len(), header.len() + 160 * 120 * 3);
}
