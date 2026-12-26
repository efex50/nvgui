//! PDFium entegrasyon testleri.
//!
//! `NVGUI_PDFIUM_LIB` veya `target/pdfium/lib/libpdfium.so` bulunmazsa testler
//! sessizce atlanmaz, açık mesajla başarısız olur.

use nvgui_pdf::cache::{CACHE_MAX_BYTES, PageCache};
use nvgui_pdf::layout::{DocLayout, PageHit};
use nvgui_pdf::pdf::{Library, LinkTarget, PdfError};
use nvgui_pdf::protocol::{ErrorKind, LinkItem};
use nvgui_pdf::worker::{PdfWorker, WorkerEvent};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(10);
static PDFIUM_TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_pdfium() -> (MutexGuard<'static, ()>, Library) {
    let guard = PDFIUM_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = find_pdfium_lib();
    let lib = Library::load_from(&path).unwrap_or_else(|e| {
        panic!("PDFium yüklenemedi ({}): {e}", path.display());
    });
    (guard, lib)
}

fn find_pdfium_lib() -> PathBuf {
    if let Some(env_path) = env::var_os("NVGUI_PDFIUM_LIB")
        && !env_path.is_empty()
    {
        let p = PathBuf::from(env_path);
        assert!(
            p.is_file(),
            "NVGUI_PDFIUM_LIB geçersiz dosya gösteriyor: {}",
            p.display()
        );
        return p;
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("pdfium")
        .join("lib")
        .join("libpdfium.so");
    assert!(
        fallback.is_file(),
        "PDFium bulunamadı: ne NVGUI_PDFIUM_LIB tanımlı ne de {} mevcut (`scripts/fetch-pdfium` çalıştırın)",
        fallback.display()
    );
    fallback
}

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "nvgui-pdf-test-{}-{nanos}-{name}",
            std::process::id()
        ));
        fs::write(&path, bytes).expect("geçici PDF yazılmalı");
        Self { path }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Geçerli xref tablolı küçük bir PDF üreteci.
struct PdfBuilder {
    objects: Vec<Vec<u8>>,
}

impl PdfBuilder {
    fn new() -> Self {
        Self {
            objects: Vec::new(),
        }
    }

    fn add_obj(&mut self, body: impl AsRef<[u8]>) -> usize {
        self.objects.push(body.as_ref().to_vec());
        self.objects.len()
    }

    fn set_obj(&mut self, num: usize, body: impl AsRef<[u8]>) {
        self.objects[num - 1] = body.as_ref().to_vec();
    }

    fn add_stream(&mut self, dict_extra: &str, data: &[u8]) -> usize {
        let mut obj = format!("<< /Length {} {dict_extra} >>\nstream\n", data.len()).into_bytes();
        obj.extend_from_slice(data);
        obj.extend_from_slice(b"\nendstream");
        self.add_obj(obj)
    }

    fn finish(&self, root: usize, info: Option<usize>) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut offsets = Vec::with_capacity(self.objects.len());
        for (i, body) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref_off = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", self.objects.len() + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        let info_entry = info.map_or_else(String::new, |id| format!(" /Info {id} 0 R"));
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root {root} 0 R{info_entry} >>\nstartxref\n{xref_off}\n%%EOF\n",
                self.objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }
}

fn utf16be_hex(text: &str) -> String {
    let mut hex = String::from("FEFF");
    for u in text.encode_utf16() {
        hex.push_str(&format!("{u:04X}"));
    }
    hex
}

fn build_multi_page_pdf(page_count: usize, content_fn: impl Fn(usize) -> String) -> Vec<u8> {
    let mut b = PdfBuilder::new();
    let catalog = b.add_obj(b"");
    let pages = b.add_obj(b"");
    let font = b.add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let mut kids = Vec::with_capacity(page_count);
    for i in 0..page_count {
        let stream = b.add_stream("", content_fn(i).as_bytes());
        let page = b.add_obj(format!(
            "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {stream} 0 R >>"
        ));
        kids.push(format!("{page} 0 R"));
    }
    b.set_obj(
        pages,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {page_count} >>",
            kids.join(" ")
        ),
    );
    b.set_obj(catalog, format!("<< /Type /Catalog /Pages {pages} 0 R >>"));
    let info = b.add_obj(format!("<< /Title <{}> >>", utf16be_hex("Deneme Başlık")));
    b.finish(catalog, Some(info))
}

/// Türkçe karakterleri (`İ`, `ı`, `ş`, `Ş`, `ğ`, `Ğ`) `/ToUnicode` CMap ile taşıyan PDF.
fn build_turkish_pdf() -> Vec<u8> {
    // 0x01=İ, 0x02=ı, 0x03=ş, 0x04=Ş, 0x05=ğ, 0x06=Ğ
    let cmap = concat!(
        "/CIDInit /ProcSet findresource begin\n",
        "12 dict begin\n",
        "begincmap\n",
        "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n",
        "/CMapName /Adobe-Identity-UCS def\n",
        "/CMapType 2 def\n",
        "1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
        "6 beginbfchar\n",
        "<01> <0130>\n",
        "<02> <0131>\n",
        "<03> <015F>\n",
        "<04> <015E>\n",
        "<05> <011F>\n",
        "<06> <011E>\n",
        "endbfchar\n",
        "endcmap\n",
        "CMapName currentdict /CMap defineresource pop\n",
        "end\nend\n",
    );
    let mut b = PdfBuilder::new();
    let catalog = b.add_obj(b"");
    let pages = b.add_obj(b"");
    let tounicode = b.add_stream("", cmap.as_bytes());
    let font = b.add_obj(format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode {tounicode} 0 R >>"
    ));
    // Sayfa 1: "İstanbul ışık şehir dağ" -> <01>stanbul <02><03><02>k <03>ehir da<05>
    let s1 = b"BT /F1 20 Tf 50 700 Td <017374616E62756C200203026B20036568697220646105> Tj ET\n";
    let st1 = b.add_stream("", s1);
    let p1 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {st1} 0 R >>"
    ));
    // Sayfa 2: "istanbul IŞIK ŞEHİR DAĞ" -> istanbul I<04>IK <04>EH<01>R DA<06>
    let s2 = b"BT /F1 20 Tf 50 700 Td <697374616E62756C204904494B20044548015220444106> Tj ET\n";
    let st2 = b.add_stream("", s2);
    let p2 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {st2} 0 R >>"
    ));
    b.set_obj(
        pages,
        format!("<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R] /Count 2 >>"),
    );
    b.set_obj(catalog, format!("<< /Type /Catalog /Pages {pages} 0 R >>"));
    b.finish(catalog, None)
}

fn build_links_pdf() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    let catalog = b.add_obj(b"");
    let pages = b.add_obj(b"");
    let font = b.add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let p2_st = b.add_stream("", b"BT /F1 18 Tf 50 700 Td (Sayfa Iki) Tj ET\n");
    let p2 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {p2_st} 0 R >>"
    ));
    let p3_st = b.add_stream("", b"BT /F1 18 Tf 50 700 Td (Sayfa Uc) Tj ET\n");
    let p3 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {p3_st} 0 R >>"
    ));

    let a_goto = b.add_obj(format!(
        "<< /Type /Annot /Subtype /Link /Rect [50 700 200 730] /Border [0 0 0] /A << /S /GoTo /D [{p2} 0 R /XYZ 0 600 0] >> >>"
    ));
    let a_dest = b.add_obj(format!(
        "<< /Type /Annot /Subtype /Link /Rect [50 650 200 680] /Border [0 0 0] /Dest [{p3} 0 R /Fit] >>"
    ));
    let a_https = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 600 250 630] /Border [0 0 0] /A << /S /URI /URI (https://example.com/ok) >> >>",
    );
    let a_mailto = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 550 250 580] /Border [0 0 0] /A << /S /URI /URI (mailto:user@example.com) >> >>",
    );
    let a_js = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 500 250 530] /Border [0 0 0] /A << /S /JavaScript /JS (app.alert(1)) >> >>",
    );
    let a_launch = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 450 250 480] /Border [0 0 0] /A << /S /Launch /F (sh) >> >>",
    );
    let a_gotor = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 400 250 430] /Border [0 0 0] /A << /S /GoToR /F (other.pdf) /D [0 /Fit] >> >>",
    );
    let a_bad_uri = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 350 250 380] /Border [0 0 0] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>",
    );
    let a_file_uri = b.add_obj(
        b"<< /Type /Annot /Subtype /Link /Rect [50 300 250 330] /Border [0 0 0] /A << /S /URI /URI (file:///etc/passwd) >> >>",
    );
    let p1_st = b.add_stream(
        "",
        b"BT /F1 14 Tf 50 710 Td (Ic Link) Tj 0 -460 Td (https://rust-lang.org) Tj ET\n",
    );
    let p1 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] /Resources << /Font << /F1 {font} 0 R >> >> /Contents {p1_st} 0 R /Annots [{a_goto} 0 R {a_dest} 0 R {a_https} 0 R {a_mailto} 0 R {a_js} 0 R {a_launch} 0 R {a_gotor} 0 R {a_bad_uri} 0 R {a_file_uri} 0 R] >>"
    ));
    b.set_obj(
        pages,
        format!("<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R {p3} 0 R] /Count 3 >>"),
    );
    b.set_obj(catalog, format!("<< /Type /Catalog /Pages {pages} 0 R >>"));
    b.finish(catalog, None)
}

fn build_outline_pdf(cyclic: bool) -> Vec<u8> {
    let mut b = PdfBuilder::new();
    let catalog = b.add_obj(b"");
    let pages = b.add_obj(b"");
    let p1 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] >>"
    ));
    let p2 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 600 800] >>"
    ));
    let outlines = b.add_obj(b"");
    let bm1 = b.add_obj(b"");
    let bm2 = b.add_obj(b"");
    let bm1_1 = b.add_obj(b"");
    b.set_obj(
        bm1_1,
        format!(
            "<< /Title <{}> /Parent {bm1} 0 R /Dest [{p2} 0 R /Fit] {} >>",
            utf16be_hex("Alt Bölüm"),
            if cyclic {
                format!("/First {bm1} 0 R /Last {bm1} 0 R")
            } else {
                String::new()
            }
        ),
    );
    b.set_obj(
        bm1,
        format!(
            "<< /Title <{}> /Parent {outlines} 0 R /Next {bm2} 0 R /First {bm1_1} 0 R /Last {bm1_1} 0 R /Dest [{p1} 0 R /Fit] >>",
            utf16be_hex("Giriş")
        ),
    );
    b.set_obj(
        bm2,
        format!(
            "<< /Title <{}> /Parent {outlines} 0 R /Prev {bm1} 0 R /Dest [{p2} 0 R /Fit] {} >>",
            utf16be_hex("Sonuç"),
            if cyclic {
                format!("/Next {bm1} 0 R")
            } else {
                String::new()
            }
        ),
    );
    b.set_obj(
        outlines,
        format!("<< /Type /Outlines /First {bm1} 0 R /Last {bm2} 0 R /Count 2 >>"),
    );
    b.set_obj(
        pages,
        format!("<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R] /Count 2 >>"),
    );
    b.set_obj(
        catalog,
        format!("<< /Type /Catalog /Pages {pages} 0 R /Outlines {outlines} 0 R >>"),
    );
    b.finish(catalog, None)
}

fn build_rotate_and_crop_pdf() -> Vec<u8> {
    let mut b = PdfBuilder::new();
    let catalog = b.add_obj(b"");
    let pages = b.add_obj(b"");
    // Sayfa 1: MediaBox 400x600, /Rotate 90 -> etkin boyut 600x400.
    // PDF koordinatında sol-alt (0..200, 0..300) kırmızı; 90° saat yönünde sol-üst olur.
    let s1 = b.add_stream(
        "",
        b"1 0 0 rg 0 0 200 300 re f 0 0 1 rg 200 300 200 300 re f\n",
    );
    let p1 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 400 600] /Rotate 90 /Contents {s1} 0 R >>"
    ));
    // Sayfa 2: MediaBox 400x600, CropBox [50 100 250 400] -> etkin boyut 200x300.
    // CropBox dışı mavi, içi kırmızı.
    let s2 = b.add_stream(
        "",
        b"0 0 1 rg 0 0 400 600 re f 1 0 0 rg 50 100 200 300 re f\n",
    );
    let p2 = b.add_obj(format!(
        "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 400 600] /CropBox [50 100 250 400] /Contents {s2} 0 R >>"
    ));
    b.set_obj(
        pages,
        format!("<< /Type /Pages /Kids [{p1} 0 R {p2} 0 R] /Count 2 >>"),
    );
    b.set_obj(catalog, format!("<< /Type /Catalog /Pages {pages} 0 R >>"));
    b.finish(catalog, None)
}

#[test]
fn three_hundred_pages_renders_only_visible_and_region_on_zoom() {
    let (_guard, lib) = lock_pdfium();
    let pdf = build_multi_page_pdf(300, |i| {
        format!("BT /F1 18 Tf 50 700 Td (Sayfa {}) Tj ET\n", i + 1)
    });
    let doc = lib
        .open_bytes(pdf, None)
        .expect("300 sayfalık PDF açılmalı");
    assert_eq!(doc.page_count(), 300);
    assert_eq!(doc.title(), "Deneme Başlık");

    let sizes = doc.page_sizes_pt();
    let layout = DocLayout::compute(&sizes, 600, 1.0);
    let mut cache = PageCache::default();
    let mut buf = vec![0u8; 600 * 600 * 4];
    let empty_hl = HashMap::new();

    cache.render_viewport(
        &doc, 1, &layout, 0.0, 0.0, 600, 600, &empty_hl, &mut buf, 2400,
    );
    assert_eq!(cache.last_rasterized_pages(), &[0]);
    assert_eq!(cache.rasterized_count(), 1);

    let y150 = layout.pages[149].y as f32;
    cache.render_viewport(
        &doc, 1, &layout, 0.0, y150, 600, 600, &empty_hl, &mut buf, 2400,
    );
    assert_eq!(cache.last_rasterized_pages(), &[149]);
    assert_eq!(cache.rasterized_count(), 2);

    // Büyük zoom'da tam sayfa yerine yalnızca görünen bölge çizilir.
    let zoomed = DocLayout::compute(&sizes, 600, 8.0);
    cache.render_viewport(
        &doc, 1, &zoomed, 0.0, 0.0, 600, 600, &empty_hl, &mut buf, 2400,
    );
    assert!(cache.region_renders() >= 1);
    assert_eq!(cache.last_rasterized_pages(), &[0]);
}

#[test]
fn rgba_channel_order_rotate_and_cropbox_are_correct() {
    let (_guard, lib) = lock_pdfium();
    let doc = lib
        .open_bytes(build_rotate_and_crop_pdf(), None)
        .expect("döndürülmüş PDF açılmalı");
    let sizes = doc.page_sizes_pt();
    assert!((sizes[0].0 - 600.0).abs() < 0.5 && (sizes[0].1 - 400.0).abs() < 0.5);
    assert!((sizes[1].0 - 200.0).abs() < 0.5 && (sizes[1].1 - 300.0).abs() < 0.5);

    let p1 = doc.load_page(0).expect("p1");
    let mut buf1 = vec![0u8; 600 * 400 * 4];
    assert!(p1.render_region(&mut buf1, 600, 400, 600 * 4, 0, 0, 600, 400));
    // Sol-üst (50, 50) kırmızı olmalı (RGBA sırası: R=255, G=0, B=0).
    let tl = &buf1[(50 * 600 + 50) * 4..(50 * 600 + 50) * 4 + 4];
    assert_eq!(tl, &[255, 0, 0, 255], "BGRA/RGBA ters olabilir");
    // Sağ-alt (500, 300) mavi olmalı.
    let br = &buf1[(300 * 600 + 500) * 4..(300 * 600 + 500) * 4 + 4];
    assert_eq!(br, &[0, 0, 255, 255]);

    // CropBox yalnızca kırmızı iç bölgeyi göstermeli.
    let p2 = doc.load_page(1).expect("p2");
    let mut buf2 = vec![0u8; 200 * 300 * 4];
    assert!(p2.render_region(&mut buf2, 200, 300, 200 * 4, 0, 0, 200, 300));
    assert_eq!(&buf2[0..4], &[255, 0, 0, 255]);
    let corner = &buf2[(299 * 200 + 199) * 4..(299 * 200 + 199) * 4 + 4];
    assert_eq!(corner, &[255, 0, 0, 255]);
}

#[test]
fn links_filter_unsafe_actions_and_detect_web_links() {
    let (_guard, lib) = lock_pdfium();
    let doc = lib.open_bytes(build_links_pdf(), None).expect("link PDF");
    let p1 = doc.load_page(0).expect("p1");

    // Tüm zararlı eylemler (JS, Launch, GoToR, javascript:, file:) elenmeli.
    let items = p1.links();
    let internal_pages: Vec<usize> = items
        .iter()
        .filter_map(|it| match it {
            LinkItem::Internal { page, .. } => Some(*page),
            LinkItem::External { .. } => None,
        })
        .collect();
    let external_urls: Vec<&str> = items
        .iter()
        .filter_map(|it| match it {
            LinkItem::External { url, .. } => Some(url.as_str()),
            LinkItem::Internal { .. } => None,
        })
        .collect();
    assert_eq!(internal_pages, vec![2, 3]);
    assert!(external_urls.contains(&"https://example.com/ok"));
    assert!(external_urls.contains(&"mailto:user@example.com"));
    assert!(external_urls.contains(&"https://rust-lang.org"));
    assert!(
        external_urls
            .iter()
            .all(|u| u.starts_with("https://") || u.starts_with("mailto:")),
        "güvensiz bağlantı sızdı: {external_urls:?}"
    );

    // Tıklama çözümleme: PDF noktası -> cihaz Y (600x800, y=715 -> dev_y=85)
    assert!(matches!(
        p1.link_at(100, 85, 600, 800),
        Some(LinkTarget::Internal { page: 2, .. })
    ));
    // Launch / JS / GoToR / file: tıklanınca yok sayılır.
    assert_eq!(p1.link_at(100, 285, 600, 800), None); // JS (y=515)
    assert_eq!(p1.link_at(100, 335, 600, 800), None); // Launch (y=465)
    assert_eq!(p1.link_at(100, 385, 600, 800), None); // GoToR (y=415)
    assert_eq!(p1.link_at(100, 485, 600, 800), None); // file: (y=315)
    // Düz metin web bağlantısı (y~250 -> dev_y~550)
    assert_eq!(
        p1.link_at(100, 545, 600, 800),
        Some(LinkTarget::External {
            url: "https://rust-lang.org".into()
        })
    );
}

#[test]
fn outline_supports_unicode_and_breaks_cycles() {
    let (_guard, lib) = lock_pdfium();
    let doc = lib
        .open_bytes(build_outline_pdf(false), None)
        .expect("outline PDF");
    let items = doc.outline();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].title, "Giriş");
    assert_eq!(items[0].level, 0);
    assert_eq!(items[0].page, 1);
    assert_eq!(items[1].title, "Alt Bölüm");
    assert_eq!(items[1].level, 1);
    assert_eq!(items[1].page, 2);
    assert_eq!(items[2].title, "Sonuç");
    assert_eq!(items[2].level, 0);
    assert_eq!(items[2].page, 2);

    let cyclic = lib
        .open_bytes(build_outline_pdf(true), None)
        .expect("döngüsel outline PDF");
    let c_items = cyclic.outline();
    assert_eq!(c_items.len(), 3);
}

#[test]
fn corrupted_pdf_and_encrypted_fixture() {
    let (_guard, lib) = lock_pdfium();
    assert!(matches!(
        lib.open_bytes(b"bozuk veri".to_vec(), None),
        Err(PdfError::Open(_))
    ));
    assert!(matches!(
        lib.open_bytes(Vec::new(), None),
        Err(PdfError::Open(_))
    ));

    let enc_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/encrypted.pdf");
    assert!(matches!(
        lib.open_file(&enc_path, None),
        Err(PdfError::Password)
    ));
    assert!(matches!(
        lib.open_file(&enc_path, Some("yanlis")),
        Err(PdfError::Password)
    ));
    let doc = lib
        .open_file(&enc_path, Some("gizli"))
        .expect("doğru parolayla şifreli PDF açılmalı");
    assert_eq!(doc.title(), "Gizli Baslik");
    let text = doc
        .load_page(0)
        .and_then(|p| p.load_text().map(|tp| tp.full_text()))
        .unwrap_or_default();
    assert!(text.contains("Sifreli icerik"), "metin: {text:?}");
}

#[test]
fn turkish_case_insensitive_search() {
    let (_guard, lib) = lock_pdfium();
    let doc = lib
        .open_bytes(build_turkish_pdf(), None)
        .expect("Türkçe PDF");
    let p1 = doc.load_page(0).expect("p1");
    let t1 = p1.load_text().expect("t1");
    let p2 = doc.load_page(1).expect("p2");
    let t2 = p2.load_text().expect("t2");

    let text1 = t1.full_text();
    let text2 = t2.full_text();
    assert!(text1.contains("İstanbul"), "p1: {text1:?}");
    assert!(text1.contains("ışık"), "p1: {text1:?}");
    assert!(text1.contains("şehir"), "p1: {text1:?}");
    assert!(text1.contains("dağ"), "p1: {text1:?}");
    assert!(text2.contains("istanbul"), "p2: {text2:?}");
    assert!(text2.contains("IŞIK"), "p2: {text2:?}");
    assert!(text2.contains("ŞEHİR"), "p2: {text2:?}");
    assert!(text2.contains("DAĞ"), "p2: {text2:?}");

    // ş/Ş ve ğ/Ğ her iki sayfada da büyük/küçük harf duyarsız eşleşmeli.
    assert_eq!(t1.find_all("ŞEHİR").len(), 1, "p1 ŞEHİR");
    assert_eq!(t2.find_all("şehir").len(), 1, "p2 şehir");
    assert_eq!(t1.find_all("DAĞ").len(), 1, "p1 DAĞ");
    assert_eq!(t2.find_all("dağ").len(), 1, "p2 dağ");
    // İ/i ve ı/I eşleşmeleri (vurgulama dikdörtgeni dahil)
    assert_eq!(t1.find_all("istanbul").len(), 1, "p1 istanbul");
    assert_eq!(t2.find_all("İstanbul").len(), 1, "p2 İstanbul");
    let isik_hits = t1.find_all("IŞIK");
    assert_eq!(isik_hits.len(), 1, "p1 IŞIK");
    assert!(
        !t1.hit_rects_page(isik_hits[0]).is_empty(),
        "IŞIK vurgu dikdörtgeni"
    );
    assert_eq!(t2.find_all("ışık").len(), 1, "p2 ışık");
    assert_eq!(t1.find_all("İSTANBUL").len(), 1, "p1 İSTANBUL");
    assert_eq!(t2.find_all("İSTANBUL").len(), 1, "p2 İSTANBUL");
}

#[test]
fn worker_preserves_old_doc_on_failed_reload_and_wraps_search() {
    let (_guard, _lib) = lock_pdfium();
    let pdf = build_multi_page_pdf(4, |i| {
        if i == 0 || i == 2 {
            format!("BT /F1 18 Tf 50 700 Td (hedef sayfa {}) Tj ET\n", i + 1)
        } else {
            format!("BT /F1 18 Tf 50 700 Td (bos {}) Tj ET\n", i + 1)
        }
    });
    let file = TempFile::new("reload.pdf", &pdf);
    let mut worker = PdfWorker::spawn(CACHE_MAX_BYTES);

    worker.open(1, file.path.clone(), None);
    let (doc_gen, sizes) = match worker.recv_timeout(TIMEOUT).expect("loaded") {
        WorkerEvent::Loaded {
            id,
            doc_gen,
            page_sizes_pt,
            ..
        } => {
            assert_eq!(id, 1);
            assert_eq!(page_sizes_pt.len(), 4);
            (doc_gen, page_sizes_pt)
        }
        other => panic!("beklenmeyen olay: {other:?}"),
    };

    // Sayfa 2'den (index=1) başlayınca en yakın ileri eşleşme sayfa 3'tedir (index=2).
    worker.search(10, "hedef".into(), 1);
    let mut saw_done = false;
    let mut first_jump_page = None;
    let mut last_matches = (0, 0);
    while !saw_done {
        match worker.recv_timeout(TIMEOUT).expect("matches") {
            WorkerEvent::Matches {
                id,
                count,
                current,
                done,
                jump,
                ..
            } => {
                assert_eq!(id, 10);
                if first_jump_page.is_none()
                    && let Some(j) = jump
                {
                    first_jump_page = Some(j.page);
                }
                last_matches = (count, current);
                saw_done = done;
            }
            other => panic!("beklenmeyen olay: {other:?}"),
        }
    }
    assert_eq!(first_jump_page, Some(3));
    assert_eq!(last_matches, (2, 2)); // [sayfa1, sayfa3] içinde seçili olan sayfa3 (2/2)

    // İleri adım sayfa 1'e sarar.
    worker.search_step(1);
    match worker.recv_timeout(TIMEOUT).expect("step") {
        WorkerEvent::Matches {
            count,
            current,
            jump,
            ..
        } => {
            assert_eq!((count, current), (2, 1));
            assert_eq!(jump.map(|j| j.page), Some(1));
        }
        other => panic!("beklenmeyen olay: {other:?}"),
    }

    // Dosyayı bozup aynı yolu yeniden aç: error gelir, eski belge yaşamaya devam eder.
    fs::write(&file.path, b"yarim yazilmis pdf").expect("bozuk yazma");
    worker.open(2, file.path.clone(), None);
    match worker.recv_timeout(TIMEOUT).expect("open error") {
        WorkerEvent::OpenError { id, kind, .. } => {
            assert_eq!(id, 2);
            assert_eq!(kind, ErrorKind::Open);
        }
        other => panic!("beklenmeyen olay: {other:?}"),
    }
    worker.request_text(1);
    match worker.recv_timeout(TIMEOUT).expect("eski belge metni") {
        WorkerEvent::Text { page, text } => {
            assert_eq!(page, 1);
            assert!(text.contains("hedef sayfa 1"), "metin: {text:?}");
        }
        other => panic!("beklenmeyen olay: {other:?}"),
    }

    // Çizim + stale seq atlama kontrolü: arka arkaya gönder, son seq tamamlanır.
    let layout = DocLayout::compute(&sizes, 400, 1.0);
    let _s1 = worker.request_render(doc_gen, layout.clone(), 0.0, 0.0, 400, 300);
    let s2 = worker.request_render(doc_gen, layout, 0.0, 200.0, 400, 300);
    let mut got_latest = false;
    while !got_latest {
        match worker.recv_timeout(TIMEOUT).expect("frame") {
            WorkerEvent::Frame(f) => {
                if f.seq == s2 {
                    got_latest = true;
                }
            }
            other => panic!("beklenmeyen olay: {other:?}"),
        }
    }
    // Kısa bir süre içinde has_pending düşmeli.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while worker.has_pending() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(!worker.has_pending());

    // Başka bir bozuk dosya: eski belge kapanır, yanıltıcı biçimde ekranda kalmaz.
    let other = TempFile::new("baska.pdf", b"bozuk");
    worker.open(3, other.path.clone(), None);
    match worker.recv_timeout(TIMEOUT).expect("open error") {
        WorkerEvent::OpenError { cleared, .. } => assert!(cleared.is_some_and(|g| g != doc_gen)),
        other => panic!("beklenmeyen olay: {other:?}"),
    }
    worker.request_text(1);
    match worker.recv_timeout(TIMEOUT).expect("boş metin") {
        WorkerEvent::Text { text, .. } => assert!(text.is_empty()),
        other => panic!("beklenmeyen olay: {other:?}"),
    }

    // Klik çözümleme eski doc_gen'de yok sayılır.
    worker.click(
        doc_gen + 99,
        PageHit {
            page_index: 0,
            dev_x: 10,
            dev_y: 10,
            page_w: 600,
            page_h: 800,
        },
    );
}
