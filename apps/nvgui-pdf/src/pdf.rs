//! PDFium üzerinde güvenli, `unsafe` içermeyen PDF arayüzü.
//!
//! Ömürler (`Page<'doc>`, `TextPage<'page>`, `SearchHandle<'text>`, `WebLinks<'text>`)
//! kapatma sırasını derleme zamanında zorlar. Tüm tipler `!Send`/`!Sync`'tir.

use crate::ffi::{
    self, FPDF_ERR_PASSWORD, FpdfBookmark, FpdfDest, FpdfDocument, FpdfLink, FpdfPage,
    FpdfPageLink, FpdfSchHandle, FpdfTextPage, PDFACTION_GOTO, PDFACTION_URI, PdfiumApi,
};
use crate::layout::sanitize_page_size_pt;
use crate::protocol::{LinkItem, OutlineItem};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::File;
use std::io::Read;
use std::marker::PhantomData;
use std::path::Path;
use thiserror::Error;

/// Belge dosyası için üst sınır (512 MiB).
pub const MAX_PDF_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Tek sayfa metin çıkarım üst sınırı (UTF-16 birimi).
const MAX_PAGE_TEXT_CHARS: usize = 4 * 1024 * 1024;
/// Başlık ve yer imi başlığı bayt sınırı.
const MAX_META_BYTES: usize = 64 * 1024;
const MAX_OUTLINE_TITLE_BYTES: usize = 512;
const MAX_OUTLINE_DEPTH: u32 = 64;
const MAX_OUTLINE_ITEMS: usize = 4096;
const MAX_PAGE_LINKS: usize = 1024;

#[derive(Debug, Error)]
pub enum PdfError {
    #[error("{0}")]
    Library(String),
    #[error("parola gerekli veya hatalı")]
    Password,
    #[error("{0}")]
    Open(String),
}

/// Dış URI'leri yalnızca `http`, `https` ve `mailto` şemalarıyla sınırlar.
/// Denetim karakterlerini ve diğer tüm şemaları (`javascript:`, `file:`, vb.) reddeder.
pub fn sanitize_external_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let (scheme, rest) = trimmed.split_once(':')?;
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let after = rest.strip_prefix("//")?;
        if after.is_empty() {
            return None;
        }
        return Some(trimmed.to_owned());
    }
    if scheme.eq_ignore_ascii_case("mailto") && !rest.is_empty() {
        return Some(trimmed.to_owned());
    }
    None
}

/// `\r\n` ve tek `\r` satır sonlarını `\n` yapar.
pub fn normalize_line_endings(input: &str) -> String {
    if !input.contains('\r') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn fold_turkish_char(c: char, out: &mut Vec<char>) {
    match c {
        'I' | 'ı' => out.push('ı'),
        'İ' | 'i' => out.push('i'),
        other => out.extend(other.to_lowercase()),
    }
}

fn find_turkish_case_insensitive(haystack: &str, needle: &str) -> Vec<SearchHit> {
    let mut folded_needle = Vec::new();
    for c in needle.chars() {
        fold_turkish_char(c, &mut folded_needle);
    }
    if folded_needle.is_empty() {
        return Vec::new();
    }
    let mut folded_hay = Vec::new();
    // Her katlanmış karakterin `haystack` içindeki UTF-16 başlangıç/bitiş indeksi.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut utf16_pos = 0usize;
    let mut tmp = Vec::with_capacity(2);
    for c in haystack.chars() {
        let len16 = c.len_utf16();
        tmp.clear();
        fold_turkish_char(c, &mut tmp);
        for fc in &tmp {
            folded_hay.push(*fc);
            spans.push((utf16_pos, utf16_pos + len16));
        }
        utf16_pos += len16;
    }
    let nlen = folded_needle.len();
    if folded_hay.len() < nlen {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut i = 0;
    while i + nlen <= folded_hay.len() {
        if folded_hay[i..i + nlen] == folded_needle[..] {
            let start = spans[i].0;
            let end = spans[i + nlen - 1].1;
            hits.push(SearchHit {
                start,
                count: end.saturating_sub(start),
            });
            i += nlen;
        } else {
            i += 1;
        }
    }
    hits
}

fn truncate_utf8_owned(mut s: String, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s
}

/// PDFium kitaplık tutamacı (yalnızca tek iş parçacığında kullanılmalı).
pub struct Library {
    api: &'static PdfiumApi,
    _not_send: PhantomData<*mut ()>,
}

impl Library {
    pub fn load() -> Result<Self, PdfError> {
        let api = ffi::global_api().map_err(PdfError::Library)?;
        Ok(Self {
            api,
            _not_send: PhantomData,
        })
    }

    /// Belirtilen yoldaki PDFium kitaplığını yükler (testler için).
    pub fn load_from(path: &Path) -> Result<Self, PdfError> {
        let api = ffi::global_api_from(path).map_err(PdfError::Library)?;
        Ok(Self {
            api,
            _not_send: PhantomData,
        })
    }

    /// Dosyayı belleğe okuyarak açar (`mmap` veya dosya yolu tutmaz; LaTeX yerinde yazabilir).
    pub fn open_file(&self, path: &Path, password: Option<&str>) -> Result<Document, PdfError> {
        let mut file = File::open(path)
            .map_err(|e| PdfError::Open(format!("dosya açılamadı ({}): {e}", path.display())))?;
        let meta = file
            .metadata()
            .map_err(|e| PdfError::Open(format!("dosya bilgisi okunamadı: {e}")))?;
        if !meta.is_file() {
            return Err(PdfError::Open("hedef normal bir dosya değil".into()));
        }
        if meta.len() > MAX_PDF_FILE_BYTES {
            return Err(PdfError::Open(format!(
                "dosya çok büyük ({} bayt, sınır {MAX_PDF_FILE_BYTES})",
                meta.len()
            )));
        }
        let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024 * 1024));
        (&mut file)
            .take(MAX_PDF_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| PdfError::Open(format!("dosya okunamadı: {e}")))?;
        if bytes.len() as u64 > MAX_PDF_FILE_BYTES {
            return Err(PdfError::Open("dosya boyut sınırını aştı".into()));
        }
        self.open_bytes(bytes, password)
    }

    /// Bellek içi PDF baytlarından belge açar; tampon belge yaşadıkça tutulur.
    pub fn open_bytes(&self, bytes: Vec<u8>, password: Option<&str>) -> Result<Document, PdfError> {
        if bytes.is_empty() {
            return Err(PdfError::Open("PDF dosyası boş".into()));
        }
        let pw_cstr = match password {
            Some(p) if !p.is_empty() => Some(CString::new(p).map_err(|_| PdfError::Password)?),
            _ => None,
        };
        let boxed = bytes.into_boxed_slice();
        let raw = self
            .api
            .load_mem_document(&boxed, pw_cstr.as_ref())
            .map_err(|code| {
                if code == FPDF_ERR_PASSWORD {
                    PdfError::Password
                } else {
                    PdfError::Open(format!("PDF açılamadı (PDFium hata kodu {code})"))
                }
            })?;
        Ok(Document {
            api: self.api,
            raw,
            _bytes: boxed,
            _not_send: PhantomData,
        })
    }
}

/// Açık PDF belgesi. `Drop` önce `FPDF_CloseDocument` çağırır, ardından `_bytes` serbest bırakılır.
pub struct Document {
    api: &'static PdfiumApi,
    raw: FpdfDocument,
    _bytes: Box<[u8]>,
    _not_send: PhantomData<*mut ()>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget {
    /// 1 tabanlı hedef sayfa ve isteğe bağlı sayfa içi dikey oran (`0..=1`, üst=0).
    Internal { page: usize, frac: Option<f32> },
    /// Doğrulanmış dış URI (`http`, `https` veya `mailto`).
    External { url: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchHit {
    /// 0 tabanlı karakter indeksi.
    pub start: usize,
    /// Eşleşen UTF-16 karakter sayısı.
    pub count: usize,
}

impl Document {
    pub fn page_count(&self) -> usize {
        self.api.page_count(self.raw)
    }

    /// Sayfa boyutlarını (pt) sayfayı yüklemeden alır ve bozuk değerleri kırpar.
    pub fn page_sizes_pt(&self) -> Vec<(f32, f32)> {
        let count = self.page_count();
        let mut sizes = Vec::with_capacity(count);
        for i in 0..count {
            let (w, h) = self.api.page_size_pt(self.raw, i).unwrap_or((612.0, 792.0));
            sizes.push(sanitize_page_size_pt(w, h));
        }
        sizes
    }

    pub fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&self._bytes))
    }

    pub fn citation_info(&self) -> String {
        let mut fields: Vec<_> = ["DOI", "Subject", "Keywords", "Title"]
            .into_iter()
            .filter_map(|key| CString::new(key).ok())
            .map(|key| self.api.meta_text(self.raw, &key, MAX_META_BYTES))
            .collect();
        if let Some(page) = self.load_page(0)
            && let Some(text) = page.load_text()
        {
            fields.push(text.range_text(0, text.char_count().min(65536)));
        }
        fields.join("\n")
    }

    pub fn title(&self) -> String {
        let Ok(tag) = CString::new("Title") else {
            return String::new();
        };
        let raw = self.api.meta_text(self.raw, &tag, MAX_META_BYTES);
        raw.trim().to_owned()
    }

    pub fn load_page(&self, page_index: usize) -> Option<Page<'_>> {
        let raw = self.api.load_page(self.raw, page_index)?;
        Some(Page {
            doc: self,
            page_index,
            raw,
            _not_send: PhantomData,
        })
    }

    /// Döngüsel, aşırı derin ve aşırı kalabalık ağaçlara karşı sınırlı yer imi ağacı çıkarır.
    pub fn outline(&self) -> Vec<OutlineItem> {
        let page_count = self.page_count();
        let mut items = Vec::new();
        let mut visited = HashSet::new();
        self.walk_bookmarks(None, 0, page_count, &mut visited, &mut items);
        items
    }

    fn walk_bookmarks(
        &self,
        parent: Option<FpdfBookmark>,
        level: u32,
        page_count: usize,
        visited: &mut HashSet<usize>,
        out: &mut Vec<OutlineItem>,
    ) {
        if level >= MAX_OUTLINE_DEPTH || out.len() >= MAX_OUTLINE_ITEMS {
            return;
        }
        let parent_ptr = parent.unwrap_or(std::ptr::null_mut());
        let mut cursor = self.api.bookmark_first_child(self.raw, parent_ptr);
        while let Some(bm) = cursor {
            if out.len() >= MAX_OUTLINE_ITEMS {
                break;
            }
            if !visited.insert(bm as usize) {
                break;
            }
            let dest = self.resolve_bookmark_dest(bm);
            let page = dest
                .and_then(|d| self.api.dest_page_index(self.raw, d))
                .filter(|&idx| idx < page_count)
                .map(|idx| idx + 1);
            let child_level = if let Some(page_num) = page {
                let title = truncate_utf8_owned(
                    self.api
                        .bookmark_title(bm, MAX_OUTLINE_TITLE_BYTES * 2)
                        .trim()
                        .to_owned(),
                    MAX_OUTLINE_TITLE_BYTES,
                );
                out.push(OutlineItem {
                    title,
                    level,
                    page: page_num,
                });
                level + 1
            } else {
                level
            };
            self.walk_bookmarks(Some(bm), child_level, page_count, visited, out);
            cursor = self.api.bookmark_next_sibling(self.raw, bm);
        }
    }

    fn resolve_bookmark_dest(&self, bm: FpdfBookmark) -> Option<FpdfDest> {
        if let Some(act) = self.api.bookmark_action(bm) {
            return match self.api.action_type(act) {
                PDFACTION_GOTO => self
                    .api
                    .action_dest(self.raw, act)
                    .or_else(|| self.api.bookmark_dest(self.raw, bm)),
                // GoToR, Launch, JavaScript, URI vb. iç yer imi olarak atlama yapmaz.
                _ => None,
            };
        }
        self.api.bookmark_dest(self.raw, bm)
    }

    fn resolve_link_target(&self, link: FpdfLink) -> Option<LinkTarget> {
        // Önce eylem türünü kontrol et: PDFium'un `FPDFLink_GetDest` çağrısı
        // `GoToR` içindeki uzak sayfa indeksini yerel hedef gibi döndürebilir.
        if let Some(act) = self.api.link_action(link) {
            return match self.api.action_type(act) {
                PDFACTION_GOTO => {
                    let dest = self
                        .api
                        .action_dest(self.raw, act)
                        .or_else(|| self.api.link_dest(self.raw, link))?;
                    self.dest_to_target(dest)
                }
                PDFACTION_URI => {
                    let raw_uri = self.api.action_uri(self.raw, act)?;
                    let url = sanitize_external_url(&raw_uri)?;
                    Some(LinkTarget::External { url })
                }
                // Launch, JavaScript, GoToR, EmbeddedGoTo ve bilinmeyen eylemler yok sayılır.
                _ => None,
            };
        }
        let dest = self.api.link_dest(self.raw, link)?;
        self.dest_to_target(dest)
    }

    fn dest_to_target(&self, dest: FpdfDest) -> Option<LinkTarget> {
        let idx = self.api.dest_page_index(self.raw, dest)?;
        if idx >= self.page_count() {
            return None;
        }
        let frac = self.api.dest_location_y(dest).and_then(|y_pt| {
            let (_, h_pt) = self.api.page_size_pt(self.raw, idx)?;
            if !h_pt.is_finite() || h_pt <= 0.0 {
                return None;
            }
            // PDF koordinatında Y aşağıdan yukarıdır; üst kenar=0.0, alt kenar=1.0.
            Some(((h_pt - y_pt) / h_pt).clamp(0.0, 1.0))
        });
        Some(LinkTarget::Internal {
            page: idx + 1,
            frac,
        })
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        self.api.close_document(self.raw);
    }
}

/// Açık PDF sayfası.
pub struct Page<'doc> {
    doc: &'doc Document,
    page_index: usize,
    raw: FpdfPage,
    _not_send: PhantomData<*mut ()>,
}

impl<'doc> Page<'doc> {
    pub fn size(&self) -> Option<(f32, f32)> {
        self.doc.api.page_size_pt(self.doc.raw, self.page_index)
    }

    pub fn index(&self) -> usize {
        self.page_index
    }

    /// Sayfanın `[crop_x..crop_x+bmp_w, crop_y..crop_y+bmp_h]` bölgesini RGBA8 olarak çizer.
    #[allow(clippy::too_many_arguments)]
    pub fn render_region(
        &self,
        dst: &mut [u8],
        bmp_w: u32,
        bmp_h: u32,
        stride: u32,
        crop_x: u32,
        crop_y: u32,
        full_w: u32,
        full_h: u32,
    ) -> bool {
        self.doc.api.render_page_region(
            self.raw, dst, bmp_w, bmp_h, stride, crop_x, crop_y, full_w, full_h,
        )
    }

    pub fn device_to_page(
        &self,
        page_w: i32,
        page_h: i32,
        dev_x: i32,
        dev_y: i32,
    ) -> Option<(f64, f64)> {
        self.doc
            .api
            .device_to_page(self.raw, page_w, page_h, dev_x, dev_y)
    }

    pub fn page_to_device(
        &self,
        page_w: i32,
        page_h: i32,
        page_x: f64,
        page_y: f64,
    ) -> Option<(i32, i32)> {
        self.doc
            .api
            .page_to_device(self.raw, page_w, page_h, page_x, page_y)
    }

    /// PDF sayfa dikdörtgenini `[left, top, right, bottom]` tam sayfa cihaz dikdörtgenine
    /// `[x0, y0, x1, y1]` çevirir (`/Rotate` ve `CropBox` dahil).
    pub fn page_rect_to_device(
        &self,
        page_w: i32,
        page_h: i32,
        rect: [f64; 4],
    ) -> Option<[i32; 4]> {
        let (ax, ay) = self.page_to_device(page_w, page_h, rect[0], rect[1])?;
        let (bx, by) = self.page_to_device(page_w, page_h, rect[2], rect[3])?;
        let x0 = ax.min(bx).clamp(0, page_w);
        let x1 = ax.max(bx).clamp(0, page_w);
        let y0 = ay.min(by).clamp(0, page_h);
        let y1 = ay.max(by).clamp(0, page_h);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some([x0, y0, x1, y1])
    }

    pub fn load_text(&self) -> Option<TextPage<'_>> {
        let raw = self.doc.api.text_load_page(self.raw)?;
        Some(TextPage {
            api: self.doc.api,
            raw,
            _parent: PhantomData,
            _not_send: PhantomData,
        })
    }

    /// Cihaz koordinatındaki (`dev_x`, `dev_y`) bağlantıyı (not veya düz metin web linki) çözer.
    pub fn link_at(&self, dev_x: i32, dev_y: i32, page_w: i32, page_h: i32) -> Option<LinkTarget> {
        let (px, py) = self.device_to_page(page_w, page_h, dev_x, dev_y)?;
        if let Some(link) = self.doc.api.link_at_point(self.raw, px, py)
            && let Some(target) = self.doc.resolve_link_target(link)
        {
            return Some(target);
        }
        let tp = self.load_text()?;
        let wl = tp.web_links()?;
        let count = wl.count();
        for i in 0..count {
            let rects = wl.rects(i);
            let inside = rects.iter().any(|r| {
                let x0 = r[0].min(r[2]);
                let x1 = r[0].max(r[2]);
                let y0 = r[1].min(r[3]);
                let y1 = r[1].max(r[3]);
                px >= x0 && px <= x1 && py >= y0 && py <= y1
            });
            if inside && let Some(url) = sanitize_external_url(&wl.url(i)) {
                return Some(LinkTarget::External { url });
            }
        }
        None
    }

    /// Sayfadaki tüm geçerli bağlantıları (not + düz metin web bağlantıları) listeler.
    pub fn links(&self) -> Vec<LinkItem> {
        let mut items = Vec::new();
        let mut seen_urls = HashSet::new();
        let tp = self.load_text();

        for link in self.doc.api.link_enumerate(self.raw) {
            if items.len() >= MAX_PAGE_LINKS {
                break;
            }
            let Some(target) = self.doc.resolve_link_target(link) else {
                continue;
            };
            let label = tp
                .as_ref()
                .zip(self.doc.api.link_annot_rect(link))
                .map(|(text_page, r)| {
                    let x0 = r[0].min(r[2]);
                    let x1 = r[0].max(r[2]);
                    let y0 = r[1].min(r[3]);
                    let y1 = r[1].max(r[3]);
                    normalize_line_endings(&text_page.bounded_text(x0, y1, x1, y0, 256))
                        .replace('\n', " ")
                        .trim()
                        .to_owned()
                })
                .unwrap_or_default();

            match target {
                LinkTarget::Internal { page, .. } => {
                    let final_label = if label.is_empty() {
                        format!("Sayfa {page}")
                    } else {
                        label
                    };
                    items.push(LinkItem::Internal {
                        label: final_label,
                        page,
                    });
                }
                LinkTarget::External { url } => {
                    seen_urls.insert(url.clone());
                    let final_label = if label.is_empty() { url.clone() } else { label };
                    items.push(LinkItem::External {
                        label: final_label,
                        url,
                    });
                }
            }
        }

        if let Some(ref text_page) = tp
            && let Some(wl) = text_page.web_links()
        {
            for i in 0..wl.count() {
                if items.len() >= MAX_PAGE_LINKS {
                    break;
                }
                let Some(url) = sanitize_external_url(&wl.url(i)) else {
                    continue;
                };
                if seen_urls.contains(&url) {
                    continue;
                }
                seen_urls.insert(url.clone());
                let label = wl
                    .text_range(i)
                    .map(|(s, c)| {
                        normalize_line_endings(&text_page.range_text(s, c.min(256)))
                            .replace('\n', " ")
                            .trim()
                            .to_owned()
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| url.clone());
                items.push(LinkItem::External { label, url });
            }
        }

        items
    }
}

impl Drop for Page<'_> {
    fn drop(&mut self) {
        self.doc.api.close_page(self.raw);
    }
}

/// Bir sayfanın metin görünümü.
pub struct TextPage<'page> {
    api: &'static PdfiumApi,
    raw: FpdfTextPage,
    _parent: PhantomData<&'page ()>,
    _not_send: PhantomData<*mut ()>,
}

impl<'page> TextPage<'page> {
    pub fn char_at(&self, x: f64, y: f64) -> Option<usize> {
        self.api.char_at(self.raw, x, y)
    }

    pub fn char_count(&self) -> usize {
        self.api.text_count_chars(self.raw)
    }

    pub fn range_text(&self, start: usize, count: usize) -> String {
        self.api.text_get_range(self.raw, start, count)
    }

    pub fn bounded_text(
        &self,
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
        max_units: usize,
    ) -> String {
        self.api
            .text_get_bounded(self.raw, left, top, right, bottom, max_units)
    }

    /// Sayfanın tüm metnini `\n` satır sonlarıyla çıkarır.
    pub fn full_text(&self) -> String {
        let count = self.char_count().min(MAX_PAGE_TEXT_CHARS);
        let raw = self.range_text(0, count);
        normalize_line_endings(&raw)
    }

    /// PDFium `FPDFText_Find*` ile harf büyüklüğüne duyarsız arama yapar.
    /// PDFium'un yerel Unicode katlamasının kaçırdığı Türkçe `I`/`ı` ve `İ`/`i`
    /// eşleşmelerini ek bir taramayla tamamlar.
    pub fn find_all(&self, query: &str) -> Vec<SearchHit> {
        if query.is_empty() {
            return Vec::new();
        }
        let mut wide: Vec<u16> = query.encode_utf16().collect();
        wide.push(0);
        let mut hits = Vec::new();
        if let Some(handle) = self.start_search(&wide, 0, 0) {
            while handle.next() {
                let idx = handle.result_index();
                let count = handle.result_count();
                if idx >= 0 && count > 0 {
                    hits.push(SearchHit {
                        start: idx as usize,
                        count: count as usize,
                    });
                }
            }
        }
        // Standart Unicode katlamada `I` -> `i` olduğundan `I` <-> `ı` eşleşmez.
        if query.chars().any(|c| matches!(c, 'I' | 'ı' | 'İ')) {
            let count = self.char_count().min(MAX_PAGE_TEXT_CHARS);
            let page_text = self.range_text(0, count);
            for extra in find_turkish_case_insensitive(&page_text, query) {
                if !hits.iter().any(|h| h.start == extra.start) {
                    hits.push(extra);
                }
            }
            hits.sort_by_key(|h| h.start);
        }
        hits
    }

    pub fn hit_rects_page(&self, hit: SearchHit) -> Vec<[f64; 4]> {
        let (Ok(start), Ok(count)) = (i32::try_from(hit.start), i32::try_from(hit.count)) else {
            return Vec::new();
        };
        self.api.text_rects(self.raw, start, count)
    }

    fn start_search(
        &self,
        query_utf16_nul: &[u16],
        flags: std::ffi::c_ulong,
        start_index: i32,
    ) -> Option<SearchHandle<'_>> {
        let raw = self
            .api
            .text_find_start(self.raw, query_utf16_nul, flags, start_index)?;
        Some(SearchHandle {
            api: self.api,
            raw,
            _parent: PhantomData,
            _not_send: PhantomData,
        })
    }

    fn web_links(&self) -> Option<WebLinks<'_>> {
        let raw = self.api.link_load_web_links(self.raw)?;
        Some(WebLinks {
            api: self.api,
            raw,
            _parent: PhantomData,
            _not_send: PhantomData,
        })
    }
}

impl Drop for TextPage<'_> {
    fn drop(&mut self) {
        self.api.text_close_page(self.raw);
    }
}

struct SearchHandle<'text> {
    api: &'static PdfiumApi,
    raw: FpdfSchHandle,
    _parent: PhantomData<&'text ()>,
    _not_send: PhantomData<*mut ()>,
}

impl SearchHandle<'_> {
    fn next(&self) -> bool {
        self.api.text_find_next(self.raw)
    }

    fn result_index(&self) -> i32 {
        self.api.text_sch_result_index(self.raw)
    }

    fn result_count(&self) -> i32 {
        self.api.text_sch_count(self.raw)
    }
}

impl Drop for SearchHandle<'_> {
    fn drop(&mut self) {
        self.api.text_find_close(self.raw);
    }
}

struct WebLinks<'text> {
    api: &'static PdfiumApi,
    raw: FpdfPageLink,
    _parent: PhantomData<&'text ()>,
    _not_send: PhantomData<*mut ()>,
}

impl WebLinks<'_> {
    fn count(&self) -> usize {
        self.api.link_count_web_links(self.raw)
    }

    fn url(&self, index: usize) -> String {
        self.api.link_get_url(self.raw, index)
    }

    fn text_range(&self, index: usize) -> Option<(usize, usize)> {
        self.api.link_get_text_range(self.raw, index)
    }

    fn rects(&self, index: usize) -> Vec<[f64; 4]> {
        self.api.link_web_rects(self.raw, index)
    }
}

impl Drop for WebLinks<'_> {
    fn drop(&mut self) {
        self.api.link_close_web_links(self.raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_url_whitelist_blocks_unsafe_schemes() {
        assert_eq!(
            sanitize_external_url("https://example.com/a?b=1"),
            Some("https://example.com/a?b=1".into())
        );
        assert_eq!(
            sanitize_external_url("HTTP://example.com"),
            Some("HTTP://example.com".into())
        );
        assert_eq!(
            sanitize_external_url("mailto:test@example.com"),
            Some("mailto:test@example.com".into())
        );
        assert_eq!(sanitize_external_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_external_url("file:///etc/passwd"), None);
        assert_eq!(sanitize_external_url("data:text/html,hi"), None);
        assert_eq!(sanitize_external_url("https://example.com\nX"), None);
        assert_eq!(sanitize_external_url("https://"), None);
        assert_eq!(sanitize_external_url("mailto:"), None);
    }

    #[test]
    fn normalizes_crlf_and_cr_to_lf() {
        assert_eq!(normalize_line_endings("a\r\nb\rc\nd"), "a\nb\nc\nd");
    }
}
