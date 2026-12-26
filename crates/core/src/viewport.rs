//! Pencere başına viewport durumu ve en-boy korumalı yerleşim hesabı.

use crate::geometry::{Point, Rect, Size, SurfaceTransform};

/// Pencere başına canvas pan/zoom durumu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportState {
    pub scroll: Point,
    pub zoom: f32,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            scroll: Point::default(),
            zoom: 1.0,
        }
    }
}

impl ViewportState {
    pub fn new(scroll: Point, zoom: f32) -> Self {
        Self { scroll, zoom }.normalized()
    }

    /// Sonlu olmayan kaydırma değerlerini 0'a, geçersiz zoom'u 1.0'a çeker.
    pub fn normalized(self) -> Self {
        let scroll = Point {
            x: if self.scroll.x.is_finite() {
                self.scroll.x
            } else {
                0.0
            },
            y: if self.scroll.y.is_finite() {
                self.scroll.y
            } else {
                0.0
            },
        };
        let zoom = if self.zoom.is_finite() && self.zoom > 0.0 {
            self.zoom
        } else {
            1.0
        };
        Self { scroll, zoom }
    }

    pub fn to_transform(&self, origin: Point) -> SurfaceTransform {
        let vp = self.normalized();
        SurfaceTransform {
            origin,
            scale: vp.zoom,
            scroll: vp.scroll,
        }
    }

    /// Kaydırmayı `[0, content - window / zoom]` aralığına kırpar.
    /// `content` veya `window` boşsa ya da içerik pencereye sığıyorsa kaydırma `0` olur.
    pub fn clamped_to(self, content: Size, window: Size) -> Self {
        let vp = self.normalized();
        if content.width == 0 || content.height == 0 || window.width == 0 || window.height == 0 {
            return Self {
                scroll: Point::default(),
                zoom: vp.zoom,
            };
        }
        let max_x = (content.width as f32 - window.width as f32 / vp.zoom).max(0.0);
        let max_y = (content.height as f32 - window.height as f32 / vp.zoom).max(0.0);
        Self {
            scroll: Point {
                x: vp.scroll.x.clamp(0.0, max_x),
                y: vp.scroll.y.clamp(0.0, max_y),
            },
            zoom: vp.zoom,
        }
    }
}

/// İçeriği en-boy oranını koruyarak `container` içine sığdırıp ortalayan dönüşüm.
pub fn fit_centered(content: Size, container: Rect) -> SurfaceTransform {
    if content.width == 0 || content.height == 0 || container.is_empty() {
        return SurfaceTransform {
            origin: Point {
                x: container.x,
                y: container.y,
            },
            scale: 1.0,
            scroll: Point::default(),
        };
    }
    let sx = container.width / content.width as f32;
    let sy = container.height / content.height as f32;
    let scale = sx.min(sy);
    let drawn_w = content.width as f32 * scale;
    let drawn_h = content.height as f32 * scale;
    let origin = Point {
        x: container.x + (container.width - drawn_w) * 0.5,
        y: container.y + (container.height - drawn_h) * 0.5,
    };
    SurfaceTransform {
        origin,
        scale,
        scroll: Point::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_defaults_and_normalization() {
        assert_eq!(
            ViewportState::default(),
            ViewportState {
                scroll: Point { x: 0.0, y: 0.0 },
                zoom: 1.0,
            }
        );
        let bad = ViewportState::new(
            Point {
                x: f32::NAN,
                y: f32::INFINITY,
            },
            -2.0,
        );
        assert_eq!(bad, ViewportState::default());

        let vp = ViewportState::new(Point { x: 10.0, y: 20.0 }, 2.0);
        let t = vp.to_transform(Point { x: 100.0, y: 50.0 });
        assert_eq!(
            t,
            SurfaceTransform {
                origin: Point { x: 100.0, y: 50.0 },
                scale: 2.0,
                scroll: Point { x: 10.0, y: 20.0 },
            }
        );
    }

    #[test]
    fn fit_centered_preserves_aspect_and_centers() {
        let t = fit_centered(
            Size {
                width: 800,
                height: 400,
            },
            Rect {
                x: 100.0,
                y: 50.0,
                width: 400.0,
                height: 400.0,
            },
        );
        assert_eq!(t.scale, 0.5);
        assert_eq!(t.origin, Point { x: 100.0, y: 150.0 });
        assert_eq!(
            t.local_to_screen(Point { x: 800.0, y: 400.0 }),
            Point { x: 500.0, y: 350.0 }
        );

        let tall = fit_centered(
            Size {
                width: 200,
                height: 400,
            },
            Rect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 200.0,
            },
        );
        assert_eq!(tall.scale, 0.5);
        assert_eq!(tall.origin, Point { x: 150.0, y: 0.0 });
    }

    #[test]
    fn clamped_to_bounds_scroll_by_content_minus_window_over_zoom() {
        let content = Size {
            width: 800,
            height: 600,
        };
        let window = Size {
            width: 400,
            height: 400,
        };

        let vp = ViewportState::new(Point { x: -20.0, y: 900.0 }, 1.0);
        assert_eq!(
            vp.clamped_to(content, window),
            ViewportState {
                scroll: Point { x: 0.0, y: 200.0 },
                zoom: 1.0,
            }
        );

        let zoomed = ViewportState::new(Point { x: 700.0, y: 500.0 }, 2.0);
        assert_eq!(
            zoomed.clamped_to(content, window),
            ViewportState {
                scroll: Point { x: 600.0, y: 400.0 },
                zoom: 2.0,
            }
        );

        let small = ViewportState::new(Point { x: 50.0, y: 50.0 }, 0.5);
        assert_eq!(
            small.clamped_to(content, window),
            ViewportState {
                scroll: Point { x: 0.0, y: 0.0 },
                zoom: 0.5,
            }
        );

        assert_eq!(
            vp.clamped_to(Size::default(), window).scroll,
            Point::default()
        );
    }
}
