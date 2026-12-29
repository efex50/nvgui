//! Sayfa yerleşimi, görünür bölge kırpma, 256 MiB LRU raster önbelleği ve PPM çıkışı.

use nvgui_core::geometry::Size as CoreSize;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use tiny_skia as sk;
use typst::foundations::Smart;
use typst::introspection::PagedPosition;
use typst::layout::{Abs, Frame, FrameItem, FrameKind, Point, Sides, Size};
use typst::syntax::Span;
use typst::utils::Scalar;
use typst::visualize::{Geometry, Paint};
use typst_layout::{Page, PagedDocument};
use typst_render::RenderOptions;

/// Sayfalar arası dikey boşluk (fiziksel piksel).
pub const PAGE_GAP_PX: u32 = 16;
/// Koyu gri zemin rengi (opak RGBA8).
pub const BG_COLOR: [u8; 4] = [0x2b, 0x2b, 0x2b, 0xff];
/// Kesintisiz belgenin zemini: sayfayla aynı renk, kısa belgenin altı da kağıt görünür.
pub const PAPER_COLOR: [u8; 4] = [0xff; 4];
/// Raster önbellek bellek sınırı (256 MiB).
pub const CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;
/// Tam sayfa önbellek için en büyük kenar (piksel). Bundan büyükse yalnızca görünen bölge çizilir.
pub const FULL_PAGE_MAX_DIM: u32 = 2048;
/// Tam sayfa önbellek için en büyük bayt boyutu (16 MiB).
pub const FULL_PAGE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Uzun sayfanın önbellek şeridi (piksel).
pub const STRIP_PX: u32 = 512;
/// Zoom sınırları (genişliğe sığdırma ölçeğinin çarpanı).
pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 64.0;

/// Bir sayfanın içerik piksel uzayındaki dikdörtgeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRect {
    pub index: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Bir pencere genişliği ve zoom çarpanı için tüm belge yerleşimi.
#[derive(Debug, Clone)]
pub struct DocLayout {
    pub scale: f32,
    pub scale_key: u32,
    pub content_size: CoreSize,
    pub pages: Vec<PageRect>,
}

impl DocLayout {
    pub fn compute(doc: &PagedDocument, win_w: u32, zoom: f32) -> Self {
        let win_w = win_w.max(1);
        let zoom = if zoom.is_finite() {
            zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        };

        let pages = doc.pages();
        if pages.is_empty() {
            return Self {
                scale: 1.0,
                scale_key: 1024,
                content_size: CoreSize {
                    width: win_w,
                    height: 1,
                },
                pages: Vec::new(),
            };
        }

        let max_pt_w = pages
            .iter()
            .map(|p| p.frame.width().to_pt().max(1.0) as f32)
            .fold(1.0f32, f32::max);
        let fit_scale = (win_w as f32 / max_pt_w).max(0.01);
        let raw_scale = (fit_scale * zoom).max(0.01);
        // Küçük kayan nokta gürültüsünde önbellek kaçırmamak için 1/1024 hassasiyetinde nicele.
        let scale_key = (raw_scale * 1024.0).round().clamp(1.0, u32::MAX as f32) as u32;
        let scale = scale_key as f32 / 1024.0;

        let mut rects = Vec::with_capacity(pages.len());
        let mut max_px_w = 0u32;
        let mut cur_y = 0u32;

        for (index, page) in pages.iter().enumerate() {
            let pw = (page.frame.width().to_pt().max(1.0) as f32 * scale)
                .round()
                .max(1.0) as u32;
            let ph = (page.frame.height().to_pt().max(1.0) as f32 * scale)
                .round()
                .max(1.0) as u32;
            max_px_w = max_px_w.max(pw);
            rects.push(PageRect {
                index,
                x: 0,
                y: cur_y,
                width: pw,
                height: ph,
            });
            cur_y = cur_y.saturating_add(ph);
            if index + 1 < pages.len() {
                cur_y = cur_y.saturating_add(PAGE_GAP_PX);
            }
        }

        let content_w = win_w.max(max_px_w);
        for r in &mut rects {
            r.x = content_w.saturating_sub(r.width) / 2;
        }

        Self {
            scale,
            scale_key,
            content_size: CoreSize {
                width: content_w,
                height: cur_y.max(1),
            },
            pages: rects,
        }
    }

    pub fn clamp_scroll(&self, scroll_x: f32, scroll_y: f32, win_w: u32, win_h: u32) -> (u32, u32) {
        let max_x = self.content_size.width.saturating_sub(win_w) as f32;
        let max_y = self.content_size.height.saturating_sub(win_h) as f32;
        let sx = if scroll_x.is_finite() {
            scroll_x.clamp(0.0, max_x).floor() as u32
        } else {
            0
        };
        let sy = if scroll_y.is_finite() {
            scroll_y.clamp(0.0, max_y).floor() as u32
        } else {
            0
        };
        (sx, sy)
    }

    /// Normalize `(u, v)` tıklamasını belge içi `PagedPosition` değerine çevirir.
    pub fn hit_test(
        &self,
        u: f32,
        v: f32,
        scroll_x: f32,
        scroll_y: f32,
        win_w: u32,
        win_h: u32,
    ) -> Option<PagedPosition> {
        if !u.is_finite() || !v.is_finite() {
            return None;
        }
        let (vx, vy) = self.clamp_scroll(scroll_x, scroll_y, win_w, win_h);
        let cx = vx as f32 + u.clamp(0.0, 1.0) * win_w as f32;
        let cy = vy as f32 + v.clamp(0.0, 1.0) * win_h as f32;

        for r in &self.pages {
            let x0 = r.x as f32;
            let y0 = r.y as f32;
            if cx >= x0 && cx < x0 + r.width as f32 && cy >= y0 && cy < y0 + r.height as f32 {
                let pt_x = (cx - x0) / self.scale;
                let pt_y = (cy - y0) / self.scale;
                let page = NonZeroUsize::new(r.index + 1)?;
                return Some(PagedPosition {
                    page,
                    point: Point::new(Abs::pt(f64::from(pt_x)), Abs::pt(f64::from(pt_y))),
                });
            }
        }
        None
    }

    /// Belge içi `PagedPosition` değerinin içerik Y pikselini döndürür.
    pub fn position_to_content_y(&self, pos: &PagedPosition) -> Option<f32> {
        let rect = self.pages.get(pos.page.get().checked_sub(1)?)?;
        let y = rect.y as f32 + pos.point.y.to_pt() as f32 * self.scale;
        Some(y)
    }
}

/// Bir `Page` için önbellek anahtarı üreten kararlı karma.
pub fn hash_page(page: &Page) -> u64 {
    let mut hasher = DefaultHasher::new();
    page.hash(&mut hasher);
    hasher.finish()
}

pub fn hash_document_pages(doc: &PagedDocument) -> Vec<u64> {
    doc.pages().iter().map(hash_page).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CacheKey {
    Full {
        page_hash: u64,
        scale_key: u32,
    },
    Region {
        page_hash: u64,
        scale_key: u32,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
    },
}

struct CachedRaster {
    width: u32,
    height: u32,
    /// Opak RGBA8 piksel verisi (`width * height * 4`).
    pixels: Arc<[u8]>,
    seq: u64,
}

/// Sayfa hash'i + ölçek (dev zoom'da bölge dahil) anahtarlı, bellek sınırlı LRU raster önbelleği.
pub struct PageCache {
    max_bytes: usize,
    background: [u8; 4],
    total_bytes: usize,
    next_seq: u64,
    entries: HashMap<CacheKey, CachedRaster>,
    lru: BTreeMap<u64, CacheKey>,
    rasterized_count: u64,
    cache_hits: u64,
    region_renders: u64,
    last_rasterized_pages: Vec<usize>,
}

impl Default for PageCache {
    fn default() -> Self {
        Self::new(CACHE_MAX_BYTES)
    }
}

impl PageCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            background: BG_COLOR,
            total_bytes: 0,
            next_seq: 0,
            entries: HashMap::new(),
            lru: BTreeMap::new(),
            rasterized_count: 0,
            cache_hits: 0,
            region_renders: 0,
            last_rasterized_pages: Vec::new(),
        }
    }

    /// Sayfaların dışında kalan alanın rengi.
    #[must_use]
    pub fn with_background(mut self, color: [u8; 4]) -> Self {
        self.background = color;
        self
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn rasterized_count(&self) -> u64 {
        self.rasterized_count
    }

    pub fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    pub fn region_renders(&self) -> u64 {
        self.region_renders
    }

    pub fn last_rasterized_pages(&self) -> &[usize] {
        &self.last_rasterized_pages
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.total_bytes = 0;
    }

    fn bump_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }

    fn get(&mut self, key: &CacheKey) -> Option<(Arc<[u8]>, u32, u32)> {
        let new_seq = self.bump_seq();
        let entry = self.entries.get_mut(key)?;
        self.lru.remove(&entry.seq);
        entry.seq = new_seq;
        self.lru.insert(new_seq, *key);
        self.cache_hits += 1;
        Some((Arc::clone(&entry.pixels), entry.width, entry.height))
    }

    fn insert(&mut self, key: CacheKey, width: u32, height: u32, pixels: Arc<[u8]>) {
        let byte_len = pixels.len();
        if byte_len > self.max_bytes || self.max_bytes == 0 {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.lru.remove(&old.seq);
            self.total_bytes = self.total_bytes.saturating_sub(old.pixels.len());
        }
        while self.total_bytes.saturating_add(byte_len) > self.max_bytes {
            let Some((_, oldest_key)) = self.lru.pop_first() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.pixels.len());
            }
        }
        let seq = self.bump_seq();
        self.lru.insert(seq, key);
        self.total_bytes += byte_len;
        self.entries.insert(
            key,
            CachedRaster {
                width,
                height,
                pixels,
                seq,
            },
        );
    }

    /// Sayfanın `(x, y, genişlik, yükseklik)` bölgesi; önbellekte yoksa çizilir.
    fn region(
        &mut self,
        key: CacheKey,
        page: &Page,
        index: usize,
        scale: f32,
        (x, y, w, h): (u32, u32, u32, u32),
    ) -> (Arc<[u8]>, u32, u32) {
        if let Some(hit) = self.get(&key) {
            return hit;
        }
        let pixmap = render_page_region(page, scale, x, y, w, h);
        let (rw, rh) = (pixmap.width(), pixmap.height());
        let rgba = Arc::<[u8]>::from(premul_to_opaque_rgba(&pixmap, self.background));
        self.rasterized_count += 1;
        self.region_renders += 1;
        self.last_rasterized_pages.push(index);
        self.insert(key, rw, rh, Arc::clone(&rgba));
        (rgba, rw, rh)
    }

    /// Yalnızca görünen sayfaları (dev zoom'da yalnızca görünen bölgeyi) `buf` içine çizer.
    #[allow(clippy::too_many_arguments)]
    pub fn render_viewport(
        &mut self,
        doc: &PagedDocument,
        page_hashes: &[u64],
        layout: &DocLayout,
        scroll_x: f32,
        scroll_y: f32,
        win_w: u32,
        win_h: u32,
        buf: &mut [u8],
        stride: u32,
    ) {
        self.last_rasterized_pages.clear();
        if win_w == 0 || win_h == 0 {
            return;
        }
        let row_bytes = match (win_w as usize).checked_mul(4) {
            Some(b) => b,
            None => return,
        };
        if (stride as usize) < row_bytes {
            return;
        }

        fill_background(buf, win_w, win_h, stride, self.background);

        let (vx0, vy0) = layout.clamp_scroll(scroll_x, scroll_y, win_w, win_h);
        let vx1 = vx0.saturating_add(win_w);
        let vy1 = vy0.saturating_add(win_h);
        let doc_pages = doc.pages();

        for rect in &layout.pages {
            let px0 = rect.x;
            let py0 = rect.y;
            let px1 = px0.saturating_add(rect.width);
            let py1 = py0.saturating_add(rect.height);

            // Görünüm dışındaki sayfaları hiç rasterize etme.
            if px1 <= vx0 || px0 >= vx1 || py1 <= vy0 || py0 >= vy1 {
                continue;
            }
            let Some(page) = doc_pages.get(rect.index) else {
                continue;
            };
            let page_hash = page_hashes
                .get(rect.index)
                .copied()
                .unwrap_or_else(|| hash_page(page));

            let ix0 = px0.max(vx0);
            let iy0 = py0.max(vy0);
            let ix1 = px1.min(vx1);
            let iy1 = py1.min(vy1);
            let crop_x = ix0 - px0;
            let crop_y = iy0 - py0;
            let crop_w = ix1 - ix0;
            let crop_h = iy1 - iy0;
            let dst_x = ix0 - vx0;
            let dst_y = iy0 - vy0;
            if crop_w == 0 || crop_h == 0 {
                continue;
            }

            let full_bytes = u64::from(rect.width)
                .saturating_mul(u64::from(rect.height))
                .saturating_mul(4);
            let use_region = rect.width > FULL_PAGE_MAX_DIM
                || rect.height > FULL_PAGE_MAX_DIM
                || full_bytes > FULL_PAGE_MAX_BYTES as u64;

            // Uzun sayfa (kesintisiz belge) sabit şeritlerle çizilir; kaydırınca yalnız yenisi eklenir.
            if use_region && rect.width <= FULL_PAGE_MAX_DIM {
                let mut top = crop_y - crop_y % STRIP_PX;
                while top < crop_y + crop_h {
                    let height = STRIP_PX.min(rect.height - top);
                    let key = CacheKey::Region {
                        page_hash,
                        scale_key: layout.scale_key,
                        x: 0,
                        y: top,
                        w: rect.width,
                        h: height,
                    };
                    let area = (0, top, rect.width, height);
                    let (pixels, rw, rh) = self.region(key, page, rect.index, layout.scale, area);
                    let from = crop_y.max(top);
                    let to = (crop_y + crop_h).min(top + height);
                    blit_rgba(
                        &pixels,
                        rw,
                        rh,
                        crop_x,
                        from - top,
                        crop_w,
                        to - from,
                        buf,
                        win_w,
                        win_h,
                        stride,
                        dst_x,
                        dst_y + (from - crop_y),
                    );
                    top += height;
                }
            } else if use_region {
                let key = CacheKey::Region {
                    page_hash,
                    scale_key: layout.scale_key,
                    x: crop_x,
                    y: crop_y,
                    w: crop_w,
                    h: crop_h,
                };
                let area = (crop_x, crop_y, crop_w, crop_h);
                let (pixels, rw, rh) = self.region(key, page, rect.index, layout.scale, area);
                blit_rgba(
                    &pixels,
                    rw,
                    rh,
                    0,
                    0,
                    crop_w.min(rw),
                    crop_h.min(rh),
                    buf,
                    win_w,
                    win_h,
                    stride,
                    dst_x,
                    dst_y,
                );
            } else {
                let key = CacheKey::Full {
                    page_hash,
                    scale_key: layout.scale_key,
                };
                let (pixels, fw, fh) = if let Some(hit) = self.get(&key) {
                    hit
                } else {
                    let opts = RenderOptions {
                        pixel_per_pt: Scalar::new(f64::from(layout.scale)),
                        render_bleed: false,
                    };
                    let pixmap = typst_render::render(page, &opts);
                    let fw = pixmap.width();
                    let fh = pixmap.height();
                    let rgba = Arc::<[u8]>::from(premul_to_opaque_rgba(&pixmap, self.background));
                    self.rasterized_count += 1;
                    self.last_rasterized_pages.push(rect.index);
                    self.insert(key, fw, fh, Arc::clone(&rgba));
                    (rgba, fw, fh)
                };
                let copy_w = crop_w.min(fw.saturating_sub(crop_x));
                let copy_h = crop_h.min(fh.saturating_sub(crop_y));
                blit_rgba(
                    &pixels, fw, fh, crop_x, crop_y, copy_w, copy_h, buf, win_w, win_h, stride,
                    dst_x, dst_y,
                );
            }
        }
    }
}

/// Çerçevenin boyayabileceği dikey aralık. Yazıda pay geniş tutulur: glif kutusu bilinmiyor.
fn vertical_extent(item: &FrameItem) -> Option<(Abs, Abs)> {
    let (a, b) = match item {
        FrameItem::Group(group) => {
            let mut range: Option<(Abs, Abs)> = None;
            for (pos, item) in group.frame.items() {
                let Some((top, bottom)) = vertical_extent(item) else {
                    continue;
                };
                if !group.transform.is_identity() {
                    // Döndürülmüş ya da ölçeklenmiş içerik nadirdir; her zaman çizilir.
                    return Some((-Abs::inf(), Abs::inf()));
                }
                let (top, bottom) = (pos.y + top, pos.y + bottom);
                range = Some(range.map_or((top, bottom), |(t, b)| (t.min(top), b.max(bottom))));
            }
            return range;
        }
        FrameItem::Text(text) => (-text.size * 4.0, text.size * 4.0),
        FrameItem::Shape(shape, _) => {
            let bounds = shape.bbox(true);
            (bounds.min.y, bounds.max.y)
        }
        FrameItem::Image(_, size, _) => (Abs::zero(), size.y),
        FrameItem::Link(..) | FrameItem::Tag(_) => return None,
    };
    Some((a, b))
}

/// Yalnız `top..bottom` aralığına değen öğeler. Çizici görünmeyenleri de işlediği için uzun
/// sayfada her şerit belgenin tamamı kadar sürerdi.
fn visible_items(frame: &Frame, top: Abs, bottom: Abs) -> Frame {
    let mut out = Frame::new(frame.size(), frame.kind());
    for (pos, item) in frame.items() {
        let visible =
            vertical_extent(item).is_some_and(|(a, b)| pos.y + a < bottom && pos.y + b > top);
        if !visible {
            continue;
        }
        let item = match item {
            FrameItem::Group(group)
                if group.transform.is_identity() && group.frame.height() > (bottom - top) * 2.0 =>
            {
                let mut group = group.clone();
                group.frame = visible_items(&group.frame, top - pos.y, bottom - pos.y);
                FrameItem::Group(group)
            }
            other => other.clone(),
        };
        out.push(*pos, item);
    }
    out
}

/// Dev zoom'da sayfanın tamamını ayırmadan yalnızca `[crop_x..crop_x+crop_w]` bölgesini çizer.
///
/// `page.frame` `Arc` tabanlı olduğundan klonlamak ucuzdur; `FrameKind::Hard` sarması
/// gradyan/doku gibi `RelativeTo::Parent` dolgularının özgün sayfa koordinatını korur.
fn render_page_region(
    page: &Page,
    scale: f32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
) -> sk::Pixmap {
    let scale_f64 = f64::from(scale.max(0.01));
    let ox = Abs::pt(f64::from(crop_x) / scale_f64);
    let oy = Abs::pt(f64::from(crop_y) / scale_f64);
    let cw = Abs::pt(f64::from(crop_w.max(1)) / scale_f64);
    let ch = Abs::pt(f64::from(crop_h.max(1)) / scale_f64);
    let offset = Point::new(-ox, -oy);

    let mut outer = Frame::soft(Size::new(cw, ch));
    let crop_fill = match page.fill_or_white() {
        Some(Paint::Solid(color)) => Smart::Custom(Some(Paint::Solid(color))),
        Some(bg_paint) => {
            let mut bg = Frame::hard(page.frame.size());
            let rect = Geometry::Rect(page.frame.size()).filled(bg_paint);
            bg.push(Point::zero(), FrameItem::Shape(rect, Span::detached()));
            outer.push_frame(offset, bg);
            Smart::Custom(None)
        }
        None => Smart::Custom(None),
    };

    let inner = visible_items(&page.frame, oy, oy + ch).with_kind(FrameKind::Hard);
    outer.push_frame(offset, inner);

    let cropped = Page {
        frame: outer,
        bleed: Sides::default(),
        fill: crop_fill,
        numbering: None,
        supplement: page.supplement.clone(),
        number: page.number,
    };
    let opts = RenderOptions {
        pixel_per_pt: Scalar::new(scale_f64),
        render_bleed: false,
    };
    typst_render::render(&cropped, &opts)
}

fn premul_to_opaque_rgba(pixmap: &sk::Pixmap, bg: [u8; 4]) -> Vec<u8> {
    let src = pixmap.data();
    let mut out = Vec::with_capacity(src.len());
    let bg_r = bg[0] as u32;
    let bg_g = bg[1] as u32;
    let bg_b = bg[2] as u32;

    for px in src.chunks_exact(4) {
        let a = px[3];
        if a == 255 {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        } else if a == 0 {
            out.extend_from_slice(&bg);
        } else {
            let inv = 255 - a as u32;
            let r = (px[0] as u32 + (bg_r * inv + 127) / 255).min(255) as u8;
            let g = (px[1] as u32 + (bg_g * inv + 127) / 255).min(255) as u8;
            let b = (px[2] as u32 + (bg_b * inv + 127) / 255).min(255) as u8;
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
    out
}

fn fill_background(buf: &mut [u8], w: u32, h: u32, stride: u32, color: [u8; 4]) {
    let row_bytes = w as usize * 4;
    let stride_usize = stride as usize;
    for y in 0..h as usize {
        let Some(start) = y.checked_mul(stride_usize) else {
            break;
        };
        let Some(end) = start.checked_add(row_bytes) else {
            break;
        };
        let Some(row) = buf.get_mut(start..end) else {
            break;
        };
        for px in row.chunks_exact_mut(4) {
            px.copy_from_slice(&color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    sx: u32,
    sy: u32,
    copy_w: u32,
    copy_h: u32,
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    dst_stride: u32,
    dx: u32,
    dy: u32,
) {
    let max_w = copy_w
        .min(src_w.saturating_sub(sx))
        .min(dst_w.saturating_sub(dx));
    let max_h = copy_h
        .min(src_h.saturating_sub(sy))
        .min(dst_h.saturating_sub(dy));
    if max_w == 0 || max_h == 0 {
        return;
    }
    let row_bytes = max_w as usize * 4;
    let src_stride = src_w as usize * 4;
    let dst_stride = dst_stride as usize;

    for row in 0..max_h as usize {
        let Some(src_off) = (sy as usize + row)
            .checked_mul(src_stride)
            .and_then(|o| o.checked_add(sx as usize * 4))
        else {
            break;
        };
        let Some(dst_off) = (dy as usize + row)
            .checked_mul(dst_stride)
            .and_then(|o| o.checked_add(dx as usize * 4))
        else {
            break;
        };
        let Some(s) = src.get(src_off..src_off + row_bytes) else {
            break;
        };
        let Some(d) = dst.get_mut(dst_off..dst_off + row_bytes) else {
            break;
        };
        d.copy_from_slice(s);
    }
}

/// Opak RGBA8 tamponunu ikili PPM (`P6`) dosyasına yazar.
pub fn write_ppm(path: &Path, rgba: &[u8], width: u32, height: u32) -> io::Result<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "boyut taşması"))?;
    if rgba.len() < expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "piksel tamponu beklenenden kısa",
        ));
    }
    let mut file = File::create(path)?;
    writeln!(file, "P6\n{width} {height}\n255")?;
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for px in rgba[..expected].chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    file.write_all(&rgb)
}
