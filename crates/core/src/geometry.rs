//! Fiziksel piksel uzayı. Logical dönüşüm yalnızca sınırda (host ve Wayland) yapılır.

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

/// Ekran konumu; ekran dışına taşabildiği için işaretlidir.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Tampon içindeki değişen bölge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// İçerik -> ekran dönüşümü. Çizim ve hit testing aynı değeri kullanır.
/// `screen = (local - scroll) * scale + origin`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceTransform {
    pub origin: Point,
    pub scale: f32,
    pub scroll: Point,
}
