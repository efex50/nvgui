//! Grid modeli: `UiOp` akışını hücrelere uygular. Renderer `Grids`'i salt okur.
//! İçerik `flush` arasında yarım olabilir; renderer yalnızca `flush` sonrası çizer.

use crate::{
    geometry::{Rect, Size},
    id::{GridId, WinId},
    ui::{HlAttr, ModeInfo},
};
use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridCell {
    pub text: String,
    pub hl: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Grid {
    pub width: u32,
    pub height: u32,
    /// Satır öncelikli, uzunluk `width * height`.
    pub cells: Vec<GridCell>,
    /// İçerik her değiştiğinde artar; renderer önbelleği bununla geçersizlenir.
    pub revision: u64,
}

/// Pencerenin metin dışı kenarları (winbar, float kenarlığı), hücre birimiyle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margins {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

/// Hücre birimiyle pencere yerleşimi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub win: Option<WinId>,
    pub row: u32,
    pub col: u32,
    pub z: i32,
    pub order: u64,
    pub floating: bool,
    pub mouse: bool,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DefaultColors {
    pub fg: u32,
    pub bg: u32,
    pub sp: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorState {
    pub grid: Option<GridId>,
    pub row: u32,
    pub col: u32,
    pub mode: ModeInfo,
    pub busy: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Grids {
    pub grids: HashMap<GridId, Grid>,
    pub placements: HashMap<GridId, Placement>,
    pub margins: HashMap<GridId, Margins>,
    pub highlights: HashMap<u64, HlAttr>,
    pub colors: DefaultColors,
    pub cursor: CursorState,
    pub modes: Vec<ModeInfo>,
    pub title: String,
}

impl Grids {
    /// Gömülü içeriğin yerleşeceği alan: grid'in sol üstüne göre piksel dikdörtgeni.
    pub fn content_rect(&self, grid: GridId, cell: Size) -> Option<Rect> {
        let g = self.grids.get(&grid)?;
        let m = self.margins.get(&grid).copied().unwrap_or_default();
        let width = g.width.saturating_sub(m.left.saturating_add(m.right));
        let height = g.height.saturating_sub(m.top.saturating_add(m.bottom));
        Some(Rect {
            x: m.left as f32 * cell.width as f32,
            y: m.top as f32 * cell.height as f32,
            width: width as f32 * cell.width as f32,
            height: height as f32 * cell.height as f32,
        })
    }
}
