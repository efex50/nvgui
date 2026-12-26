//! Grid modeli: `UiOp` akışını hücrelere uygular. Renderer `Grids`'i salt okur.
//! İçerik `flush` arasında yarım olabilir; renderer yalnızca `flush` sonrası çizer.

use crate::{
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
    pub highlights: HashMap<u64, HlAttr>,
    pub colors: DefaultColors,
    pub cursor: CursorState,
    pub modes: Vec<ModeInfo>,
    pub title: String,
}
