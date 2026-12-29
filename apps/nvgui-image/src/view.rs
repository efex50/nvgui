//! Görüntüleme durumu: sığdırma (fit <= 1.0), zoom çarpanı, kaydırma ve `ContentSize`.

use nvgui_core::geometry::Size;
use nvgui_ipc::canvas::Viewport;

/// En küçük ve en büyük izin verilen `zoom` (fit ölçeğinin çarpanı).
pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 64.0;
/// En küçük/en büyük etkin ekran ölçeği (ekran pikseli / resim pikseli).
pub const MIN_SCALE: f32 = 0.001;
pub const MAX_SCALE: f32 = 128.0;

/// Ekrandaki resim dikdörtgeni ve kaydırma koordinatları.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageRect {
    /// Resmin ekran üzerindeki sol kenarı (sol üst köşe; pencere dışına taşarsa negatif).
    pub origin_x: f32,
    /// Resmin ekran üzerindeki üst kenarı (pencere dışına taşarsa negatif).
    pub origin_y: f32,
    /// Ölçeklenmiş tam resim genişliği (piksel).
    pub drawn_w: f32,
    /// Ölçeklenmiş tam resim yüksekliği (piksel).
    pub drawn_h: f32,
    /// Ekran pikseli / resim pikseli.
    pub scale: f32,
}

/// Lua ve oturumla senkronlanan görünüm özeti.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewMetrics {
    pub zoom: f32,
    pub fit: bool,
    pub scale: f32,
    pub content_size: Size,
    pub scroll_x: f32,
    pub scroll_y: f32,
}

/// Resim görüntüleyici viewport durum makinesi.
///
/// `zoom` değeri `fit_scale` çarpanıdır: `zoom = 1.0` sığdırma ölçeğidir.
/// Küçük resimlerde `fit_scale` `1.0`'ı geçmez (1x'ten fazla büyütülmez).
#[derive(Debug, Clone)]
pub struct ViewState {
    win_size: Size,
    image_size: Option<(u32, u32)>,
    zoom: f32,
    fit_mode: bool,
    scroll_x: f32,
    scroll_y: f32,
    /// Yerel tuş veya `view` komutu zoom/modu değiştirdiyse `ContentSize` yankısını bastırır.
    local_override: bool,
    last_server_vp: Option<Viewport>,
}

impl ViewState {
    pub fn new(win_size: Size) -> Self {
        Self {
            win_size: sanitize_size(win_size),
            image_size: None,
            zoom: 1.0,
            fit_mode: true,
            scroll_x: 0.0,
            scroll_y: 0.0,
            local_override: false,
            last_server_vp: None,
        }
    }

    pub fn win_size(&self) -> Size {
        self.win_size
    }

    pub fn image_size(&self) -> Option<(u32, u32)> {
        self.image_size
    }

    pub fn fit_mode(&self) -> bool {
        self.fit_mode
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn scroll(&self) -> (f32, f32) {
        (self.scroll_x, self.scroll_y)
    }

    /// Küçük resimleri 1x'ten fazla büyütmeyen sığdırma ölçeği.
    pub fn fit_scale(&self) -> f32 {
        let Some((iw, ih)) = self.image_size else {
            return 1.0;
        };
        if iw == 0 || ih == 0 {
            return 1.0;
        }
        let sx = self.win_size.width as f32 / iw as f32;
        let sy = self.win_size.height as f32 / ih as f32;
        sx.min(sy).clamp(MIN_SCALE, 1.0)
    }

    /// Etkin ölçek (ekran pikseli / resim pikseli).
    pub fn scale(&self) -> f32 {
        (self.fit_scale() * self.zoom).clamp(MIN_SCALE, MAX_SCALE)
    }

    /// Oturuma bildirilecek mantıksal içerik boyutu (ekran pikselinde).
    pub fn content_size(&self) -> Size {
        let Some((iw, ih)) = self.image_size else {
            return self.win_size;
        };
        let scale = self.scale();
        let drawn_w = (iw as f32 * scale).round().max(1.0) as u32;
        let drawn_h = (ih as f32 * scale).round().max(1.0) as u32;
        Size {
            width: self.win_size.width.max(drawn_w),
            height: self.win_size.height.max(drawn_h),
        }
    }

    pub fn metrics(&self) -> ViewMetrics {
        ViewMetrics {
            zoom: self.zoom,
            fit: self.fit_mode,
            scale: self.scale(),
            content_size: self.content_size(),
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
        }
    }

    /// Ekrandaki resim yerleşimini döndürür.
    pub fn image_rect(&self) -> Option<ImageRect> {
        let (iw, ih) = self.image_size?;
        let scale = self.scale();
        let drawn_w = iw as f32 * scale;
        let drawn_h = ih as f32 * scale;
        let origin_x = if drawn_w <= self.win_size.width as f32 {
            ((self.win_size.width as f32 - drawn_w) * 0.5).floor()
        } else {
            -self.scroll_x
        };
        let origin_y = if drawn_h <= self.win_size.height as f32 {
            ((self.win_size.height as f32 - drawn_h) * 0.5).floor()
        } else {
            -self.scroll_y
        };
        Some(ImageRect {
            origin_x,
            origin_y,
            drawn_w,
            drawn_h,
            scale,
        })
    }

    /// Yeni resim yüklendiğinde görünümü fit (1.0) durumuna getirir.
    pub fn set_image(&mut self, width: u32, height: u32) -> ViewMetrics {
        self.image_size = Some((width.max(1), height.max(1)));
        self.zoom = 1.0;
        self.fit_mode = true;
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.local_override = true;
        self.metrics()
    }

    /// Resim temizlendiğinde (hata veya boş durum) düz zemine döner.
    pub fn update_image(&mut self, width: u32, height: u32) -> ViewMetrics {
        self.image_size = Some((width.max(1), height.max(1)));
        self.clamp_scroll();
        self.metrics()
    }

    pub fn clear_image(&mut self) -> ViewMetrics {
        self.image_size = None;
        self.zoom = 1.0;
        self.fit_mode = true;
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.local_override = false;
        self.metrics()
    }

    /// Pencere boyutu değiştiğinde scroll sınırlarını günceller.
    pub fn set_window_size(&mut self, new_size: Size) -> ViewMetrics {
        self.win_size = sanitize_size(new_size);
        if self.fit_mode {
            self.zoom = 1.0;
            self.scroll_x = 0.0;
            self.scroll_y = 0.0;
        } else {
            self.clamp_scroll();
        }
        self.metrics()
    }

    /// Sığdırma (fit) kipine geçer.
    pub fn set_fit(&mut self) -> ViewMetrics {
        self.fit_mode = true;
        self.zoom = 1.0;
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
        self.local_override = true;
        self.metrics()
    }

    /// %100 (1 ekran pikseli = 1 resim pikseli) kipine geçer.
    pub fn set_actual(&mut self) -> ViewMetrics {
        let target_zoom = (1.0 / self.fit_scale()).clamp(MIN_ZOOM, MAX_ZOOM);
        self.fit_mode = false;
        self.set_zoom_centered(target_zoom);
        self.local_override = true;
        self.metrics()
    }

    /// Göreli zoom çarpanı uygular; görünen bölgenin merkezini korur.
    pub fn zoom_by(&mut self, factor: f32) -> ViewMetrics {
        if !factor.is_finite() || factor <= 0.0 {
            return self.metrics();
        }
        let next = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.fit_mode = false;
        self.set_zoom_centered(next);
        self.local_override = true;
        self.metrics()
    }

    /// Ekran pikseli cinsinden göreli kaydırma yapar.
    pub fn pan_by(&mut self, dx: f32, dy: f32) -> ViewMetrics {
        if dx.is_finite() {
            self.scroll_x += dx;
        }
        if dy.is_finite() {
            self.scroll_y += dy;
        }
        self.clamp_scroll();
        self.local_override = true;
        self.metrics()
    }

    /// Dikey kaydırmayı en başa (0) çeker.
    pub fn scroll_top(&mut self) -> ViewMetrics {
        self.scroll_y = 0.0;
        self.local_override = true;
        self.metrics()
    }

    /// Dikey kaydırmayı en sona çeker.
    pub fn scroll_bottom(&mut self) -> ViewMetrics {
        let content = self.content_size();
        self.scroll_y = content.height.saturating_sub(self.win_size.height) as f32;
        self.local_override = true;
        self.metrics()
    }

    /// Oturumdan gelen `Viewport` olayını uygular.
    ///
    /// Eğer yerel tuş/komut değişikliğinden hemen sonra gelen bir `ContentSize`
    /// yankısıysa (sunucunun önceki gönderdiği değerle aynı zoom'a sahipse) mevcut
    /// yerel durumu ezmez. Döner: `(görünüm_değişti_mi, content_size_değişti_mi)`.
    pub fn apply_server_viewport(&mut self, vp: Viewport) -> (bool, bool) {
        let norm_zoom = if vp.zoom.is_finite() && vp.zoom > 0.0 {
            vp.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        };
        let norm_sx = if vp.scroll_x.is_finite() {
            vp.scroll_x.max(0.0)
        } else {
            0.0
        };
        let norm_sy = if vp.scroll_y.is_finite() {
            vp.scroll_y.max(0.0)
        } else {
            0.0
        };

        let prev_server = self.last_server_vp;
        self.last_server_vp = Some(Viewport {
            scroll_x: norm_sx,
            scroll_y: norm_sy,
            zoom: norm_zoom,
            size: vp.size,
        });

        if self.local_override {
            let is_echo = match prev_server {
                None => (norm_zoom - 1.0).abs() <= 1e-4 && norm_sx <= 0.5 && norm_sy <= 0.5,
                Some(prev) => {
                    (prev.zoom - norm_zoom).abs() <= 1e-4
                        && (prev.scroll_x - norm_sx).abs() <= 1.0
                        && (prev.scroll_y - norm_sy).abs() <= 1.0
                }
            };
            if is_echo {
                return (false, false);
            }
            self.local_override = false;
        }

        let old_zoom = self.zoom;
        let old_sx = self.scroll_x;
        let old_sy = self.scroll_y;
        let old_fit = self.fit_mode;
        let old_cs = self.content_size();

        self.zoom = norm_zoom;
        self.fit_mode = (norm_zoom - 1.0).abs() <= 1e-4 && norm_sx <= 0.5 && norm_sy <= 0.5;
        self.scroll_x = norm_sx;
        self.scroll_y = norm_sy;
        self.clamp_scroll();

        let new_cs = self.content_size();
        let zoom_changed = (self.zoom - old_zoom).abs() > 1e-4 || self.fit_mode != old_fit;
        let scroll_changed =
            (self.scroll_x - old_sx).abs() > 0.5 || (self.scroll_y - old_sy).abs() > 0.5;
        (zoom_changed || scroll_changed, new_cs != old_cs)
    }

    fn set_zoom_centered(&mut self, next_zoom: f32) {
        let old_scale = self.scale();
        let old_rect = self.image_rect();
        let half_w = self.win_size.width as f32 * 0.5;
        let half_h = self.win_size.height as f32 * 0.5;

        let (img_cx, img_cy) = match old_rect {
            Some(r) => (
                (half_w - r.origin_x) / old_scale,
                (half_h - r.origin_y) / old_scale,
            ),
            None => (0.0, 0.0),
        };

        self.zoom = next_zoom;
        let new_scale = self.scale();
        self.scroll_x = img_cx * new_scale - half_w;
        self.scroll_y = img_cy * new_scale - half_h;
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let content = self.content_size();
        let max_x = content.width.saturating_sub(self.win_size.width) as f32;
        let max_y = content.height.saturating_sub(self.win_size.height) as f32;
        self.scroll_x = if self.scroll_x.is_finite() {
            self.scroll_x.clamp(0.0, max_x)
        } else {
            0.0
        };
        self.scroll_y = if self.scroll_y.is_finite() {
            self.scroll_y.clamp(0.0, max_y)
        } else {
            0.0
        };
    }
}

fn sanitize_size(size: Size) -> Size {
    Size {
        width: size.width.max(1),
        height: size.height.max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_image_is_not_upscaled_in_fit_mode() {
        let mut vs = ViewState::new(Size {
            width: 800,
            height: 600,
        });
        let m = vs.set_image(200, 100);
        assert!(m.fit);
        assert_eq!(m.zoom, 1.0);
        assert_eq!(m.scale, 1.0);
        assert_eq!(
            m.content_size,
            Size {
                width: 800,
                height: 600
            }
        );
        let rect = vs.image_rect().unwrap();
        assert_eq!(rect.origin_x, 300.0);
        assert_eq!(rect.origin_y, 250.0);
    }

    #[test]
    fn large_image_fit_and_actual_modes() {
        let mut vs = ViewState::new(Size {
            width: 800,
            height: 600,
        });
        let fit = vs.set_image(1600, 1200);
        assert!(fit.fit);
        assert!((fit.scale - 0.5).abs() < 1e-5);
        assert_eq!(
            fit.content_size,
            Size {
                width: 800,
                height: 600
            }
        );

        let actual = vs.set_actual();
        assert!(!actual.fit);
        assert!((actual.scale - 1.0).abs() < 1e-5);
        assert!((actual.zoom - 2.0).abs() < 1e-5);
        assert_eq!(
            actual.content_size,
            Size {
                width: 1600,
                height: 1200
            }
        );
        // Merkezde açılmış olmalı: (1600 - 800) / 2 = 400, (1200 - 600) / 2 = 300.
        assert!((actual.scroll_x - 400.0).abs() < 1.0);
        assert!((actual.scroll_y - 300.0).abs() < 1.0);

        let back_fit = vs.set_fit();
        assert!(back_fit.fit);
        assert!((back_fit.zoom - 1.0).abs() < 1e-5);
        assert!((back_fit.scale - 0.5).abs() < 1e-5);
        assert_eq!(back_fit.scroll_x, 0.0);
        assert_eq!(back_fit.scroll_y, 0.0);
    }

    #[test]
    fn server_echo_does_not_clobber_local_actual_override() {
        let mut vs = ViewState::new(Size {
            width: 800,
            height: 600,
        });
        vs.set_image(1600, 1200);
        let initial_echo = Viewport {
            scroll_x: 0.0,
            scroll_y: 0.0,
            zoom: 1.0,
            size: Size {
                width: 800,
                height: 600,
            },
        };
        assert_eq!(vs.apply_server_viewport(initial_echo), (false, false));

        let actual = vs.set_actual();
        assert!((actual.scale - 1.0).abs() < 1e-5);
        // ContentSize yankısı aynı eski viewport ile gelirse ezmemeli.
        assert_eq!(vs.apply_server_viewport(initial_echo), (false, false));
        assert!((vs.scale() - 1.0).abs() < 1e-5);

        // Kullanıcı Lua'dan yeni bir zoom gönderirse kabul edilmeli.
        let lua_vp = Viewport {
            scroll_x: 100.0,
            scroll_y: 50.0,
            zoom: 4.0,
            size: Size {
                width: 800,
                height: 600,
            },
        };
        assert_eq!(vs.apply_server_viewport(lua_vp), (true, true));
        assert!((vs.scale() - 2.0).abs() < 1e-5);
    }
}
