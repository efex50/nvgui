//! Tek sıralı sahne. Metin grid'leri, surface'ler ve overlay'ler aynı listededir;
//! böylece Telescope gibi float'lar uygulama yüzeyinin üstünde kalır.

use crate::{
    geometry::{Point, Rect, SurfaceTransform},
    id::{GridId, ImageKey},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Draw {
    Fill {
        rgba: [f32; 4],
    },
    Grid {
        grid: GridId,
        origin: Point,
    },
    Image {
        image: ImageKey,
        transform: SurfaceTransform,
    },
    /// Hücreye gömülü yüzey; `Image` gibi çizilir ama fare olayı almaz.
    Embed {
        image: ImageKey,
        transform: SurfaceTransform,
    },
    Cursor {
        grid: GridId,
    },
    Border {
        rgba: [f32; 4],
        width: f32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderNode {
    pub z: i32,
    /// Aynı z içinde kararlı sıra (`win_float_pos` compindex).
    pub order: u64,
    pub clip: Rect,
    pub draw: Draw,
}

/// `(z, order)`'a göre sıralı; hit testing aynı listeyi tersten gezer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub nodes: Vec<RenderNode>,
}
