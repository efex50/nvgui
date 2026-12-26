//! Geometri ve piksel düzeni yardımcıları.

use crate::frame::{PixelFormat, PixelLayout};
use crate::geometry::{PixelRect, Point, Rect, Size, SurfaceTransform};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("genişlik veya yükseklik sıfır: {width}x{height}")]
    ZeroSize { width: u32, height: u32 },
    #[error("piksel düzeni boyut hesabı taştı")]
    Overflow,
    #[error("stride satır bayt sayısından küçük: stride={stride}, min={min_stride}")]
    StrideTooSmall { stride: u32, min_stride: usize },
    #[error("tampon çok küçük: len={len}, gereken={required}")]
    BufferTooSmall { len: usize, required: usize },
}

impl SurfaceTransform {
    pub const fn identity() -> Self {
        Self {
            origin: Point { x: 0.0, y: 0.0 },
            scale: 1.0,
            scroll: Point { x: 0.0, y: 0.0 },
        }
    }

    /// `screen = (local - scroll) * scale + origin`
    pub fn local_to_screen(&self, local: Point) -> Point {
        Point {
            x: (local.x - self.scroll.x) * self.scale + self.origin.x,
            y: (local.y - self.scroll.y) * self.scale + self.origin.y,
        }
    }

    /// `local = (screen - origin) / scale + scroll`. Sıfır veya sonlu olmayan ölçekte `None`.
    pub fn screen_to_local(&self, screen: Point) -> Option<Point> {
        if !self.scale.is_finite() || self.scale == 0.0 {
            return None;
        }
        let x = (screen.x - self.origin.x) / self.scale + self.scroll.x;
        let y = (screen.y - self.origin.y) / self.scale + self.scroll.y;
        if x.is_finite() && y.is_finite() {
            Some(Point { x, y })
        } else {
            None
        }
    }
}

impl Rect {
    pub fn is_empty(&self) -> bool {
        !(self.width > 0.0
            && self.height > 0.0
            && self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite())
    }

    /// Yarı açık `[x, x + width) × [y, y + height)` üyelik testi.
    pub fn contains(&self, p: Point) -> bool {
        if self.is_empty() || !p.x.is_finite() || !p.y.is_finite() {
            return false;
        }
        let right = self.x + self.width;
        let bottom = self.y + self.height;
        p.x >= self.x && p.x < right && p.y >= self.y && p.y < bottom
    }

    /// Kesişim boşsa veya sonlu değilse sıfır dikdörtgen döner.
    pub fn intersect(&self, other: &Rect) -> Rect {
        if self.is_empty() || other.is_empty() {
            return Rect::default();
        }
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        if right <= left || bottom <= top || !right.is_finite() || !bottom.is_finite() {
            Rect::default()
        } else {
            Rect {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            }
        }
    }
}

impl PixelRect {
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// İki bölgeyi kapsayan en küçük dikdörtgen (u32 taşmasına karşı doygun).
    pub fn union(&self, other: PixelRect) -> PixelRect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        let x0 = u64::from(self.x.min(other.x));
        let y0 = u64::from(self.y.min(other.y));
        let x1 = (u64::from(self.x) + u64::from(self.width))
            .max(u64::from(other.x) + u64::from(other.width));
        let y1 = (u64::from(self.y) + u64::from(self.height))
            .max(u64::from(other.y) + u64::from(other.height));
        PixelRect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0).min(u64::from(u32::MAX)) as u32,
            height: (y1 - y0).min(u64::from(u32::MAX)) as u32,
        }
    }

    /// `[0, bounds.width) × [0, bounds.height)` içine kırpar; boş kalırsa `None`.
    pub fn clamp_to(&self, bounds: Size) -> Option<PixelRect> {
        if self.is_empty() || bounds.width == 0 || bounds.height == 0 {
            return None;
        }
        let x0 = u64::from(self.x).min(u64::from(bounds.width));
        let y0 = u64::from(self.y).min(u64::from(bounds.height));
        let x1 = (u64::from(self.x) + u64::from(self.width)).min(u64::from(bounds.width));
        let y1 = (u64::from(self.y) + u64::from(self.height)).min(u64::from(bounds.height));
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(PixelRect {
                x: x0 as u32,
                y: y0 as u32,
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            })
        }
    }

    /// Boş olmayan tüm bölgeleri tek bir sınırlayıcı dikdörtgende birleştirir.
    pub fn merge_all(rects: impl IntoIterator<Item = PixelRect>) -> Option<PixelRect> {
        let mut acc: Option<PixelRect> = None;
        for rect in rects {
            if rect.is_empty() {
                continue;
            }
            acc = Some(match acc {
                Some(prev) => prev.union(rect),
                None => rect,
            });
        }
        acc
    }
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgba8 | PixelFormat::Bgra8 | PixelFormat::Rgbx8 | PixelFormat::Bgrx8 => 4,
        }
    }
}

impl PixelLayout {
    /// Gerekli toplam bayt sayısını (`stride * height`) taşma kontrollü hesaplar.
    pub fn required_len(&self) -> Result<usize, LayoutError> {
        if self.width == 0 || self.height == 0 {
            return Err(LayoutError::ZeroSize {
                width: self.width,
                height: self.height,
            });
        }
        let width = usize::try_from(self.width).map_err(|_| LayoutError::Overflow)?;
        let height = usize::try_from(self.height).map_err(|_| LayoutError::Overflow)?;
        let stride = usize::try_from(self.stride).map_err(|_| LayoutError::Overflow)?;
        let min_stride = width
            .checked_mul(self.format.bytes_per_pixel())
            .ok_or(LayoutError::Overflow)?;
        if stride < min_stride {
            return Err(LayoutError::StrideTooSmall {
                stride: self.stride,
                min_stride,
            });
        }
        stride.checked_mul(height).ok_or(LayoutError::Overflow)
    }

    /// Düzenin taşmadığını, stride'ın yeterli olduğunu ve `len` baytlık tampona sığdığını doğrular.
    pub fn validate(&self, len: usize) -> Result<(), LayoutError> {
        let required = self.required_len()?;
        if len < required {
            return Err(LayoutError::BufferTooSmall { len, required });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::AlphaMode;

    #[test]
    fn transform_round_trip() {
        let t = SurfaceTransform {
            origin: Point { x: 120.0, y: 40.0 },
            scale: 2.5,
            scroll: Point { x: 16.0, y: 32.0 },
        };
        let local = Point { x: 56.0, y: 72.0 };
        let screen = t.local_to_screen(local);
        assert_eq!(screen, Point { x: 220.0, y: 140.0 });
        let back = t.screen_to_local(screen).expect("sonlu ters dönüşüm");
        assert!((back.x - local.x).abs() < 1e-4);
        assert!((back.y - local.y).abs() < 1e-4);
    }

    #[test]
    fn transform_rejects_zero_or_non_finite_scale() {
        for scale in [0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let t = SurfaceTransform {
                origin: Point::default(),
                scale,
                scroll: Point::default(),
            };
            assert_eq!(t.screen_to_local(Point { x: 10.0, y: 10.0 }), None);
        }
    }

    #[test]
    fn rect_contains_half_open_and_empty() {
        let r = Rect {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
        };
        assert!(!r.is_empty());
        assert!(r.contains(Point { x: 10.0, y: 20.0 }));
        assert!(r.contains(Point { x: 39.9, y: 59.9 }));
        assert!(!r.contains(Point { x: 40.0, y: 20.0 }));
        assert!(!r.contains(Point { x: 10.0, y: 60.0 }));
        assert!(!r.contains(Point {
            x: f32::NAN,
            y: 25.0
        }));

        for empty in [
            Rect::default(),
            Rect {
                x: 0.0,
                y: 0.0,
                width: -5.0,
                height: 10.0,
            },
            Rect {
                x: 0.0,
                y: 0.0,
                width: f32::NAN,
                height: 10.0,
            },
        ] {
            assert!(empty.is_empty());
            assert!(!empty.contains(Point::default()));
        }
    }

    #[test]
    fn rect_intersect_overlap_and_disjoint() {
        let a = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 80.0,
        };
        let b = Rect {
            x: 50.0,
            y: 40.0,
            width: 100.0,
            height: 100.0,
        };
        assert_eq!(
            a.intersect(&b),
            Rect {
                x: 50.0,
                y: 40.0,
                width: 50.0,
                height: 40.0,
            }
        );

        let disjoint = Rect {
            x: 100.0,
            y: 0.0,
            width: 20.0,
            height: 20.0,
        };
        assert!(a.intersect(&disjoint).is_empty());
    }

    #[test]
    fn pixel_rect_union_clamp_and_merge_all() {
        let a = PixelRect {
            x: 10,
            y: 20,
            width: 30,
            height: 10,
        };
        let b = PixelRect {
            x: 5,
            y: 25,
            width: 50,
            height: 20,
        };
        let empty = PixelRect {
            x: 99,
            y: 99,
            width: 0,
            height: 10,
        };
        assert_eq!(
            a.union(b),
            PixelRect {
                x: 5,
                y: 20,
                width: 50,
                height: 25,
            }
        );
        assert_eq!(a.union(empty), a);
        assert_eq!(empty.union(b), b);
        assert_eq!(PixelRect::merge_all([empty]), None);
        assert_eq!(PixelRect::merge_all([empty, a, b]), Some(a.union(b)));

        let saturated = PixelRect {
            x: u32::MAX - 5,
            y: 0,
            width: 100,
            height: 4,
        };
        let merged = saturated.union(PixelRect {
            x: u32::MAX - 10,
            y: 0,
            width: 20,
            height: 4,
        });
        assert_eq!(merged.x, u32::MAX - 10);
        assert_eq!(merged.width, 105);

        assert_eq!(
            saturated.clamp_to(Size {
                width: u32::MAX,
                height: 10
            }),
            Some(PixelRect {
                x: u32::MAX - 5,
                y: 0,
                width: 5,
                height: 4,
            })
        );
        assert_eq!(
            b.clamp_to(Size {
                width: 5,
                height: 100
            }),
            None
        );
    }

    #[test]
    fn pixel_layout_validation() {
        let ok = PixelLayout {
            width: 16,
            height: 8,
            stride: 80,
            format: PixelFormat::Bgra8,
            alpha: AlphaMode::Premultiplied,
        };
        assert_eq!(ok.required_len(), Ok(640));
        assert_eq!(ok.validate(640), Ok(()));
        assert_eq!(ok.validate(1024), Ok(()));
        assert_eq!(
            ok.validate(639),
            Err(LayoutError::BufferTooSmall {
                len: 639,
                required: 640
            })
        );

        let zero = PixelLayout { width: 0, ..ok };
        assert_eq!(
            zero.validate(100),
            Err(LayoutError::ZeroSize {
                width: 0,
                height: 8
            })
        );

        let bad_stride = PixelLayout { stride: 60, ..ok };
        assert_eq!(
            bad_stride.validate(10_000),
            Err(LayoutError::StrideTooSmall {
                stride: 60,
                min_stride: 64
            })
        );

        let huge = PixelLayout {
            width: u32::MAX,
            height: u32::MAX,
            stride: u32::MAX,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Straight,
        };
        assert!(matches!(
            huge.validate(usize::MAX - 1),
            Err(LayoutError::Overflow | LayoutError::StrideTooSmall { .. })
        ));
    }
}
