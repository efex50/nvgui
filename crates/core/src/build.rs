//! Grid'ler, surface tablosu ve yüzey yerleşimlerinden tek sıralı `Scene` üretimi.

use crate::apply::rgb_to_rgba;
use crate::geometry::{Point, Rect, Size, SurfaceTransform};
use crate::grid::Grids;
use crate::id::{ImageKey, PartId, SurfaceId};
use crate::scene::{Draw, RenderNode, Scene};
use crate::surface::{SurfaceKind, SurfaceState};
use crate::table::SurfaceTable;
use crate::viewport::fit_centered;
use std::collections::HashMap;

const PASSTHROUGH_BORDER_RGBA: [f32; 4] = [1.0, 0x88 as f32 / 255.0, 0.0, 1.0];
const PASSTHROUGH_BORDER_WIDTH: f32 = 2.0;

pub struct SceneInput<'a> {
    pub grids: &'a Grids,
    pub table: &'a SurfaceTable,
    pub cell: Size,
    pub output: Size,
    pub parts: &'a HashMap<SurfaceId, Vec<(PartId, Rect)>>,
    pub image_sizes: &'a HashMap<ImageKey, Size>,
    pub passthrough: Option<SurfaceId>,
}

fn image_screen_rect(transform: SurfaceTransform, size: Size) -> Rect {
    let tl = transform.local_to_screen(Point::default());
    let br = transform.local_to_screen(Point {
        x: size.width as f32,
        y: size.height as f32,
    });
    Rect {
        x: tl.x.min(br.x),
        y: tl.y.min(br.y),
        width: (br.x - tl.x).abs(),
        height: (br.y - tl.y).abs(),
    }
}

fn is_non_empty_size(size: Size) -> bool {
    size.width > 0 && size.height > 0
}

fn is_drawable_state(state: &SurfaceState) -> bool {
    !matches!(
        state,
        SurfaceState::Failed(_) | SurfaceState::Disconnected | SurfaceState::Closing
    )
}

/// `(z, order)` sıralı sahne listesi üretir.
pub fn build_scene(input: &SceneInput<'_>) -> Scene {
    let output_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: input.output.width as f32,
        height: input.output.height as f32,
    };
    if output_rect.is_empty() {
        return Scene::default();
    }

    let mut nodes = vec![RenderNode {
        z: i32::MIN,
        order: 0,
        clip: output_rect,
        draw: Draw::Fill {
            rgba: rgb_to_rgba(input.grids.colors.bg),
        },
    }];

    if input.cell.width == 0 || input.cell.height == 0 {
        return Scene { nodes };
    }

    let mut visible: Vec<_> = input
        .grids
        .placements
        .iter()
        .filter_map(|(grid_id, placement)| {
            if !placement.visible {
                return None;
            }
            let grid = input.grids.grids.get(grid_id)?;
            Some((*grid_id, *placement, grid))
        })
        .collect();
    visible.sort_by_key(|(grid_id, placement, _)| (placement.z, placement.order, *grid_id));

    let bg_rgba = rgb_to_rgba(input.grids.colors.bg);
    let mut current_z: Option<i32> = None;
    let mut next_order: u64 = 0;

    for (grid_id, placement, grid) in visible {
        if current_z != Some(placement.z) {
            current_z = Some(placement.z);
            next_order = placement.order;
        } else {
            next_order = next_order.max(placement.order);
        }

        let origin = Point {
            x: placement.col as f32 * input.cell.width as f32,
            y: placement.row as f32 * input.cell.height as f32,
        };
        let win_rect = Rect {
            x: origin.x,
            y: origin.y,
            width: grid.width as f32 * input.cell.width as f32,
            height: grid.height as f32 * input.cell.height as f32,
        };
        let win_clip = win_rect.intersect(&output_rect);
        if win_clip.is_empty() {
            continue;
        }

        nodes.push(RenderNode {
            z: placement.z,
            order: next_order,
            clip: win_clip,
            draw: Draw::Grid {
                grid: grid_id,
                origin,
            },
        });
        next_order = next_order.saturating_add(1);

        // Gömülü içerik winbar ve kenarlığın içinde kalır.
        let content = input
            .grids
            .content_rect(grid_id, input.cell)
            .unwrap_or_default();
        let content_rect = Rect {
            x: origin.x + content.x,
            y: origin.y + content.y,
            ..content
        };
        let content_clip = content_rect.intersect(&output_rect);
        let content_origin = Point {
            x: content_rect.x,
            y: content_rect.y,
        };

        let mut surface_drawn = false;
        let mut drawn_surface_id: Option<SurfaceId> = None;

        if let Some(win) = placement.win
            && let Some(surface_ref) = input.table.surface_for_win(win)
            && let Some(entry) = input.table.entry(surface_ref.id)
            && is_drawable_state(&entry.state)
            && !content_clip.is_empty()
        {
            let root_key = ImageKey {
                owner: surface_ref,
                part: PartId(0),
            };
            if let Some(root_size) = input
                .image_sizes
                .get(&root_key)
                .copied()
                .filter(|s| is_non_empty_size(*s))
            {
                match entry.kind {
                    SurfaceKind::Canvas => {
                        // Proxy metninin görünmemesi için canvas arkasını varsayılan arka planla doldur.
                        nodes.push(RenderNode {
                            z: placement.z,
                            order: next_order,
                            clip: content_clip,
                            draw: Draw::Fill { rgba: bg_rgba },
                        });
                        next_order = next_order.saturating_add(1);

                        let transform = input.table.viewport(win).to_transform(content_origin);
                        let img_clip =
                            content_clip.intersect(&image_screen_rect(transform, root_size));
                        if !img_clip.is_empty() {
                            nodes.push(RenderNode {
                                z: placement.z,
                                order: next_order,
                                clip: img_clip,
                                draw: Draw::Image {
                                    image: root_key,
                                    transform,
                                },
                            });
                            next_order = next_order.saturating_add(1);
                        }
                        surface_drawn = true;
                        drawn_surface_id = Some(surface_ref.id);
                    }
                    SurfaceKind::Wayland => {
                        if let Some(parts) = input.parts.get(&surface_ref.id) {
                            let base_transform =
                                if input.table.sizing_window(surface_ref.id) == Some(win) {
                                    SurfaceTransform {
                                        origin: content_origin,
                                        scale: 1.0,
                                        scroll: Point::default(),
                                    }
                                } else {
                                    fit_centered(root_size, content_rect)
                                };

                            for (part_id, part_rect) in parts {
                                let key = ImageKey {
                                    owner: surface_ref,
                                    part: *part_id,
                                };
                                let Some(part_size) = input
                                    .image_sizes
                                    .get(&key)
                                    .copied()
                                    .filter(|s| is_non_empty_size(*s))
                                else {
                                    continue;
                                };
                                let part_origin = base_transform.local_to_screen(Point {
                                    x: part_rect.x,
                                    y: part_rect.y,
                                });
                                let transform = SurfaceTransform {
                                    origin: part_origin,
                                    scale: base_transform.scale,
                                    scroll: Point::default(),
                                };
                                let img_clip = content_clip
                                    .intersect(&image_screen_rect(transform, part_size));
                                if img_clip.is_empty() {
                                    continue;
                                }
                                nodes.push(RenderNode {
                                    z: placement.z,
                                    order: next_order,
                                    clip: img_clip,
                                    draw: Draw::Image {
                                        image: key,
                                        transform,
                                    },
                                });
                                next_order = next_order.saturating_add(1);
                                surface_drawn = true;
                            }
                            if surface_drawn {
                                drawn_surface_id = Some(surface_ref.id);
                            }
                        }
                    }
                }
            }
        }

        if input.passthrough.is_none() && input.grids.cursor.grid == Some(grid_id) && !surface_drawn
        {
            nodes.push(RenderNode {
                z: placement.z,
                order: next_order,
                clip: win_clip,
                draw: Draw::Cursor { grid: grid_id },
            });
            next_order = next_order.saturating_add(1);
        }

        if surface_drawn && drawn_surface_id.is_some() && input.passthrough == drawn_surface_id {
            nodes.push(RenderNode {
                z: placement.z,
                order: next_order,
                clip: content_clip,
                draw: Draw::Border {
                    rgba: PASSTHROUGH_BORDER_RGBA,
                    width: PASSTHROUGH_BORDER_WIDTH,
                },
            });
            next_order = next_order.saturating_add(1);
        }
    }

    nodes.sort_by_key(|node| (node.z, node.order));
    Scene { nodes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::{BufId, GridId, WinId};
    use crate::ui::UiOp;
    use crate::viewport::ViewportState;

    fn setup_split_grid(
        grids: &mut Grids,
        gid: GridId,
        win: WinId,
        row: u32,
        col: u32,
        w: u32,
        h: u32,
    ) {
        grids.apply(&UiOp::GridResize {
            grid: gid,
            width: w,
            height: h,
        });
        grids.apply(&UiOp::WinPos {
            grid: gid,
            win,
            row,
            col,
            width: w,
            height: h,
        });
    }

    #[test]
    fn canvas_without_frame_shows_proxy_and_cursor_with_frame_hides_both() {
        let mut grids = Grids::default();
        grids.apply(&UiOp::DefaultColors {
            fg: 0xffffff,
            bg: 0x102030,
            sp: 0xff0000,
        });
        setup_split_grid(&mut grids, GridId(2), WinId(1), 0, 0, 20, 10);
        grids.apply(&UiOp::CursorGoto {
            grid: GridId(2),
            row: 1,
            col: 1,
        });

        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Canvas, BufId(1));
        table.set_win_buf(WinId(1), BufId(1));
        table.transition(surf, SurfaceState::Ready).expect("ready");

        let parts = HashMap::new();
        let mut image_sizes = HashMap::new();
        let cell = Size {
            width: 10,
            height: 20,
        };
        let output = Size {
            width: 400,
            height: 300,
        };

        // Kare yokken yalnızca arka plan, grid ve imleç çizilir.
        let s_empty = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell,
            output,
            parts: &parts,
            image_sizes: &image_sizes,
            passthrough: None,
        });
        assert!(matches!(s_empty.nodes[0].draw, Draw::Fill { .. }));
        assert!(
            s_empty
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Cursor { grid: GridId(2) }))
        );
        assert!(
            !s_empty
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Image { .. }))
        );

        // Kare gelince: grid, hemen üstünde bg fill ve PartId(0) image; imleç yok.
        let key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        image_sizes.insert(
            key,
            Size {
                width: 200,
                height: 200,
            },
        );
        let s_ready = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell,
            output,
            parts: &parts,
            image_sizes: &image_sizes,
            passthrough: None,
        });
        assert!(
            s_ready
                .nodes
                .windows(2)
                .all(|w| (w[0].z, w[0].order) <= (w[1].z, w[1].order))
        );
        assert!(
            !s_ready
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Cursor { .. }))
        );
        assert_eq!(s_ready.nodes.len(), 4);
        assert!(matches!(
            s_ready.nodes[1].draw,
            Draw::Grid {
                grid: GridId(2),
                ..
            }
        ));
        assert!(matches!(
            s_ready.nodes[2].draw,
            Draw::Fill { rgba } if rgba == rgb_to_rgba(0x102030)
        ));
        assert!(matches!(
            s_ready.nodes[3].draw,
            Draw::Image { image, .. } if image == key
        ));
        assert_eq!(s_ready.nodes[1].z, s_ready.nodes[2].z);
        assert_eq!(s_ready.nodes[2].z, s_ready.nodes[3].z);
        assert!(s_ready.nodes[1].order < s_ready.nodes[2].order);
        assert!(s_ready.nodes[2].order < s_ready.nodes[3].order);
    }

    #[test]
    fn two_windows_canvas_independent_viewports_and_float_above() {
        let mut grids = Grids::default();
        setup_split_grid(&mut grids, GridId(2), WinId(1), 0, 0, 20, 10);
        setup_split_grid(&mut grids, GridId(3), WinId(2), 0, 20, 20, 10);
        grids.apply(&UiOp::GridResize {
            grid: GridId(4),
            width: 10,
            height: 5,
        });
        grids.apply(&UiOp::WinFloatPos {
            grid: GridId(4),
            win: WinId(3),
            row: 2,
            col: 15,
            z: 50,
            order: 1,
            mouse: true,
        });

        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Canvas, BufId(7));
        table.transition(surf, SurfaceState::Ready).expect("ready");
        table.set_win_buf(WinId(1), BufId(7));
        table.set_win_buf(WinId(2), BufId(7));
        table.set_viewport(WinId(1), ViewportState::new(Point { x: 10.0, y: 0.0 }, 1.0));
        table.set_viewport(WinId(2), ViewportState::new(Point { x: 0.0, y: 20.0 }, 2.0));

        let key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        let mut image_sizes = HashMap::new();
        image_sizes.insert(
            key,
            Size {
                width: 400,
                height: 400,
            },
        );
        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell: Size {
                width: 10,
                height: 20,
            },
            output: Size {
                width: 400,
                height: 200,
            },
            parts: &HashMap::new(),
            image_sizes: &image_sizes,
            passthrough: None,
        });

        // Grid 3'ün Grid node'u Grid 2'nin Canvas'ından sonra gelmeli (order çakışması yok).
        let g2_img = scene
            .nodes
            .iter()
            .position(|n| matches!(n.draw, Draw::Image { transform, .. } if transform.scale == 1.0))
            .expect("g2 image");
        let g3_grid = scene
            .nodes
            .iter()
            .position(|n| {
                matches!(
                    n.draw,
                    Draw::Grid {
                        grid: GridId(3),
                        ..
                    }
                )
            })
            .expect("g3 grid");
        let g3_img = scene
            .nodes
            .iter()
            .position(|n| matches!(n.draw, Draw::Image { transform, .. } if transform.scale == 2.0))
            .expect("g3 image");
        let float_idx = scene
            .nodes
            .iter()
            .position(|n| {
                matches!(
                    n.draw,
                    Draw::Grid {
                        grid: GridId(4),
                        ..
                    }
                )
            })
            .expect("float");

        assert!(g2_img < g3_grid);
        assert!(g3_grid < g3_img);
        assert!(g3_img < float_idx);
        assert!(scene.nodes[float_idx].z > scene.nodes[g3_img].z);
    }

    #[test]
    fn wayland_sizing_one_to_one_other_fit_centered_and_passthrough_border() {
        let mut grids = Grids::default();
        setup_split_grid(&mut grids, GridId(2), WinId(1), 0, 0, 20, 10);
        setup_split_grid(&mut grids, GridId(3), WinId(2), 0, 20, 20, 20);
        grids.apply(&UiOp::CursorGoto {
            grid: GridId(2),
            row: 0,
            col: 0,
        });

        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Wayland, BufId(5));
        table.transition(surf, SurfaceState::Ready).expect("ready");
        table.set_win_buf(WinId(1), BufId(5));
        table.set_win_buf(WinId(2), BufId(5));
        table.focus_window(WinId(1));

        let root_key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        let popup_key = ImageKey {
            owner: surf,
            part: PartId(1),
        };
        let mut parts = HashMap::new();
        parts.insert(
            surf.id,
            vec![
                (
                    PartId(0),
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 200.0,
                        height: 200.0,
                    },
                ),
                (
                    PartId(1),
                    Rect {
                        x: 50.0,
                        y: 20.0,
                        width: 100.0,
                        height: 80.0,
                    },
                ),
            ],
        );
        let mut image_sizes = HashMap::new();
        image_sizes.insert(
            root_key,
            Size {
                width: 200,
                height: 100,
            },
        );
        image_sizes.insert(
            popup_key,
            Size {
                width: 100,
                height: 80,
            },
        );

        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell: Size {
                width: 10,
                height: 10,
            },
            output: Size {
                width: 400,
                height: 200,
            },
            parts: &parts,
            image_sizes: &image_sizes,
            passthrough: Some(surf.id),
        });

        let images: Vec<_> = scene
            .nodes
            .iter()
            .filter_map(|n| match n.draw {
                Draw::Image { image, transform } => Some((image, transform, n.clip)),
                _ => None,
            })
            .collect();
        // WinId(1) 1:1 (200x100), WinId(2) 200x200 içinde 200x100 ortalanmış (y=50).
        assert_eq!(images[0].0, root_key);
        assert_eq!(images[0].1.scale, 1.0);
        assert_eq!(images[0].1.origin, Point { x: 0.0, y: 0.0 });
        assert_eq!(images[1].0, popup_key);
        assert_eq!(images[1].1.origin, Point { x: 50.0, y: 20.0 });
        assert_eq!(images[2].0, root_key);
        assert_eq!(images[2].1.origin, Point { x: 200.0, y: 50.0 });
        assert_eq!(images[2].1.scale, 1.0);
        assert_eq!(
            images[2].2,
            Rect {
                x: 200.0,
                y: 50.0,
                width: 200.0,
                height: 100.0,
            }
        );

        // Passthrough'ta imleç yok, 2 px #ff8800 Border var.
        assert!(
            !scene
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Cursor { .. }))
        );
        let borders: Vec<_> = scene
            .nodes
            .iter()
            .filter(|n| matches!(n.draw, Draw::Border { width, rgba } if width == 2.0 && rgba == PASSTHROUGH_BORDER_RGBA))
            .collect();
        assert_eq!(borders.len(), 2);
    }

    #[test]
    fn failed_surface_falls_back_to_proxy_grid() {
        let mut grids = Grids::default();
        setup_split_grid(&mut grids, GridId(2), WinId(1), 0, 0, 20, 10);
        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Canvas, BufId(3));
        table.set_win_buf(WinId(1), BufId(3));
        table
            .transition(surf, SurfaceState::Failed("boom".to_owned()))
            .expect("failed");

        let mut image_sizes = HashMap::new();
        image_sizes.insert(
            ImageKey {
                owner: surf,
                part: PartId(0),
            },
            Size {
                width: 200,
                height: 200,
            },
        );
        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell: Size {
                width: 10,
                height: 20,
            },
            output: Size {
                width: 200,
                height: 200,
            },
            parts: &HashMap::new(),
            image_sizes: &image_sizes,
            passthrough: None,
        });
        assert!(
            !scene
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Image { .. }))
        );
    }

    #[test]
    fn embedded_content_stays_inside_winbar_and_border() {
        let mut grids = Grids::default();
        grids.apply(&UiOp::GridResize {
            grid: GridId(2),
            width: 20,
            height: 10,
        });
        grids.apply(&UiOp::WinPos {
            grid: GridId(2),
            win: WinId(1),
            row: 1,
            col: 2,
            width: 20,
            height: 10,
        });
        grids.apply(&UiOp::WinMargins {
            grid: GridId(2),
            margins: crate::grid::Margins {
                top: 2,
                bottom: 1,
                left: 1,
                right: 1,
            },
        });
        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Canvas, BufId(1));
        table.transition(surf, SurfaceState::Ready).expect("ready");
        table.set_win_buf(WinId(1), BufId(1));
        let key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        let size = |width, height| Size { width, height };
        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell: size(10, 20),
            output: size(400, 400),
            parts: &HashMap::new(),
            image_sizes: &HashMap::from([(key, size(500, 500))]),
            passthrough: None,
        });
        let image = scene
            .nodes
            .iter()
            .find(|n| matches!(n.draw, Draw::Image { .. }))
            .expect("görüntü çizilmeli");
        assert_eq!(
            image.clip,
            Rect {
                x: 30.0,
                y: 60.0,
                width: 180.0,
                height: 140.0,
            }
        );
    }
}
