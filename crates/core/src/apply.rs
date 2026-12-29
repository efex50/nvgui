//! `UiOp` olaylarını `Grids` modeline uygular ve highlight renklerini çözer.

use crate::grid::{DefaultColors, Grid, GridCell, Grids, Placement};
use crate::id::{GridId, WinId};
use crate::ui::UiOp;

/// Kök Neovim grid'i; her zaman `(0, 0)`'da ve `z = 0`'da kalır.
pub const ROOT_GRID: GridId = GridId(1);
/// Normal pencerelerin katmanı.
pub const NORMAL_Z: i32 = 1;
/// Float ve mesaj grid'lerinin Neovim `zindex` tabanı.
pub const FLOAT_Z_BASE: i32 = 10;
/// Kötü biçimli `grid_resize` olaylarının bellek tüketmesini önlemek için üst sınır.
const MAX_GRID_CELLS: usize = 1_048_576;

/// Varsayılan renkler ve `reverse` uygulanmış highlight özniteliği.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResolvedHl {
    pub fg: u32,
    pub bg: u32,
    pub sp: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub undercurl: bool,
    pub strikethrough: bool,
}

fn blank_cell() -> GridCell {
    GridCell {
        text: " ".to_owned(),
        hl: 0,
    }
}

fn root_placement(win: Option<WinId>) -> Placement {
    Placement {
        win,
        row: 0,
        col: 0,
        z: 0,
        order: 0,
        floating: false,
        mouse: true,
        visible: true,
    }
}

/// 24-bit `0xRRGGBB` rengi opak `[r, g, b, 1.0]` dizisine çevirir.
pub fn rgb_to_rgba(rgb: u32) -> [f32; 4] {
    let r = ((rgb >> 16) & 0xff) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xff) as f32 / 255.0;
    let b = (rgb & 0xff) as f32 / 255.0;
    [r, g, b, 1.0]
}

impl Grids {
    /// Highlight kimliğini varsayılan renkler ve `reverse` uygulanmış halde çözer.
    pub fn resolve(&self, hl: u64) -> ResolvedHl {
        let attr = self.highlights.get(&hl).copied().unwrap_or_default();
        let mut fg = attr.fg.unwrap_or(self.colors.fg);
        let mut bg = attr.bg.unwrap_or(self.colors.bg);
        let sp = attr.sp.unwrap_or(self.colors.sp);
        if attr.reverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        ResolvedHl {
            fg,
            bg,
            sp,
            bold: attr.bold,
            italic: attr.italic,
            underline: attr.underline,
            undercurl: attr.undercurl,
            strikethrough: attr.strikethrough,
        }
    }

    /// Tek bir Neovim UI olayını uygular; sınır dışı veya bilinmeyen grid olayları panik üretmez.
    pub fn apply(&mut self, op: &UiOp) {
        match op {
            UiOp::GridResize {
                grid,
                width,
                height,
            } => self.resize_grid(*grid, *width, *height),
            UiOp::GridLine {
                grid,
                row,
                col,
                cells,
            } => self.write_line(*grid, *row, *col, cells),
            UiOp::GridScroll {
                grid,
                top,
                bottom,
                left,
                right,
                rows,
            } => self.scroll_grid(*grid, *top, *bottom, *left, *right, *rows),
            UiOp::GridClear(grid) => {
                if let Some(g) = self.grids.get_mut(grid) {
                    for cell in &mut g.cells {
                        *cell = blank_cell();
                    }
                    g.revision = g.revision.wrapping_add(1);
                }
            }
            UiOp::GridDestroy(grid) => {
                self.grids.remove(grid);
                self.placements.remove(grid);
                self.margins.remove(grid);
                if self.cursor.grid == Some(*grid) {
                    self.cursor.grid = None;
                }
            }
            UiOp::CursorGoto { grid, row, col } => {
                if let Some(g) = self.grids.get(grid)
                    && *row < g.height
                    && *col < g.width
                {
                    self.cursor.grid = Some(*grid);
                    self.cursor.row = *row;
                    self.cursor.col = *col;
                }
            }
            UiOp::WinPos {
                grid,
                win,
                row,
                col,
                width: _,
                height: _,
            } => {
                let placement = if *grid == ROOT_GRID {
                    root_placement(Some(*win))
                } else {
                    Placement {
                        win: Some(*win),
                        row: *row,
                        col: *col,
                        z: NORMAL_Z,
                        order: 0,
                        floating: false,
                        mouse: true,
                        visible: true,
                    }
                };
                self.placements.insert(*grid, placement);
            }
            UiOp::WinFloatPos {
                grid,
                win,
                row,
                col,
                z,
                order,
                mouse,
            } => {
                let placement = if *grid == ROOT_GRID {
                    root_placement(Some(*win))
                } else {
                    Placement {
                        win: Some(*win),
                        row: *row,
                        col: *col,
                        z: (*z).max(0).saturating_add(FLOAT_Z_BASE),
                        order: *order,
                        floating: true,
                        mouse: *mouse,
                        visible: true,
                    }
                };
                self.placements.insert(*grid, placement);
            }
            UiOp::WinMargins { grid, margins } => {
                self.margins.insert(*grid, *margins);
            }
            UiOp::MsgSetPos {
                grid,
                row,
                z,
                order,
            } => {
                let placement = if *grid == ROOT_GRID {
                    root_placement(None)
                } else {
                    Placement {
                        win: None,
                        row: *row,
                        col: 0,
                        z: (*z).max(0).saturating_add(FLOAT_Z_BASE),
                        order: *order,
                        floating: true,
                        mouse: true,
                        visible: true,
                    }
                };
                self.placements.insert(*grid, placement);
            }
            UiOp::WinHide(grid) => {
                if *grid != ROOT_GRID
                    && let Some(placement) = self.placements.get_mut(grid)
                {
                    placement.visible = false;
                }
            }
            UiOp::WinClose(grid) => {
                if *grid != ROOT_GRID {
                    self.placements.remove(grid);
                }
            }
            UiOp::DefaultColors { fg, bg, sp } => {
                self.colors = DefaultColors {
                    fg: *fg,
                    bg: *bg,
                    sp: *sp,
                };
            }
            UiOp::HlAttr { id, attr } => {
                self.highlights.insert(*id, *attr);
            }
            UiOp::ModeInfo(modes) => {
                self.modes = modes.clone();
            }
            UiOp::ModeChange { name: _, index } => {
                if let Some(mode) = self.modes.get(*index as usize).copied() {
                    self.cursor.mode = mode;
                }
            }
            UiOp::BusyStart => self.cursor.busy = true,
            UiOp::BusyStop => self.cursor.busy = false,
            UiOp::SetTitle(title) => self.title = title.clone(),
            UiOp::Flush => {}
        }
    }

    fn resize_grid(&mut self, grid: GridId, width: u32, height: u32) {
        let Some(new_w) = usize::try_from(width).ok() else {
            return;
        };
        let Some(new_h) = usize::try_from(height).ok() else {
            return;
        };
        let Some(total) = new_w.checked_mul(new_h) else {
            return;
        };
        // Boş alanlı dev grid (ör. 4 milyar x 0) da çizimde satır/sütun döngüsünü kilitler.
        if total > MAX_GRID_CELLS || new_w > MAX_GRID_CELLS || new_h > MAX_GRID_CELLS {
            return;
        }

        let mut new_cells = vec![blank_cell(); total];
        let revision = if let Some(old) = self.grids.get(&grid) {
            let old_w = old.width as usize;
            let copy_w = old_w.min(new_w);
            let copy_h = (old.height as usize).min(new_h);
            for r in 0..copy_h {
                let src = r * old_w;
                let dst = r * new_w;
                new_cells[dst..dst + copy_w].clone_from_slice(&old.cells[src..src + copy_w]);
            }
            old.revision.wrapping_add(1)
        } else {
            1
        };

        self.grids.insert(
            grid,
            Grid {
                width,
                height,
                cells: new_cells,
                revision,
            },
        );
        if grid == ROOT_GRID {
            self.placements
                .entry(ROOT_GRID)
                .and_modify(|p| {
                    p.row = 0;
                    p.col = 0;
                    p.z = 0;
                    p.order = 0;
                    p.floating = false;
                    p.visible = true;
                })
                .or_insert_with(|| root_placement(None));
        }
    }

    fn write_line(&mut self, grid: GridId, row: u32, col: u32, cells: &[crate::ui::Cell]) {
        let Some(g) = self.grids.get_mut(&grid) else {
            return;
        };
        if row >= g.height || col >= g.width {
            return;
        }
        let width = g.width as usize;
        let row_start = (row as usize) * width;
        let mut c = col as usize;
        let mut changed = false;

        for cell in cells {
            if c >= width {
                break;
            }
            for _ in 0..cell.repeat {
                if c >= width {
                    break;
                }
                g.cells[row_start + c] = GridCell {
                    text: cell.text.clone(),
                    hl: cell.hl,
                };
                c += 1;
                changed = true;
            }
        }
        if changed {
            g.revision = g.revision.wrapping_add(1);
        }
    }

    fn scroll_grid(
        &mut self,
        grid: GridId,
        top: u32,
        bottom: u32,
        left: u32,
        right: u32,
        rows: i32,
    ) {
        let Some(g) = self.grids.get_mut(&grid) else {
            return;
        };
        if top >= bottom || left >= right || bottom > g.height || right > g.width || rows == 0 {
            return;
        }
        let w = g.width as usize;
        let t = top as usize;
        let b = bottom as usize;
        let l = left as usize;
        let r = right as usize;
        let region_h = b - t;
        let shift = rows.unsigned_abs() as usize;

        if shift >= region_h {
            clear_region(&mut g.cells, w, t, b, l, r);
        } else if rows > 0 {
            // Yukarı kaydır: içerik daha küçük satır indekslerine taşınır, alt satırlar temizlenir.
            for dst_row in t..(b - shift) {
                let src_row = dst_row + shift;
                for c in l..r {
                    g.cells.swap(dst_row * w + c, src_row * w + c);
                }
            }
            clear_region(&mut g.cells, w, b - shift, b, l, r);
        } else {
            // Aşağı kaydır: içerik daha büyük satır indekslerine taşınır, üst satırlar temizlenir.
            for dst_row in ((t + shift)..b).rev() {
                let src_row = dst_row - shift;
                for c in l..r {
                    g.cells.swap(dst_row * w + c, src_row * w + c);
                }
            }
            clear_region(&mut g.cells, w, t, t + shift, l, r);
        }
        g.revision = g.revision.wrapping_add(1);
    }
}

fn clear_region(
    cells: &mut [GridCell],
    width: usize,
    top: usize,
    bottom: usize,
    left: usize,
    right: usize,
) {
    for row in top..bottom {
        let row_start = row * width;
        for col in left..right {
            cells[row_start + col] = blank_cell();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Cell, CursorShape, HlAttr, ModeInfo};

    fn cell(text: &str, hl: u64, repeat: u32) -> Cell {
        Cell {
            text: text.to_owned(),
            hl,
            repeat,
        }
    }

    fn row_text(grids: &Grids, id: GridId, row: u32) -> String {
        let g = &grids.grids[&id];
        let start = (row * g.width) as usize;
        let end = start + g.width as usize;
        g.cells[start..end]
            .iter()
            .map(|c| c.text.as_str())
            .collect()
    }

    #[test]
    fn resize_preserves_overlap_and_bumps_revision() {
        let mut grids = Grids::default();
        let g1 = GridId(1);
        grids.apply(&UiOp::GridResize {
            grid: g1,
            width: 4,
            height: 2,
        });
        assert_eq!(grids.grids[&g1].revision, 1);
        assert_eq!(grids.placements[&g1].z, 0);
        assert_eq!(grids.placements[&g1].row, 0);
        assert_eq!(grids.placements[&g1].col, 0);

        grids.apply(&UiOp::GridLine {
            grid: g1,
            row: 0,
            col: 0,
            cells: vec![cell("a", 1, 1), cell("b", 1, 2), cell("c", 2, 1)],
        });
        grids.apply(&UiOp::GridLine {
            grid: g1,
            row: 1,
            col: 1,
            cells: vec![cell("x", 3, 2)],
        });
        assert_eq!(row_text(&grids, g1, 0), "abbc");
        assert_eq!(row_text(&grids, g1, 1), " xx ");
        assert_eq!(grids.grids[&g1].revision, 3);

        grids.apply(&UiOp::GridResize {
            grid: g1,
            width: 6,
            height: 3,
        });
        assert_eq!(row_text(&grids, g1, 0), "abbc  ");
        assert_eq!(row_text(&grids, g1, 1), " xx   ");
        assert_eq!(row_text(&grids, g1, 2), "      ");
        assert_eq!(grids.grids[&g1].revision, 4);

        grids.apply(&UiOp::GridResize {
            grid: g1,
            width: 2,
            height: 1,
        });
        assert_eq!(row_text(&grids, g1, 0), "ab");
        assert_eq!(grids.grids[&g1].revision, 5);

        // Aşırı büyük boyut isteği panik veya OOM üretmeden yok sayılır.
        grids.apply(&UiOp::GridResize {
            grid: g1,
            width: u32::MAX,
            height: u32::MAX,
        });
        assert_eq!(grids.grids[&g1].width, 2);
        assert_eq!(grids.grids[&g1].height, 1);
        // Alanı sıfır olan dev boyut da reddedilir: çizim satır döngüsünde kilitlenirdi.
        for (width, height) in [(u32::MAX, 0), (0, u32::MAX)] {
            grids.apply(&UiOp::GridResize {
                grid: g1,
                width,
                height,
            });
            assert_eq!((grids.grids[&g1].width, grids.grids[&g1].height), (2, 1));
        }
    }

    #[test]
    fn line_repeat_and_out_of_bounds_are_safe() {
        let mut grids = Grids::default();
        let g = GridId(2);
        grids.apply(&UiOp::GridResize {
            grid: g,
            width: 5,
            height: 2,
        });
        let rev = grids.grids[&g].revision;

        // Sınır dışı satır ve sütunlar ile bilinmeyen grid yok sayılır.
        grids.apply(&UiOp::GridLine {
            grid: GridId(99),
            row: 0,
            col: 0,
            cells: vec![cell("z", 0, 1)],
        });
        grids.apply(&UiOp::GridLine {
            grid: g,
            row: 2,
            col: 0,
            cells: vec![cell("z", 0, 1)],
        });
        grids.apply(&UiOp::GridLine {
            grid: g,
            row: 0,
            col: 5,
            cells: vec![cell("z", 0, 1)],
        });
        assert_eq!(grids.grids[&g].revision, rev);

        // Satır taşması sessizce kırpılır; dev repeat paniklemez.
        grids.apply(&UiOp::GridLine {
            grid: g,
            row: 0,
            col: 3,
            cells: vec![cell("k", 7, u32::MAX)],
        });
        assert_eq!(row_text(&grids, g, 0), "   kk");
        assert_eq!(grids.grids[&g].cells[4].hl, 7);
        assert_eq!(grids.grids[&g].revision, rev + 1);
    }

    #[test]
    fn scroll_up_down_region_and_overflow() {
        let mut grids = Grids::default();
        let g = GridId(2);
        grids.apply(&UiOp::GridResize {
            grid: g,
            width: 4,
            height: 4,
        });
        for (r, ch) in ["0000", "1111", "2222", "3333"].into_iter().enumerate() {
            grids.apply(&UiOp::GridLine {
                grid: g,
                row: r as u32,
                col: 0,
                cells: ch
                    .chars()
                    .map(|c| cell(&c.to_string(), r as u64, 1))
                    .collect(),
            });
        }

        // Orta sütunları (1..3), satırlar 0..3 yukarı kaydır.
        grids.apply(&UiOp::GridScroll {
            grid: g,
            top: 0,
            bottom: 3,
            left: 1,
            right: 3,
            rows: 1,
        });
        assert_eq!(row_text(&grids, g, 0), "0110");
        assert_eq!(row_text(&grids, g, 1), "1221");
        assert_eq!(row_text(&grids, g, 2), "2  2");
        assert_eq!(row_text(&grids, g, 3), "3333");

        // Aşağı kaydır.
        grids.apply(&UiOp::GridScroll {
            grid: g,
            top: 0,
            bottom: 3,
            left: 1,
            right: 3,
            rows: -1,
        });
        assert_eq!(row_text(&grids, g, 0), "0  0");
        assert_eq!(row_text(&grids, g, 1), "1111");
        assert_eq!(row_text(&grids, g, 2), "2222");
        assert_eq!(row_text(&grids, g, 3), "3333");

        // i32::MIN taşma yapmaz ve bölgeyi temizler.
        grids.apply(&UiOp::GridScroll {
            grid: g,
            top: 1,
            bottom: 3,
            left: 0,
            right: 4,
            rows: i32::MIN,
        });
        assert_eq!(row_text(&grids, g, 1), "    ");
        assert_eq!(row_text(&grids, g, 2), "    ");
        assert_eq!(row_text(&grids, g, 3), "3333");

        // Sınır dışı scroll yok sayılır.
        let rev = grids.grids[&g].revision;
        grids.apply(&UiOp::GridScroll {
            grid: g,
            top: 0,
            bottom: 5,
            left: 0,
            right: 4,
            rows: 1,
        });
        assert_eq!(grids.grids[&g].revision, rev);
    }

    #[test]
    fn clear_and_destroy() {
        let mut grids = Grids::default();
        let g = GridId(2);
        grids.apply(&UiOp::GridResize {
            grid: g,
            width: 3,
            height: 1,
        });
        grids.apply(&UiOp::WinPos {
            grid: g,
            win: WinId(10),
            row: 1,
            col: 2,
            width: 3,
            height: 1,
        });
        grids.apply(&UiOp::GridLine {
            grid: g,
            row: 0,
            col: 0,
            cells: vec![cell("a", 5, 3)],
        });
        grids.apply(&UiOp::CursorGoto {
            grid: g,
            row: 0,
            col: 1,
        });

        grids.apply(&UiOp::GridClear(g));
        assert_eq!(row_text(&grids, g, 0), "   ");
        assert_eq!(grids.grids[&g].cells[0].hl, 0);

        grids.apply(&UiOp::GridDestroy(g));
        assert!(!grids.grids.contains_key(&g));
        assert!(!grids.placements.contains_key(&g));
        assert_eq!(grids.cursor.grid, None);
    }

    #[test]
    fn placement_layers_hide_show_close_and_root_invariant() {
        let mut grids = Grids::default();
        let root = GridId(1);
        grids.apply(&UiOp::GridResize {
            grid: root,
            width: 80,
            height: 24,
        });
        grids.apply(&UiOp::WinFloatPos {
            grid: root,
            win: WinId(1),
            row: 5,
            col: 5,
            z: 99,
            order: 7,
            mouse: false,
        });
        grids.apply(&UiOp::WinHide(root));
        let p_root = grids.placements[&root];
        assert_eq!(
            (p_root.row, p_root.col, p_root.z, p_root.order),
            (0, 0, 0, 0)
        );
        assert!(!p_root.floating);
        assert!(p_root.visible);

        let win_grid = GridId(2);
        grids.apply(&UiOp::WinPos {
            grid: win_grid,
            win: WinId(2),
            row: 1,
            col: 2,
            width: 40,
            height: 10,
        });
        assert_eq!(grids.placements[&win_grid].z, 1);
        assert!(grids.placements[&win_grid].visible);

        grids.apply(&UiOp::WinHide(win_grid));
        assert!(!grids.placements[&win_grid].visible);

        grids.apply(&UiOp::WinPos {
            grid: win_grid,
            win: WinId(2),
            row: 1,
            col: 2,
            width: 40,
            height: 10,
        });
        assert!(grids.placements[&win_grid].visible);

        grids.apply(&UiOp::WinHide(win_grid));
        grids.apply(&UiOp::WinFloatPos {
            grid: win_grid,
            win: WinId(2),
            row: 3,
            col: 4,
            z: 50,
            order: 2,
            mouse: false,
        });
        let pf = grids.placements[&win_grid];
        assert!(pf.visible && pf.floating && !pf.mouse);
        assert_eq!((pf.z, pf.order), (60, 2));

        let msg_grid = GridId(3);
        grids.apply(&UiOp::MsgSetPos {
            grid: msg_grid,
            row: 20,
            z: 200,
            order: 5,
        });
        let pm = grids.placements[&msg_grid];
        assert_eq!((pm.row, pm.col, pm.z, pm.order), (20, 0, 210, 5));

        grids.apply(&UiOp::WinClose(win_grid));
        assert!(!grids.placements.contains_key(&win_grid));
    }

    #[test]
    fn resolve_highlight_defaults_and_reverse() {
        let mut grids = Grids::default();
        grids.apply(&UiOp::DefaultColors {
            fg: 0xeeeeee,
            bg: 0x111111,
            sp: 0xff0000,
        });
        grids.apply(&UiOp::HlAttr {
            id: 1,
            attr: HlAttr {
                fg: Some(0x00ff00),
                reverse: true,
                bold: true,
                ..Default::default()
            },
        });
        assert_eq!(
            grids.resolve(0),
            ResolvedHl {
                fg: 0xeeeeee,
                bg: 0x111111,
                sp: 0xff0000,
                ..Default::default()
            }
        );
        assert_eq!(
            grids.resolve(1),
            ResolvedHl {
                fg: 0x111111,
                bg: 0x00ff00,
                sp: 0xff0000,
                bold: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn mode_cursor_busy_and_title() {
        let mut grids = Grids::default();
        grids.apply(&UiOp::GridResize {
            grid: GridId(2),
            width: 10,
            height: 5,
        });
        grids.apply(&UiOp::CursorGoto {
            grid: GridId(2),
            row: 4,
            col: 9,
        });
        assert_eq!(
            (grids.cursor.grid, grids.cursor.row, grids.cursor.col),
            (Some(GridId(2)), 4, 9)
        );
        // Sınır dışı imleç yok sayılır.
        grids.apply(&UiOp::CursorGoto {
            grid: GridId(2),
            row: 5,
            col: 0,
        });
        assert_eq!((grids.cursor.row, grids.cursor.col), (4, 9));

        let insert = ModeInfo {
            shape: CursorShape::Vertical,
            percentage: 25,
            attr_id: 3,
        };
        grids.apply(&UiOp::ModeInfo(vec![ModeInfo::default(), insert]));
        grids.apply(&UiOp::ModeChange {
            name: "insert".to_owned(),
            index: 1,
        });
        assert_eq!(grids.cursor.mode, insert);
        grids.apply(&UiOp::ModeChange {
            name: "bad".to_owned(),
            index: 99,
        });
        assert_eq!(grids.cursor.mode, insert);

        grids.apply(&UiOp::BusyStart);
        assert!(grids.cursor.busy);
        grids.apply(&UiOp::BusyStop);
        assert!(!grids.cursor.busy);

        grids.apply(&UiOp::SetTitle("nvgui".to_owned()));
        assert_eq!(grids.title, "nvgui");
    }
}
