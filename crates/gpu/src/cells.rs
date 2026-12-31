//! Grid önbelleği (`Grid.revision`), hücre arka planları, dekorasyonlar ve imleç çizimi.

use std::collections::HashMap;

use nvgui_core::embed::is_placeholder;
use nvgui_core::geometry::{Point, Size};
use nvgui_core::grid::{DefaultColors, Grid, Grids};
use nvgui_core::id::GridId;
use nvgui_core::ui::{CursorShape, HlAttr};

use crate::atlas::GlyphAtlas;
use crate::boxdraw::emit_box_or_block;
use crate::quad::{GlyphInstance, RectInstance};
use crate::text::{GlyphClip, TextEngine};

pub(crate) struct CachedGrid {
    revision: u64,
    atlas_evict_gen: u64,
    font_version: u64,
    cell_size: Size,
    width: u32,
    height: u32,
    default_colors: DefaultColors,
    used_hls: Vec<(u64, HlAttr)>,
    pub(crate) bg_rects: Vec<RectInstance>,
    pub(crate) box_rects: Vec<RectInstance>,
    pub(crate) mask_glyphs: Vec<GlyphInstance>,
    pub(crate) color_glyphs: Vec<GlyphInstance>,
    pub(crate) deco_rects: Vec<RectInstance>,
}

#[derive(Default)]
pub(crate) struct GridCache {
    grids: HashMap<GridId, CachedGrid>,
}

impl GridCache {
    pub(crate) fn clear(&mut self) {
        self.grids.clear();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn get_or_build(
        &mut self,
        grid_id: GridId,
        grid: &Grid,
        grids: &Grids,
        text: &mut TextEngine,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        glyph_sampler: &wgpu::Sampler,
        atlas: &mut GlyphAtlas,
    ) -> &CachedGrid {
        let cell_size = text.cell_size();
        let font_version = text.font_version();
        let evict_gen = atlas.evict_gen();

        let is_fresh = self.grids.get(&grid_id).is_some_and(|c| {
            c.revision == grid.revision
                && c.atlas_evict_gen == evict_gen
                && c.font_version == font_version
                && c.cell_size == cell_size
                && c.width == grid.width
                && c.height == grid.height
                && c.default_colors == grids.colors
                && c.used_hls.iter().all(|(id, attr)| {
                    grids.highlights.get(id).copied().unwrap_or_default() == *attr
                })
        });

        if is_fresh {
            return self.grids.get(&grid_id).expect("checked fresh");
        }

        let built = build_grid(
            grid,
            grids,
            text,
            device,
            queue,
            tex_bgl,
            glyph_sampler,
            atlas,
        );
        self.grids.insert(grid_id, built);
        self.grids.get(&grid_id).expect("inserted above")
    }
}

#[allow(clippy::too_many_arguments)]
fn build_grid(
    grid: &Grid,
    grids: &Grids,
    text: &mut TextEngine,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex_bgl: &wgpu::BindGroupLayout,
    glyph_sampler: &wgpu::Sampler,
    atlas: &mut GlyphAtlas,
) -> CachedGrid {
    let cell_size = text.cell_size();
    let cell_w = cell_size.width as f32;
    let cell_h = cell_size.height as f32;
    let baseline = text.baseline();
    let thickness = (text.font_px() / 14.0).round().max(1.0);
    let under_y = (baseline + (cell_h - baseline) * 0.45)
        .round()
        .clamp(0.0, (cell_h - thickness).max(0.0));
    let strike_y = (cell_h * 0.52)
        .round()
        .clamp(0.0, (cell_h - thickness).max(0.0));
    let curl_h = (cell_h - baseline).clamp(3.0, 6.0);
    let curl_y = (cell_h - curl_h).max(0.0);

    let grid_w = grid.width as f32 * cell_w;
    let grid_h = grid.height as f32 * cell_h;

    let mut bg_rects = Vec::new();
    let mut box_rects = Vec::new();
    let mut mask_glyphs = Vec::new();
    let mut color_glyphs = Vec::new();
    let mut deco_rects = Vec::new();
    let mut seen_hls: HashMap<u64, HlAttr> = HashMap::new();

    // Komşu hücreler çoğunlukla aynı vurguda; hücre başına karma hesabı yapılmasın.
    let mut last_hl: Option<(u64, HlAttr)> = None;

    for row in 0..grid.height {
        let Some(row_start) = (row as usize).checked_mul(grid.width as usize) else {
            break;
        };
        let cy = row as f32 * cell_h;

        // Aynı arka plan rengine sahip ardışık hücreleri tek dikdörtgende birleştir.
        let mut run_col: u32 = 0;
        let mut run_bg: Option<u32> = None;

        for col in 0..grid.width {
            let Some(idx) = row_start.checked_add(col as usize) else {
                break;
            };
            let Some(cell) = grid.cells.get(idx) else {
                break;
            };
            let attr = match last_hl {
                Some((id, attr)) if id == cell.hl => attr,
                _ => *seen_hls
                    .entry(cell.hl)
                    .or_insert_with(|| grids.highlights.get(&cell.hl).copied().unwrap_or_default()),
            };
            last_hl = Some((cell.hl, attr));
            let (fg, bg, sp) = resolve_hl(&attr, &grids.colors);

            match run_bg {
                Some(prev) if prev == bg => {}
                Some(prev) => {
                    let span = col - run_col;
                    bg_rects.push(RectInstance::solid(
                        run_col as f32 * cell_w,
                        cy,
                        span as f32 * cell_w,
                        cell_h,
                        rgb_to_rgba(prev),
                    ));
                    run_col = col;
                    run_bg = Some(bg);
                }
                None => {
                    run_col = col;
                    run_bg = Some(bg);
                }
            }

            let cell_span = cell_span_at(grid, row_start, col);
            let cx = col as f32 * cell_w;
            let slot_w = cell_span as f32 * cell_w;

            if !cell.text.is_empty() && cell.text != " " && !is_placeholder(&cell.text) {
                let fg_rgba = rgb_to_rgba(fg);
                let mut drew_box = false;
                let mut chars = cell.text.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    drew_box =
                        emit_box_or_block(ch, cx, cy, slot_w, cell_h, fg_rgba, &mut box_rects);
                }
                if !drew_box {
                    text.emit_cluster(
                        &cell.text,
                        attr.bold,
                        attr.italic,
                        cx,
                        cy,
                        cell_span,
                        // Taşma en çok bir hücredir ve grid'in dışına, komşu bölmeye geçmez.
                        GlyphClip {
                            x0: -cx.min(cell_w),
                            y0: -cy.min(cell_h),
                            x1: (grid_w - cx).min(slot_w + cell_w),
                            y1: (grid_h - cy).min(cell_h * 2.0),
                        },
                        fg_rgba,
                        device,
                        queue,
                        tex_bgl,
                        glyph_sampler,
                        atlas,
                        &mut mask_glyphs,
                        &mut color_glyphs,
                    );
                }
            }

            if attr.underline {
                deco_rects.push(RectInstance::solid(
                    cx,
                    cy + under_y,
                    cell_w,
                    thickness,
                    rgb_to_rgba(sp),
                ));
            }
            if attr.undercurl {
                deco_rects.push(RectInstance::undercurl(
                    cx,
                    cy + curl_y,
                    cell_w,
                    curl_h,
                    rgb_to_rgba(sp),
                    thickness,
                    0.0,
                    cell_w.max(4.0),
                ));
            }
            if attr.strikethrough {
                deco_rects.push(RectInstance::solid(
                    cx,
                    cy + strike_y,
                    cell_w,
                    thickness,
                    rgb_to_rgba(fg),
                ));
            }
        }

        if let Some(prev) = run_bg {
            let span = grid.width.saturating_sub(run_col);
            if span > 0 {
                bg_rects.push(RectInstance::solid(
                    run_col as f32 * cell_w,
                    cy,
                    span as f32 * cell_w,
                    cell_h,
                    rgb_to_rgba(prev),
                ));
            }
        }
    }

    CachedGrid {
        revision: grid.revision,
        atlas_evict_gen: atlas.evict_gen(),
        font_version: text.font_version(),
        cell_size,
        width: grid.width,
        height: grid.height,
        default_colors: grids.colors,
        used_hls: seen_hls.into_iter().collect(),
        bg_rects,
        box_rects,
        mask_glyphs,
        color_glyphs,
        deco_rects,
    }
}

/// İmleci (`Grids.cursor` + `ModeInfo`) ekran koordinatlarında çizer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_cursor(
    grid_id: GridId,
    origin: Point,
    grids: &Grids,
    text: &mut TextEngine,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex_bgl: &wgpu::BindGroupLayout,
    glyph_sampler: &wgpu::Sampler,
    atlas: &mut GlyphAtlas,
    rects_out: &mut Vec<RectInstance>,
    mask_out: &mut Vec<GlyphInstance>,
    color_out: &mut Vec<GlyphInstance>,
) {
    let cursor = grids.cursor;
    if cursor.busy || cursor.grid != Some(grid_id) {
        return;
    }
    let Some(grid) = grids.grids.get(&grid_id) else {
        return;
    };
    if cursor.row >= grid.height || cursor.col >= grid.width {
        return;
    }
    let Some(row_start) = (cursor.row as usize).checked_mul(grid.width as usize) else {
        return;
    };
    let Some(idx) = row_start.checked_add(cursor.col as usize) else {
        return;
    };
    let Some(cell) = grid.cells.get(idx) else {
        return;
    };

    let cell_size = text.cell_size();
    let cell_w = cell_size.width as f32;
    let cell_h = cell_size.height as f32;
    let span = cell_span_at(grid, row_start, cursor.col);
    let slot_w = span as f32 * cell_w;
    let cx = origin.x + cursor.col as f32 * cell_w;
    let cy = origin.y + cursor.row as f32 * cell_h;

    let cell_attr = grids.highlights.get(&cell.hl).copied().unwrap_or_default();
    let (cell_fg, cell_bg, _) = resolve_hl(&cell_attr, &grids.colors);

    let mode = cursor.mode;
    let (mut cursor_fg, mut cursor_bg) = if mode.attr_id != 0 {
        if let Some(ma) = grids.highlights.get(&mode.attr_id) {
            if ma.fg.is_none() && ma.bg.is_none() && !ma.reverse {
                (cell_bg, cell_fg)
            } else {
                let mut fg = ma.fg.unwrap_or(cell_fg);
                let mut bg = ma.bg.unwrap_or(cell_bg);
                if ma.reverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                (fg, bg)
            }
        } else {
            (cell_bg, cell_fg)
        }
    } else {
        (cell_bg, cell_fg)
    };

    if cursor_bg == cursor_fg {
        if grids.colors.fg != grids.colors.bg {
            cursor_bg = grids.colors.fg;
            cursor_fg = grids.colors.bg;
        } else {
            cursor_bg = (!cell_bg) & 0x00FF_FFFF;
            cursor_fg = cell_bg;
        }
    }

    match mode.shape {
        CursorShape::Block => {
            rects_out.push(RectInstance::solid(
                cx,
                cy,
                slot_w,
                cell_h,
                rgb_to_rgba(cursor_bg),
            ));
            if !cell.text.is_empty() && cell.text != " " && !is_placeholder(&cell.text) {
                let fg_rgba = rgb_to_rgba(cursor_fg);
                let mut drew_box = false;
                let mut chars = cell.text.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    drew_box = emit_box_or_block(ch, cx, cy, slot_w, cell_h, fg_rgba, rects_out);
                }
                if !drew_box {
                    text.emit_cluster(
                        &cell.text,
                        cell_attr.bold,
                        cell_attr.italic,
                        cx,
                        cy,
                        span,
                        // Hücre dışındaki kısmı grid kendi rengiyle zaten çizdi.
                        GlyphClip {
                            x0: 0.0,
                            y0: 0.0,
                            x1: slot_w,
                            y1: cell_h,
                        },
                        fg_rgba,
                        device,
                        queue,
                        tex_bgl,
                        glyph_sampler,
                        atlas,
                        mask_out,
                        color_out,
                    );
                }
            }
            // İmleç, komşu harflerin bu hücreye taşan kısmını örttü; onları da üstüne çiz.
            let left = cursor.col.checked_sub(1).map(|col| {
                let wide = row_start
                    .checked_add(col as usize)
                    .and_then(|i| grid.cells.get(i))
                    .is_some_and(|c| c.text.is_empty());
                if wide { col.saturating_sub(1) } else { col }
            });
            for col in left.into_iter().chain([cursor.col + span]) {
                let Some(near) = row_start
                    .checked_add(col as usize)
                    .filter(|_| col < grid.width)
                    .and_then(|i| grid.cells.get(i))
                else {
                    continue;
                };
                let mut chars = near.text.chars();
                let is_box = matches!((chars.next(), chars.next()), (Some(ch), None)
                    if emit_box_or_block(ch, 0.0, 0.0, cell_w, cell_h, [0.0; 4], &mut Vec::new()));
                if near.text.is_empty() || near.text == " " || is_box || is_placeholder(&near.text)
                {
                    continue;
                }
                let attr = grids.highlights.get(&near.hl).copied().unwrap_or_default();
                let offset = (cursor.col as f32 - col as f32) * cell_w;
                text.emit_cluster(
                    &near.text,
                    attr.bold,
                    attr.italic,
                    cx - offset,
                    cy,
                    cell_span_at(grid, row_start, col),
                    GlyphClip {
                        x0: offset,
                        y0: 0.0,
                        x1: offset + slot_w,
                        y1: cell_h,
                    },
                    rgb_to_rgba(cursor_fg),
                    device,
                    queue,
                    tex_bgl,
                    glyph_sampler,
                    atlas,
                    mask_out,
                    color_out,
                );
            }
        }
        CursorShape::Horizontal => {
            let pct = if mode.percentage == 0 {
                100
            } else {
                mode.percentage.min(100)
            };
            let h = ((cell_h * pct as f32 / 100.0).round()).clamp(1.0, cell_h);
            rects_out.push(RectInstance::solid(
                cx,
                cy + cell_h - h,
                slot_w,
                h,
                rgb_to_rgba(cursor_bg),
            ));
        }
        CursorShape::Vertical => {
            let pct = if mode.percentage == 0 {
                100
            } else {
                mode.percentage.min(100)
            };
            let w = ((cell_w * pct as f32 / 100.0).round()).clamp(1.0, cell_w);
            rects_out.push(RectInstance::solid(
                cx,
                cy,
                w,
                cell_h,
                rgb_to_rgba(cursor_bg),
            ));
        }
    }
}

fn cell_span_at(grid: &Grid, row_start: usize, col: u32) -> u32 {
    if col + 1 >= grid.width {
        return 1;
    }
    let Some(cur) = row_start
        .checked_add(col as usize)
        .and_then(|i| grid.cells.get(i))
    else {
        return 1;
    };
    let Some(next) = row_start
        .checked_add(col as usize + 1)
        .and_then(|i| grid.cells.get(i))
    else {
        return 1;
    };
    if !cur.text.is_empty() && next.text.is_empty() {
        2
    } else {
        1
    }
}

fn resolve_hl(attr: &HlAttr, defaults: &DefaultColors) -> (u32, u32, u32) {
    let mut fg = attr.fg.unwrap_or(defaults.fg);
    let mut bg = attr.bg.unwrap_or(defaults.bg);
    if attr.reverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    let sp = attr.sp.unwrap_or(fg);
    (fg, bg, sp)
}

pub(crate) fn rgb_to_rgba(rgb: u32) -> [f32; 4] {
    [
        ((rgb >> 16) & 0xFF) as f32 / 255.0,
        ((rgb >> 8) & 0xFF) as f32 / 255.0,
        (rgb & 0xFF) as f32 / 255.0,
        1.0,
    ]
}
