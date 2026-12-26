//! 128 MiB bayt sınırlı LRU sayfa/bölge raster önbelleği, vurgu katmanı ve PPM çıkışı.

use crate::layout::{BG_COLOR, DocLayout};
use crate::pdf::Document;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

/// Raster önbellek bellek sınırı (128 MiB).
pub const CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;
/// Tam sayfa önbellek için en büyük kenar (piksel). Bundan büyükse yalnızca görünen bölge çizilir.
pub const FULL_PAGE_MAX_DIM: u32 = 2048;
/// Tam sayfa önbellek için en büyük bayt boyutu (16 MiB).
pub const FULL_PAGE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Büyük sayfalarda bölge çiziminin etrafına eklenen pay (piksel).
pub const REGION_MARGIN_PX: u32 = 128;

/// Arama vurgusu renkleri (opak RGBA8 üzerine yarı saydam RGB + alfa).
const HIGHLIGHT_OTHER_RGBA: [u8; 4] = [0xff, 0xe0, 0x20, 0x60];
const HIGHLIGHT_CURRENT_RGBA: [u8; 4] = [0xff, 0x88, 0x00, 0x90];

/// Bir sayfanın tam sayfa cihaz piksel uzayındaki arama vurgusu dikdörtgeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub current: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CacheKey {
    Full {
        doc_gen: u64,
        page_index: usize,
        scale_key: u32,
    },
    Region {
        doc_gen: u64,
        page_index: usize,
        scale_key: u32,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RegionGroupKey {
    doc_gen: u64,
    page_index: usize,
    scale_key: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegionRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

struct RegionHit {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    pixels: Arc<[u8]>,
}

struct CachedRaster {
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
    seq: u64,
}

/// Sayfa/bölge bazlı, bayt sınırlı LRU raster önbelleği.
pub struct PageCache {
    max_bytes: usize,
    total_bytes: usize,
    next_seq: u64,
    entries: HashMap<CacheKey, CachedRaster>,
    lru: BTreeMap<u64, CacheKey>,
    regions: HashMap<RegionGroupKey, Vec<RegionRect>>,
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
            total_bytes: 0,
            next_seq: 0,
            entries: HashMap::new(),
            lru: BTreeMap::new(),
            regions: HashMap::new(),
            rasterized_count: 0,
            cache_hits: 0,
            region_renders: 0,
            last_rasterized_pages: Vec::new(),
        }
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
        self.regions.clear();
        self.total_bytes = 0;
    }

    fn bump_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }

    fn remove_region_index(&mut self, key: CacheKey) {
        if let CacheKey::Region {
            doc_gen,
            page_index,
            scale_key,
            x,
            y,
            w,
            h,
        } = key
        {
            let group = RegionGroupKey {
                doc_gen,
                page_index,
                scale_key,
            };
            let target = RegionRect { x, y, w, h };
            if let Some(list) = self.regions.get_mut(&group) {
                list.retain(|&r| r != target);
                if list.is_empty() {
                    self.regions.remove(&group);
                }
            }
        }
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

    fn find_covering_region(
        &mut self,
        group: RegionGroupKey,
        crop: RegionRect,
    ) -> Option<RegionHit> {
        let end_x = crop.x.saturating_add(crop.w);
        let end_y = crop.y.saturating_add(crop.h);
        let list = self.regions.get(&group)?;
        let found = list.iter().copied().find(|r| {
            r.x <= crop.x
                && r.y <= crop.y
                && r.x.saturating_add(r.w) >= end_x
                && r.y.saturating_add(r.h) >= end_y
        })?;
        let key = CacheKey::Region {
            doc_gen: group.doc_gen,
            page_index: group.page_index,
            scale_key: group.scale_key,
            x: found.x,
            y: found.y,
            w: found.w,
            h: found.h,
        };
        let (pixels, w, h) = self.get(&key)?;
        Some(RegionHit {
            x: found.x,
            y: found.y,
            w,
            h,
            pixels,
        })
    }

    fn insert(&mut self, key: CacheKey, width: u32, height: u32, pixels: Arc<[u8]>) {
        let byte_len = pixels.len();
        if byte_len > self.max_bytes || self.max_bytes == 0 {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.lru.remove(&old.seq);
            self.total_bytes = self.total_bytes.saturating_sub(old.pixels.len());
            self.remove_region_index(key);
        }
        while self.total_bytes.saturating_add(byte_len) > self.max_bytes {
            let Some((_, oldest_key)) = self.lru.pop_first() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.pixels.len());
                self.remove_region_index(oldest_key);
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
        if let CacheKey::Region {
            doc_gen,
            page_index,
            scale_key,
            x,
            y,
            w,
            h,
        } = key
        {
            self.regions
                .entry(RegionGroupKey {
                    doc_gen,
                    page_index,
                    scale_key,
                })
                .or_default()
                .push(RegionRect { x, y, w, h });
        }
    }

    /// Yalnızca görünen sayfaları (büyük sayfalarda yalnızca görünen bölge + küçük payı) çizer.
    #[allow(clippy::too_many_arguments)]
    pub fn render_viewport(
        &mut self,
        doc: &Document,
        doc_gen: u64,
        layout: &DocLayout,
        scroll_x: f32,
        scroll_y: f32,
        win_w: u32,
        win_h: u32,
        highlights: &HashMap<usize, Vec<HighlightRect>>,
        buf: &mut [u8],
        stride: u32,
    ) {
        self.last_rasterized_pages.clear();
        if win_w == 0 || win_h == 0 {
            return;
        }
        let Some(row_bytes) = (win_w as usize).checked_mul(4) else {
            return;
        };
        if (stride as usize) < row_bytes {
            return;
        }

        fill_background(buf, win_w, win_h, stride, BG_COLOR);

        let (vx0, vy0) = layout.clamp_scroll(scroll_x, scroll_y, win_w, win_h);
        let vx1 = vx0.saturating_add(win_w);
        let vy1 = vy0.saturating_add(win_h);
        let range = layout.visible_page_range(vy0, vy1);

        for rect in &layout.pages[range] {
            let px0 = rect.x;
            let py0 = rect.y;
            let px1 = px0.saturating_add(rect.width);
            let py1 = py0.saturating_add(rect.height);

            if px1 <= vx0 || px0 >= vx1 || py1 <= vy0 || py0 >= vy1 {
                continue;
            }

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

            if use_region {
                let group = RegionGroupKey {
                    doc_gen,
                    page_index: rect.index,
                    scale_key: layout.scale_key,
                };
                let crop = RegionRect {
                    x: crop_x,
                    y: crop_y,
                    w: crop_w,
                    h: crop_h,
                };
                if let Some(hit) = self.find_covering_region(group, crop) {
                    let sx = crop_x - hit.x;
                    let sy = crop_y - hit.y;
                    blit_rgba(
                        &hit.pixels,
                        hit.w,
                        hit.h,
                        sx,
                        sy,
                        crop_w,
                        crop_h,
                        buf,
                        win_w,
                        win_h,
                        stride,
                        dst_x,
                        dst_y,
                    );
                } else {
                    let (rx, ry, rw, rh) =
                        expand_region(crop_x, crop_y, crop_w, crop_h, rect.width, rect.height);
                    let Some(row_stride) = rw.checked_mul(4) else {
                        continue;
                    };
                    let Some(byte_len) = (row_stride as usize).checked_mul(rh as usize) else {
                        continue;
                    };
                    let mut raw = vec![0xffu8; byte_len];
                    let Some(page) = doc.load_page(rect.index) else {
                        continue;
                    };
                    if !page.render_region(
                        &mut raw,
                        rw,
                        rh,
                        row_stride,
                        rx,
                        ry,
                        rect.width,
                        rect.height,
                    ) {
                        continue;
                    }
                    let sx = crop_x - rx;
                    let sy = crop_y - ry;
                    let arc = Arc::<[u8]>::from(raw);
                    self.rasterized_count += 1;
                    self.region_renders += 1;
                    self.last_rasterized_pages.push(rect.index);
                    let key = CacheKey::Region {
                        doc_gen,
                        page_index: rect.index,
                        scale_key: layout.scale_key,
                        x: rx,
                        y: ry,
                        w: rw,
                        h: rh,
                    };
                    blit_rgba(
                        &arc, rw, rh, sx, sy, crop_w, crop_h, buf, win_w, win_h, stride, dst_x,
                        dst_y,
                    );
                    self.insert(key, rw, rh, arc);
                }
            } else {
                let key = CacheKey::Full {
                    doc_gen,
                    page_index: rect.index,
                    scale_key: layout.scale_key,
                };
                let (pixels, fw, fh) = if let Some(hit) = self.get(&key) {
                    hit
                } else {
                    let Some(row_stride) = rect.width.checked_mul(4) else {
                        continue;
                    };
                    let Some(byte_len) = (row_stride as usize).checked_mul(rect.height as usize)
                    else {
                        continue;
                    };
                    let mut raw = vec![0xffu8; byte_len];
                    let Some(page) = doc.load_page(rect.index) else {
                        continue;
                    };
                    if !page.render_region(
                        &mut raw,
                        rect.width,
                        rect.height,
                        row_stride,
                        0,
                        0,
                        rect.width,
                        rect.height,
                    ) {
                        continue;
                    }
                    let arc = Arc::<[u8]>::from(raw);
                    self.rasterized_count += 1;
                    self.last_rasterized_pages.push(rect.index);
                    self.insert(key, rect.width, rect.height, Arc::clone(&arc));
                    (arc, rect.width, rect.height)
                };
                let copy_w = crop_w.min(fw.saturating_sub(crop_x));
                let copy_h = crop_h.min(fh.saturating_sub(crop_y));
                blit_rgba(
                    &pixels, fw, fh, crop_x, crop_y, copy_w, copy_h, buf, win_w, win_h, stride,
                    dst_x, dst_y,
                );
            }

            if let Some(page_hl) = highlights.get(&rect.index) {
                blend_highlights(
                    buf, win_w, win_h, stride, page_hl, crop_x, crop_y, crop_w, crop_h, dst_x,
                    dst_y,
                );
            }
        }
    }
}

fn expand_region(
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    page_w: u32,
    page_h: u32,
) -> (u32, u32, u32, u32) {
    let rx0 = crop_x.saturating_sub(REGION_MARGIN_PX);
    let ry0 = crop_y.saturating_sub(REGION_MARGIN_PX);
    let rx1 = crop_x
        .saturating_add(crop_w)
        .saturating_add(REGION_MARGIN_PX)
        .min(page_w);
    let ry1 = crop_y
        .saturating_add(crop_h)
        .saturating_add(REGION_MARGIN_PX)
        .min(page_h);
    let rw = rx1.saturating_sub(rx0);
    let rh = ry1.saturating_sub(ry0);
    let bytes = u64::from(rw)
        .saturating_mul(u64::from(rh))
        .saturating_mul(4);
    if bytes <= FULL_PAGE_MAX_BYTES as u64 {
        (rx0, ry0, rw, rh)
    } else {
        (crop_x, crop_y, crop_w, crop_h)
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_highlights(
    buf: &mut [u8],
    win_w: u32,
    win_h: u32,
    stride: u32,
    rects: &[HighlightRect],
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    dst_x: u32,
    dst_y: u32,
) {
    let cx0 = crop_x as i64;
    let cy0 = crop_y as i64;
    let cx1 = cx0 + crop_w as i64;
    let cy1 = cy0 + crop_h as i64;
    let stride_usize = stride as usize;

    for hl in rects {
        let rx0 = i64::from(hl.x0).max(cx0);
        let ry0 = i64::from(hl.y0).max(cy0);
        let rx1 = i64::from(hl.x1).min(cx1);
        let ry1 = i64::from(hl.y1).min(cy1);
        if rx1 <= rx0 || ry1 <= ry0 {
            continue;
        }
        let color = if hl.current {
            HIGHLIGHT_CURRENT_RGBA
        } else {
            HIGHLIGHT_OTHER_RGBA
        };
        let a = u32::from(color[3]);
        let inv = 255 - a;
        let sr = u32::from(color[0]) * a;
        let sg = u32::from(color[1]) * a;
        let sb = u32::from(color[2]) * a;

        let x_start = (dst_x as i64 + (rx0 - cx0)).clamp(0, win_w as i64) as usize;
        let x_end = (dst_x as i64 + (rx1 - cx0)).clamp(0, win_w as i64) as usize;
        let y_start = (dst_y as i64 + (ry0 - cy0)).clamp(0, win_h as i64) as usize;
        let y_end = (dst_y as i64 + (ry1 - cy0)).clamp(0, win_h as i64) as usize;

        for y in y_start..y_end {
            let Some(row_off) = y.checked_mul(stride_usize) else {
                break;
            };
            let Some(start) = row_off.checked_add(x_start * 4) else {
                break;
            };
            let Some(end) = row_off.checked_add(x_end * 4) else {
                break;
            };
            let Some(slice) = buf.get_mut(start..end) else {
                break;
            };
            for px in slice.chunks_exact_mut(4) {
                px[0] = ((sr + u32::from(px[0]) * inv + 127) / 255) as u8;
                px[1] = ((sg + u32::from(px[1]) * inv + 127) / 255) as u8;
                px[2] = ((sb + u32::from(px[2]) * inv + 127) / 255) as u8;
                px[3] = 255;
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_evicts_lru_within_byte_budget() {
        let mut cache = PageCache::new(100);
        let mk = |fill: u8| Arc::<[u8]>::from(vec![fill; 40]);
        cache.insert(
            CacheKey::Full {
                doc_gen: 1,
                page_index: 0,
                scale_key: 1024,
            },
            10,
            1,
            mk(1),
        );
        cache.insert(
            CacheKey::Full {
                doc_gen: 1,
                page_index: 1,
                scale_key: 1024,
            },
            10,
            1,
            mk(2),
        );
        assert_eq!(cache.total_bytes(), 80);
        // 0'a dokun: 1 en eski olur.
        assert!(
            cache
                .get(&CacheKey::Full {
                    doc_gen: 1,
                    page_index: 0,
                    scale_key: 1024
                })
                .is_some()
        );
        cache.insert(
            CacheKey::Full {
                doc_gen: 1,
                page_index: 2,
                scale_key: 1024,
            },
            10,
            1,
            mk(3),
        );
        assert!(cache.total_bytes() <= 100);
        assert!(
            cache
                .get(&CacheKey::Full {
                    doc_gen: 1,
                    page_index: 1,
                    scale_key: 1024
                })
                .is_none()
        );
        assert!(
            cache
                .get(&CacheKey::Full {
                    doc_gen: 1,
                    page_index: 0,
                    scale_key: 1024
                })
                .is_some()
        );
    }

    #[test]
    fn highlight_blending_paints_yellow_and_orange() {
        let mut buf = vec![255u8; 4 * 4 * 4];
        let rects = [
            HighlightRect {
                x0: 0,
                y0: 0,
                x1: 2,
                y1: 2,
                current: false,
            },
            HighlightRect {
                x0: 2,
                y0: 2,
                x1: 4,
                y1: 4,
                current: true,
            },
        ];
        blend_highlights(&mut buf, 4, 4, 16, &rects, 0, 0, 4, 4, 0, 0);
        // Sarı: kırmızı yüksek, yeşil yüksek, mavi düşük.
        let y_px = &buf[0..4];
        assert!(y_px[0] > y_px[2] && y_px[1] > y_px[2]);
        // Turuncu: kırmızı > yeşil > mavi.
        let o_px = &buf[(2 * 4 + 2) * 4..(2 * 4 + 2) * 4 + 4];
        assert!(o_px[0] > o_px[1] && o_px[1] > o_px[2]);
        // Boyanmayan piksel beyaz kalır.
        assert_eq!(&buf[3 * 4..4 * 4], &[255, 255, 255, 255]);
    }
}
