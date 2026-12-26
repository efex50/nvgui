//! Sayfa yerleşimi, görünür bölge hesabı, taşmaya dayanıklı boyut kırpma ve hit-test.

use nvgui_core::geometry::Size;

/// Sayfalar arası dikey boşluk (fiziksel piksel).
pub const PAGE_GAP_PX: u32 = 16;
/// Koyu gri zemin rengi (opak RGBA8).
pub const BG_COLOR: [u8; 4] = [0x2b, 0x2b, 0x2b, 0xff];
/// Zoom sınırları (genişliğe sığdırma ölçeğinin çarpanı).
pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 64.0;
/// PDF sayfa noktası sınırları (dev/NaN/sıfır sayfa boyutlarına karşı).
pub const MIN_PAGE_PT: f32 = 1.0;
pub const MAX_PAGE_PT: f32 = 100_000.0;
/// Geçersiz sayfa boyutu için varsayılan değer (US Letter, pt).
const DEFAULT_PAGE_W_PT: f32 = 612.0;
const DEFAULT_PAGE_H_PT: f32 = 792.0;
/// Tek bir sayfanın piksel kenar üst sınırı (`i32` dönüşümü ve taşma güvenliği).
pub const MAX_PAGE_PX: u32 = 1 << 20;
/// Toplam içerik yüksekliği/genişliği üst sınırı.
const MAX_CONTENT_DIM: u32 = i32::MAX as u32 / 2;

/// Geçersiz, sıfır, negatif, NaN veya aşırı büyük sayfa boyutlarını güvenli aralığa çeker.
pub fn sanitize_page_size_pt(width_pt: f32, height_pt: f32) -> (f32, f32) {
    let w = if width_pt.is_finite() && width_pt > 0.0 {
        width_pt.clamp(MIN_PAGE_PT, MAX_PAGE_PT)
    } else {
        DEFAULT_PAGE_W_PT
    };
    let h = if height_pt.is_finite() && height_pt > 0.0 {
        height_pt.clamp(MIN_PAGE_PT, MAX_PAGE_PT)
    } else {
        DEFAULT_PAGE_H_PT
    };
    (w, h)
}

/// Bir sayfanın içerik piksel uzayındaki dikdörtgeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRect {
    /// 0 tabanlı sayfa indeksi.
    pub index: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Bir tıklamanın denk geldiği sayfa ve sayfa içi cihaz pikseli konumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageHit {
    /// 0 tabanlı sayfa indeksi.
    pub page_index: usize,
    pub dev_x: i32,
    pub dev_y: i32,
    pub page_w: i32,
    pub page_h: i32,
}

/// Bir pencere genişliği ve zoom çarpanı için tüm belge yerleşimi.
#[derive(Debug, Clone)]
pub struct DocLayout {
    /// PDF noktası başına piksel (`fit_scale * zoom`).
    pub scale: f32,
    /// Önbellek anahtarı için 1/1024 nicelenmiş ölçek.
    pub scale_key: u32,
    pub content_size: Size,
    pub pages: Vec<PageRect>,
}

impl DocLayout {
    pub fn compute(page_sizes_pt: &[(f32, f32)], win_w: u32, zoom: f32) -> Self {
        let win_w = win_w.max(1);
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        };

        if page_sizes_pt.is_empty() {
            return Self {
                scale: 96.0 / 72.0,
                scale_key: ((96.0f32 / 72.0) * 1024.0).round() as u32,
                content_size: Size {
                    width: win_w,
                    height: 1,
                },
                pages: Vec::new(),
            };
        }

        let sanitized: Vec<(f32, f32)> = page_sizes_pt
            .iter()
            .map(|&(w, h)| sanitize_page_size_pt(w, h))
            .collect();

        let max_pt_w = sanitized
            .iter()
            .map(|&(w, _)| w)
            .fold(MIN_PAGE_PT, f32::max);
        let fit_scale = (win_w as f32 / max_pt_w).max(0.01);
        let raw_scale = (fit_scale * zoom).clamp(0.01, 1024.0);
        // Küçük kayan nokta gürültüsünde önbellek kaçırmamak için 1/1024 hassasiyetinde nicele.
        let scale_key = (raw_scale * 1024.0)
            .round()
            .clamp(1.0, (1024.0 * 1024.0) as f32) as u32;
        let scale = scale_key as f32 / 1024.0;

        let mut rects = Vec::with_capacity(sanitized.len());
        let mut max_px_w = 0u32;
        let mut cur_y = 0u32;

        for (index, &(w_pt, h_pt)) in sanitized.iter().enumerate() {
            let pw = (f64::from(w_pt) * f64::from(scale))
                .round()
                .clamp(1.0, f64::from(MAX_PAGE_PX)) as u32;
            let ph = (f64::from(h_pt) * f64::from(scale))
                .round()
                .clamp(1.0, f64::from(MAX_PAGE_PX)) as u32;
            max_px_w = max_px_w.max(pw);
            rects.push(PageRect {
                index,
                x: 0,
                y: cur_y,
                width: pw,
                height: ph,
            });
            cur_y = cur_y.saturating_add(ph).min(MAX_CONTENT_DIM);
            if index + 1 < sanitized.len() {
                cur_y = cur_y.saturating_add(PAGE_GAP_PX).min(MAX_CONTENT_DIM);
            }
        }

        let content_w = win_w.max(max_px_w).min(MAX_CONTENT_DIM);
        for r in &mut rects {
            r.x = content_w.saturating_sub(r.width) / 2;
        }

        Self {
            scale,
            scale_key,
            content_size: Size {
                width: content_w,
                height: cur_y.max(1),
            },
            pages: rects,
        }
    }

    /// Gerçek ölçek: `1.0 = 96 dpi` (PDF noktası 72 dpi olduğu için `scale * 72/96`).
    pub fn dpi_scale(&self) -> f32 {
        self.scale * (72.0 / 96.0)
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

    /// Görünümün üst kenarındaki 1 tabanlı sayfa ve sayfa içi dikey oranı (`0.0..=1.0`).
    pub fn top_page_and_frac(
        &self,
        scroll_x: f32,
        scroll_y: f32,
        win_w: u32,
        win_h: u32,
    ) -> Option<(usize, f32)> {
        if self.pages.is_empty() {
            return None;
        }
        let (_, vy) = self.clamp_scroll(scroll_x, scroll_y, win_w, win_h);
        // Görünümün üst kenarının alt kenarından aşağıda olan ilk sayfa (boşlukta sonraki sayfa).
        let idx = self
            .pages
            .partition_point(|r| r.y.saturating_add(r.height) <= vy);
        let rect = self.pages.get(idx).or_else(|| self.pages.last())?;
        let frac = if vy <= rect.y || rect.height == 0 {
            0.0
        } else {
            ((vy - rect.y) as f32 / rect.height as f32).clamp(0.0, 1.0)
        };
        Some((rect.index + 1, frac))
    }

    /// 1 tabanlı sayfa ve dikey oranı (`0..1`) içerik Y pikseline çevirir.
    pub fn page_frac_to_scroll_y(&self, page: usize, frac: f32) -> Option<f32> {
        if self.pages.is_empty() {
            return None;
        }
        let clamped_idx = page.saturating_sub(1).min(self.pages.len() - 1);
        let rect = self.pages.get(clamped_idx)?;
        let clean_frac = if frac.is_finite() {
            frac.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(rect.y as f32 + clean_frac * rect.height as f32)
    }

    /// Görünümün verilen dikey bandıyla kesişen ilk/son sayfa aralığını döndürür (`partition_point` ile O(log n)).
    pub fn visible_page_range(&self, vy0: u32, vy1: u32) -> std::ops::Range<usize> {
        let start = self
            .pages
            .partition_point(|r| r.y.saturating_add(r.height) <= vy0);
        let end = self.pages.partition_point(|r| r.y < vy1);
        start..end.max(start)
    }

    /// Normalize `(u, v)` tıklamasını sayfa ve tam sayfa cihaz pikseli konumuna çevirir.
    pub fn hit_test(
        &self,
        u: f32,
        v: f32,
        scroll_x: f32,
        scroll_y: f32,
        win_w: u32,
        win_h: u32,
    ) -> Option<PageHit> {
        if !u.is_finite() || !v.is_finite() || win_w == 0 || win_h == 0 {
            return None;
        }
        let (vx, vy) = self.clamp_scroll(scroll_x, scroll_y, win_w, win_h);
        let cx = vx as f64 + f64::from(u.clamp(0.0, 1.0)) * f64::from(win_w);
        let cy = vy as f64 + f64::from(v.clamp(0.0, 1.0)) * f64::from(win_h);

        let range = self.visible_page_range(vy, vy.saturating_add(win_h).saturating_add(1));
        for r in &self.pages[range] {
            let x0 = f64::from(r.x);
            let y0 = f64::from(r.y);
            let w = f64::from(r.width);
            let h = f64::from(r.height);
            if cx >= x0 && cx < x0 + w && cy >= y0 && cy < y0 + h {
                let dev_x = (cx - x0).floor().clamp(0.0, f64::from(i32::MAX)) as i32;
                let dev_y = (cy - y0).floor().clamp(0.0, f64::from(i32::MAX)) as i32;
                let page_w = i32::try_from(r.width).ok()?;
                let page_h = i32::try_from(r.height).ok()?;
                return Some(PageHit {
                    page_index: r.index,
                    dev_x,
                    dev_y,
                    page_w,
                    page_h,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_degenerate_page_sizes_without_overflow() {
        let sizes = [
            (0.0, -5.0),
            (f32::NAN, f32::INFINITY),
            (1.0e30, 1.0e30),
            (612.0, 792.0),
        ];
        let layout = DocLayout::compute(&sizes, 800, 64.0);
        assert_eq!(layout.pages.len(), 4);
        for p in &layout.pages {
            assert!(p.width >= 1 && p.width <= MAX_PAGE_PX);
            assert!(p.height >= 1 && p.height <= MAX_PAGE_PX);
        }
        assert!(layout.content_size.width <= MAX_CONTENT_DIM);
        assert!(layout.content_size.height <= MAX_CONTENT_DIM);
        assert!(layout.dpi_scale().is_finite() && layout.dpi_scale() > 0.0);
    }

    #[test]
    fn narrow_page_is_centered_and_pages_stacked() {
        let sizes = [(600.0, 800.0), (300.0, 400.0)];
        let layout = DocLayout::compute(&sizes, 600, 1.0);
        assert_eq!(layout.pages[0].width, 600);
        assert_eq!(layout.pages[0].x, 0);
        assert_eq!(layout.pages[0].y, 0);
        assert_eq!(layout.pages[1].width, 300);
        assert_eq!(layout.pages[1].x, 150);
        assert_eq!(layout.pages[1].y, 800 + PAGE_GAP_PX);
        assert!((layout.dpi_scale() - 0.75).abs() < 0.01);
    }

    #[test]
    fn top_page_and_frac_and_goto_roundtrip() {
        let sizes = [(600.0, 800.0); 5];
        let layout = DocLayout::compute(&sizes, 600, 1.0);
        let y = layout.page_frac_to_scroll_y(3, 0.25).expect("y");
        let (page, frac) = layout.top_page_and_frac(0.0, y, 600, 600).expect("top");
        assert_eq!(page, 3);
        assert!((frac - 0.25).abs() < 0.01);
        // Boşlukta bir sonraki sayfaya geçer.
        let gap_y = (layout.pages[0].y + layout.pages[0].height + 4) as f32;
        let (p2, f2) = layout.top_page_and_frac(0.0, gap_y, 600, 600).expect("gap");
        assert_eq!(p2, 2);
        assert_eq!(f2, 0.0);
        // Büyük sayfa numarası son sayfaya kırpılır.
        assert!(layout.page_frac_to_scroll_y(999, 0.0).is_some());
    }

    #[test]
    fn visible_page_range_uses_binary_search() {
        let sizes = [(600.0, 800.0); 300];
        let layout = DocLayout::compute(&sizes, 600, 1.0);
        assert_eq!(layout.visible_page_range(0, 600), 0..1);
        assert_eq!(layout.visible_page_range(0, 900), 0..2);
        let p50 = layout.pages[50].y;
        assert_eq!(layout.visible_page_range(p50, p50 + 100), 50..51);
    }
}
