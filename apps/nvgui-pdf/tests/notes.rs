//! Notların sayfa uzayında tutulduğunun piksel testi: yakınlık, kaydırma ve `/Rotate 90`.

use nvgui_pdf::cache::PageCache;
use nvgui_pdf::layout::DocLayout;
use nvgui_pdf::notes::Tools;
use nvgui_pdf::pdf::{Document, Library};
use rmpv::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const WIN: u32 = 400;
/// PDFium iş parçacığı güvenli değil: testler sıraya girer.
static PDFIUM: Mutex<()> = Mutex::new(());

fn library() -> (MutexGuard<'static, ()>, Library) {
    let guard = PDFIUM.lock().unwrap_or_else(PoisonError::into_inner);
    let path = std::env::var_os("NVGUI_PDFIUM_LIB")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/pdfium/lib/libpdfium.so")
        });
    let lib = Library::load_from(&path).expect("PDFium yüklenmeli (scripts/fetch-pdfium)");
    (guard, lib)
}

/// Tek sayfa, tek satır siyah metin.
fn make_pdf(rotate: u32) -> Vec<u8> {
    let content = "BT /F1 24 Tf 40 200 Td (HEDEF SATIR) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate {rotate} \
             /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).bytes());
    }
    let xref = data.len();
    data.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for off in offsets {
        data.extend(format!("{off:010} 00000 n \n").bytes());
    }
    data.extend(
        format!(
            "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    data
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn temp(name: &str, bytes: &[u8]) -> Temp {
    let p = std::env::temp_dir().join(format!("nvgui-notes-{}-{name}", std::process::id()));
    std::fs::write(&p, bytes).expect("yazılmalı");
    Temp(p)
}

fn msg(fields: Vec<(&str, Value)>) -> Value {
    Value::Map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn field<'a>(v: &'a Value, name: &str) -> &'a Value {
    &v.as_map()
        .expect("harita")
        .iter()
        .find(|(k, _)| k.as_str() == Some(name))
        .expect("alan")
        .1
}

/// Sayfanın `(fx, fy)` oranını pencerenin ortasına getiren kaydırma ve görüntü.
fn render(
    doc: &Document,
    zoom: f32,
    focus: (f32, f32),
    tools: Option<&Tools>,
) -> (DocLayout, (f32, f32), Vec<u8>) {
    let layout = DocLayout::compute(&doc.page_sizes_pt(), WIN, zoom);
    let page = layout.pages[0];
    let want = (
        page.x as f32 + focus.0 * page.width as f32 - WIN as f32 / 2.0,
        page.y as f32 + focus.1 * page.height as f32 - WIN as f32 / 2.0,
    );
    let (sx, sy) = layout.clamp_scroll(want.0, want.1, WIN, WIN);
    let scroll = (sx as f32, sy as f32);
    let mut buf = vec![0u8; (WIN * WIN * 4) as usize];
    PageCache::default().render_viewport(
        doc,
        1,
        &layout,
        scroll.0,
        scroll.1,
        WIN,
        WIN,
        &HashMap::new(),
        &mut buf,
        WIN * 4,
    );
    if let Some(tools) = tools {
        tools.paint(doc, &layout, scroll, (WIN, WIN), &mut buf);
    }
    (layout, scroll, buf)
}

fn bbox(points: impl Iterator<Item = usize>) -> Option<[u32; 4]> {
    points.fold(None, |acc, i| {
        let (x, y) = (i as u32 % WIN, i as u32 / WIN);
        Some(acc.map_or([x, y, x, y], |[l, t, r, b]: [u32; 4]| {
            [l.min(x), t.min(y), r.max(x), b.max(y)]
        }))
    })
}
/// Sayfa içindeki mürekkep pikselleri (pencere zemini de koyu olduğundan sayfayla sınırlı).
fn dark(buf: &[u8], layout: &DocLayout, scroll: (f32, f32)) -> Vec<usize> {
    let p = layout.pages[0];
    let (left, top) = (p.x as f32 - scroll.0, p.y as f32 - scroll.1);
    buf.chunks_exact(4)
        .enumerate()
        .filter(|(i, px)| {
            let (x, y) = ((*i as u32 % WIN) as f32, (*i as u32 / WIN) as f32);
            px[0] < 160
                && x >= left
                && x < left + p.width as f32
                && y >= top
                && y < top + p.height as f32
        })
        .map(|(i, _)| i)
        .collect()
}
fn changed(a: &[u8], b: &[u8]) -> Vec<usize> {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i)
        .collect()
}

/// Metnin sayfadaki oran dikdörtgeni (yakınlık 1'de ölçülür).
fn text_frac(doc: &Document) -> [f32; 4] {
    let (layout, scroll, buf) = render(doc, 1.0, (0.5, 0.5), None);
    let [l, t, r, b] = bbox(dark(&buf, &layout, scroll).into_iter()).expect("metin görünmeli");
    let p = layout.pages[0];
    let fx = |x: u32| (x as f32 + scroll.0 - p.x as f32) / p.width as f32;
    let fy = |y: u32| (y as f32 + scroll.1 - p.y as f32) / p.height as f32;
    [fx(l), fy(t), fx(r + 1), fy(b + 1)]
}

fn check_rotation(rotate: u32) {
    let (_lock, lib) = library();
    let file = temp(&format!("r{rotate}.pdf"), &make_pdf(rotate));
    let doc = lib.open_file(&file.0, None).expect("açılmalı");
    let [l, t, r, b] = text_frac(&doc);
    let center = ((l + r) / 2.0, (t + b) / 2.0);
    // Döndürülmüş sayfada satır dikeydir.
    let layout = DocLayout::compute(&doc.page_sizes_pt(), WIN, 1.0);
    let page = layout.pages[0];
    let (w, h) = ((r - l) * page.width as f32, (b - t) * page.height as f32);
    assert_eq!(rotate == 90, h > w, "{w}x{h}");

    // Fareyle gerçek seçim: satır boyunca ilk karakterden son karaktere.
    let mut tools = Tools::default();
    tools
        .apply(
            &doc,
            &file.0,
            &msg(vec![("type", "tool".into()), ("mode", "select".into())]),
            None,
        )
        .expect("kip");
    let (layout, scroll, _) = render(&doc, 1.0, center, None);
    let p = layout.pages[0];
    let hit = |fx: f32, fy: f32| {
        let u = (p.x as f32 + fx * p.width as f32 - scroll.0) / WIN as f32;
        let v = (p.y as f32 + fy * p.height as f32 - scroll.1) / WIN as f32;
        layout.hit_test(u, v, scroll.0, scroll.1, WIN, WIN)
    };
    let (from, to) = if rotate == 90 {
        ((center.0, t + 0.003), (center.0, b - 0.003))
    } else {
        ((l + 0.003, center.1), (r - 0.003, center.1))
    };
    let pointer = |action: &str| msg(vec![("type", "pointer".into()), ("action", action.into())]);
    tools
        .apply(&doc, &file.0, &pointer("start"), hit(from.0, from.1))
        .expect("basış");
    let selection = tools
        .apply(&doc, &file.0, &pointer("end"), hit(to.0, to.1))
        .expect("bırakış")
        .expect("seçim");
    assert_eq!(field(&selection, "text").as_str(), Some("HEDEF SATIR"));

    let mark = msg(vec![
        ("page", 1.into()),
        ("color", 1.into()),
        ("rects", field(&selection, "rects").clone()),
    ]);
    let notes = msg(vec![
        ("type", "notes".into()),
        ("items", Value::Array(vec![mark])),
    ]);
    let mut saved = Tools::default();
    saved.apply(&doc, &file.0, &notes, None).expect("notlar");

    for zoom in [0.5, 1.0, 2.0, 4.0] {
        let (zoomed, offset, base) = render(&doc, zoom, center, None);
        let (_, _, marked) = render(&doc, zoom, center, Some(&saved));
        let text = dark(&base, &zoomed, offset);
        let diff = changed(&base, &marked);
        assert!(!text.is_empty() && !diff.is_empty(), "%{}", zoom * 100.0);
        let [ml, mt, mr, mb] = bbox(diff.iter().copied()).expect("işaret");
        let inside = text
            .iter()
            .filter(|&&i| {
                let (x, y) = (i as u32 % WIN, i as u32 / WIN);
                x + 2 >= ml && x <= mr + 2 && y + 2 >= mt && y <= mb + 2
            })
            .count();
        assert!(
            inside * 100 >= text.len() * 98,
            "%{}: metnin {inside}/{} pikseli işaretin altında",
            zoom * 100.0,
            text.len()
        );
        // İşaret metinden taşmaz: kutuları birkaç piksel payla aynıdır.
        let [tl, tt, tr, tb] = bbox(text.into_iter()).expect("metin");
        let slack = (zoom * 12.0).ceil() as u32 + 3;
        for (a, b) in [(ml, tl), (mt, tt), (mr, tr), (mb, tb)] {
            assert!(a.abs_diff(b) <= slack, "%{}: {a} ~ {b}", zoom * 100.0);
        }
    }
}

#[test]
fn highlight_follows_text_across_zoom_and_scroll() {
    check_rotation(0);
}

#[test]
fn highlight_follows_text_on_rotated_page() {
    check_rotation(90);
}

#[test]
fn drawing_is_stored_in_page_space() {
    let (_lock, lib) = library();
    let file = temp("cizim.pdf", &make_pdf(90));
    let doc = lib.open_file(&file.0, None).expect("açılmalı");
    let mut tools = Tools::default();
    let set = msg(vec![
        ("type", "tool".into()),
        ("mode", "draw".into()),
        ("color", 2.into()),
        ("width", 4.into()),
    ]);
    tools.apply(&doc, &file.0, &set, None).expect("kip");
    let layout = DocLayout::compute(&doc.page_sizes_pt(), WIN, 1.0);
    let pointer = |action: &str| msg(vec![("type", "pointer".into()), ("action", action.into())]);
    let at = |u: f32| layout.hit_test(u, 0.5, 0.0, 0.0, WIN, WIN);
    tools
        .apply(&doc, &file.0, &pointer("start"), at(0.25))
        .expect("basış");
    let drawn = tools
        .apply(&doc, &file.0, &pointer("end"), at(0.75))
        .expect("bırakış")
        .expect("çizim");
    assert_eq!(field(&drawn, "points").as_array().map(Vec::len), Some(2));
    let notes = msg(vec![
        ("type", "notes".into()),
        ("items", Value::Array(vec![drawn])),
    ]);
    let mut saved = Tools::default();
    saved.apply(&doc, &file.0, &notes, None).expect("notlar");
    for zoom in [0.5, 1.0, 4.0] {
        let page = DocLayout::compute(&doc.page_sizes_pt(), WIN, 1.0).pages[0];
        let focus = (0.5, (200.0 - page.y as f32) / page.height as f32);
        let (l, scroll, base) = render(&doc, zoom, focus, None);
        let (_, _, marked) = render(&doc, zoom, focus, Some(&saved));
        let [x0, y0, x1, y1] = bbox(changed(&base, &marked).into_iter()).expect("çizgi");
        // Yakınlık 1'deki (100,200)-(300,200) çizgisi sayfayla birlikte ölçeklenir.
        let p = l.pages[0];
        let screen = |x: f32, y: f32| {
            (
                p.x as f32 + (x - page.x as f32) / page.width as f32 * p.width as f32 - scroll.0,
                p.y as f32 + (y - page.y as f32) / page.height as f32 * p.height as f32 - scroll.1,
            )
        };
        let (from, to) = (screen(100.0, 200.0), screen(300.0, 200.0));
        let near = |got: u32, want: f32| {
            (got as f32 - want.clamp(0.0, 399.0)).abs() <= 4.0 * l.scale + 4.0
        };
        assert!(
            near(x0, from.0) && near(x1, to.0),
            "%{zoom}: {x0}..{x1} {from:?} {to:?}"
        );
        assert!(
            near(y0, from.1) && near(y1, to.1),
            "%{zoom}: {y0}..{y1} {from:?} {to:?}"
        );
    }
}

#[test]
fn errors_are_reported_not_swallowed() {
    let (_lock, lib) = library();
    let file = temp("hata.pdf", &make_pdf(0));
    let doc = lib.open_file(&file.0, None).expect("açılmalı");
    let mut tools = Tools::default();
    let layout = DocLayout::compute(&doc.page_sizes_pt(), WIN, 1.0);
    let hit = layout.hit_test(0.5, 0.5, 0.0, 0.0, WIN, WIN);
    let reverse = msg(vec![
        ("type", "pointer".into()),
        ("action", "reverse".into()),
    ]);
    assert_eq!(
        tools.apply(&doc, &file.0, &reverse, hit),
        Err("SyncTeX verisi yok")
    );
    assert!(tools.apply(&doc, &file.0, &reverse, None).is_err());
    let forward = msg(vec![
        ("type", "forward".into()),
        ("path", "/a.tex".into()),
        ("line", 1.into()),
        ("col", 1.into()),
    ]);
    assert_eq!(
        tools.apply(&doc, &file.0, &forward, None),
        Err("SyncTeX verisi yok")
    );
}
