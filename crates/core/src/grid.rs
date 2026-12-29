//! Grid modeli: `UiOp` akışını hücrelere uygular. Renderer `Grids`'i salt okur.
//! İçerik `flush` arasında yarım olabilir; renderer yalnızca `flush` sonrası çizer.

use crate::{
    geometry::{Rect, Size},
    id::{GridId, WinId},
    ui::{HlAttr, ModeInfo},
};
use std::collections::HashMap;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct GridCell {
    pub text: String,
    pub hl: u64,
}

// `clone_from` metin tamponlarını yeniden kullanır: her `flush` bütün hücreleri kopyalar.
impl Clone for GridCell {
    fn clone(&self) -> Self {
        Self {
            text: self.text.clone(),
            hl: self.hl,
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.text.clone_from(&source.text);
        self.hl = source.hl;
    }
}

#[derive(Debug, Default)]
pub struct Grid {
    pub width: u32,
    pub height: u32,
    /// Satır öncelikli, uzunluk `width * height`.
    pub cells: Vec<GridCell>,
    /// İçerik her değiştiğinde artar; renderer önbelleği bununla geçersizlenir.
    pub revision: u64,
}

impl Clone for Grid {
    fn clone(&self) -> Self {
        Self {
            width: self.width,
            height: self.height,
            cells: self.cells.clone(),
            revision: self.revision,
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.width = source.width;
        self.height = source.height;
        self.cells.clone_from(&source.cells);
        self.revision = source.revision;
    }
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

#[derive(Debug, Default)]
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

impl Clone for Grids {
    fn clone(&self) -> Self {
        let mut out = Self::default();
        out.clone_from(self);
        out
    }

    fn clone_from(&mut self, source: &Self) {
        self.grids.retain(|id, _| source.grids.contains_key(id));
        for (id, grid) in &source.grids {
            match self.grids.get_mut(id) {
                Some(own) => own.clone_from(grid),
                None => {
                    self.grids.insert(*id, grid.clone());
                }
            }
        }
        self.placements.clone_from(&source.placements);
        self.margins.clone_from(&source.margins);
        self.highlights.clone_from(&source.highlights);
        self.colors = source.colors;
        self.cursor = source.cursor;
        self.modes.clone_from(&source.modes);
        self.title.clone_from(&source.title);
    }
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

#[cfg(test)]
mod publish_tests {
    use super::*;

    #[test]
    fn clone_from_matches_clone_after_changes_and_removals() {
        let grid = |texts: &[&str], revision| Grid {
            width: texts.len() as u32,
            height: 1,
            cells: texts
                .iter()
                .map(|t| GridCell {
                    text: (*t).to_owned(),
                    hl: revision,
                })
                .collect(),
            revision,
        };
        let mut source = Grids::default();
        source.grids.insert(GridId(1), grid(&["a", "漢"], 1));
        source.grids.insert(GridId(2), grid(&["b"], 1));
        let mut published = source.clone();
        source.grids.remove(&GridId(2));
        // Yok edilip yeniden kurulan grid aynı revizyonla gelebilir.
        source
            .grids
            .insert(GridId(1), grid(&["uzun metin", "", "c"], 1));
        source.grids.insert(GridId(3), grid(&["d"], 1));
        source.title = "yeni".to_owned();
        published.clone_from(&source);
        assert_eq!(published.title, source.title);
        assert_eq!(published.grids.len(), 2);
        for (id, grid) in &source.grids {
            let own = &published.grids[id];
            assert_eq!((own.width, own.height), (grid.width, grid.height));
            assert_eq!(own.cells, grid.cells, "{id:?}");
        }
    }
}
