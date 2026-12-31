//! Tek sıralı sahnede fare hedefi bulma (`Scene.nodes` tersten taranır).

use crate::geometry::{Point, Size};
use crate::grid::Grids;
use crate::input::InputTarget;
use crate::scene::{Draw, Scene};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub target: InputTarget,
    /// `Grid` için kesirli hücre koordinatı, `Image` için yerel piksel.
    pub local: Point,
}

/// `Fill`, `Border`, `Cursor`, `Embed` girdi almaz; `mouse = false` float'lar geçirgendir.
pub fn hit_test(scene: &Scene, grids: &Grids, cell: Size, p: Point) -> Option<Hit> {
    if !p.x.is_finite() || !p.y.is_finite() {
        return None;
    }

    for node in scene.nodes.iter().rev() {
        if !node.clip.contains(p) {
            continue;
        }
        match &node.draw {
            Draw::Fill { .. } | Draw::Border { .. } | Draw::Cursor { .. } | Draw::Embed { .. } => {
                continue;
            }
            Draw::Grid { grid, origin } => {
                let Some(placement) = grids.placements.get(grid) else {
                    continue;
                };
                if !placement.visible || (placement.floating && !placement.mouse) {
                    continue;
                }
                let Some(g) = grids.grids.get(grid) else {
                    continue;
                };
                if cell.width == 0 || cell.height == 0 {
                    continue;
                }
                let local = Point {
                    x: (p.x - origin.x) / cell.width as f32,
                    y: (p.y - origin.y) / cell.height as f32,
                };
                if local.x.is_finite()
                    && local.y.is_finite()
                    && local.x >= 0.0
                    && local.y >= 0.0
                    && local.x < g.width as f32
                    && local.y < g.height as f32
                {
                    return Some(Hit {
                        target: InputTarget::Grid(*grid),
                        local,
                    });
                }
            }
            Draw::Image { image, transform } => {
                if !transform.scale.is_finite() || transform.scale <= 0.0 {
                    continue;
                }
                let Some(local) = transform.screen_to_local(p) else {
                    continue;
                };
                return Some(Hit {
                    target: InputTarget::Image(*image),
                    local,
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{SceneInput, build_scene};
    use crate::geometry::Rect;
    use crate::id::{BufId, GridId, ImageKey, PartId, WinId};
    use crate::surface::{SurfaceKind, SurfaceState};
    use crate::table::SurfaceTable;
    use crate::ui::UiOp;
    use std::collections::HashMap;

    #[test]
    fn hit_test_grid_image_float_passthrough_and_overlays() {
        let mut grids = Grids::default();
        let cell = Size {
            width: 10,
            height: 20,
        };
        grids.apply(&UiOp::GridResize {
            grid: GridId(2),
            width: 20,
            height: 10,
        });
        grids.apply(&UiOp::WinPos {
            grid: GridId(2),
            win: WinId(1),
            row: 0,
            col: 0,
            width: 20,
            height: 10,
        });
        grids.apply(&UiOp::GridResize {
            grid: GridId(3),
            width: 10,
            height: 4,
        });
        grids.apply(&UiOp::WinFloatPos {
            grid: GridId(3),
            win: WinId(2),
            row: 1,
            col: 2,
            z: 50,
            order: 0,
            mouse: false,
        });
        grids.apply(&UiOp::GridResize {
            grid: GridId(4),
            width: 4,
            height: 2,
        });
        grids.apply(&UiOp::WinFloatPos {
            grid: GridId(4),
            win: WinId(3),
            row: 5,
            col: 10,
            z: 60,
            order: 0,
            mouse: true,
        });

        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Wayland, BufId(1));
        table.transition(surf, SurfaceState::Ready).expect("ready");
        table.set_win_buf(WinId(1), BufId(1));
        table.focus_window(WinId(1));

        let key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        let mut parts = HashMap::new();
        parts.insert(
            surf.id,
            vec![(
                PartId(0),
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 200.0,
                    height: 200.0,
                },
            )],
        );
        let mut image_sizes = HashMap::new();
        image_sizes.insert(
            key,
            Size {
                width: 200,
                height: 200,
            },
        );

        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell,
            output: Size {
                width: 200,
                height: 200,
            },
            parts: &parts,
            image_sizes: &image_sizes,
            embeds: &crate::embed::Embeds::new(),
            passthrough: Some(surf.id),
        });

        // mouse=false float (GridId(3)) geçirgendir; alttaki Image yakalar.
        assert_eq!(
            hit_test(&scene, &grids, cell, Point { x: 25.0, y: 30.0 }),
            Some(Hit {
                target: InputTarget::Image(key),
                local: Point { x: 25.0, y: 30.0 },
            })
        );

        // mouse=true float (GridId(4)) Image'ı örter; kesirli hücre koordinatı döner.
        assert_eq!(
            hit_test(&scene, &grids, cell, Point { x: 115.0, y: 110.0 }),
            Some(Hit {
                target: InputTarget::Grid(GridId(4)),
                local: Point { x: 1.5, y: 0.5 },
            })
        );

        // Çıkış dışı nokta None döner.
        assert_eq!(
            hit_test(&scene, &grids, cell, Point { x: 200.0, y: 50.0 }),
            None
        );
    }

    #[test]
    fn fill_border_and_cursor_are_ignored_and_secondary_letterbox_misses_image() {
        let mut grids = Grids::default();
        let cell = Size {
            width: 10,
            height: 10,
        };
        grids.apply(&UiOp::GridResize {
            grid: GridId(2),
            width: 20,
            height: 20,
        });
        grids.apply(&UiOp::WinPos {
            grid: GridId(2),
            win: WinId(1),
            row: 0,
            col: 0,
            width: 20,
            height: 20,
        });
        grids.apply(&UiOp::WinPos {
            grid: GridId(3),
            win: WinId(2),
            row: 0,
            col: 20,
            width: 20,
            height: 20,
        });
        grids.apply(&UiOp::GridResize {
            grid: GridId(3),
            width: 20,
            height: 20,
        });

        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Wayland, BufId(1));
        table.transition(surf, SurfaceState::Ready).expect("ready");
        table.set_win_buf(WinId(1), BufId(1));
        table.set_win_buf(WinId(2), BufId(1));
        table.focus_window(WinId(1));

        let key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        let mut parts = HashMap::new();
        parts.insert(
            surf.id,
            vec![(
                PartId(0),
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 200.0,
                    height: 100.0,
                },
            )],
        );
        let mut image_sizes = HashMap::new();
        image_sizes.insert(
            key,
            Size {
                width: 200,
                height: 100,
            },
        );

        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            cell,
            output: Size {
                width: 400,
                height: 200,
            },
            parts: &parts,
            image_sizes: &image_sizes,
            embeds: &crate::embed::Embeds::new(),
            passthrough: None,
        });

        // İkincil pencerede 200x100 görüntü y=50..150 arasına ortalanır; alt marj GridId(3)'e düşer.
        assert_eq!(
            hit_test(&scene, &grids, cell, Point { x: 250.0, y: 170.0 }),
            Some(Hit {
                target: InputTarget::Grid(GridId(3)),
                local: Point { x: 5.0, y: 17.0 },
            })
        );
        assert_eq!(
            hit_test(&scene, &grids, cell, Point { x: 250.0, y: 100.0 }),
            Some(Hit {
                target: InputTarget::Image(key),
                local: Point { x: 50.0, y: 50.0 },
            })
        );

        // Yalnızca Fill, Border ve Cursor içeren sahne None döner.
        let overlay_only = Scene {
            nodes: vec![
                crate::scene::RenderNode {
                    z: 0,
                    order: 0,
                    clip: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 100.0,
                        height: 100.0,
                    },
                    draw: Draw::Fill {
                        rgba: [0.0, 0.0, 0.0, 1.0],
                    },
                },
                crate::scene::RenderNode {
                    z: 1,
                    order: 0,
                    clip: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 100.0,
                        height: 100.0,
                    },
                    draw: Draw::Border {
                        rgba: [1.0, 0.5, 0.0, 1.0],
                        width: 2.0,
                    },
                },
                crate::scene::RenderNode {
                    z: 2,
                    order: 0,
                    clip: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 100.0,
                        height: 100.0,
                    },
                    draw: Draw::Cursor { grid: GridId(2) },
                },
            ],
        };
        assert_eq!(
            hit_test(&overlay_only, &grids, cell, Point { x: 10.0, y: 10.0 }),
            None
        );
    }

    #[test]
    fn hit_test_skips_embed_and_targets_underlying_grid() {
        let mut grids = Grids::default();
        let cell = Size {
            width: 10,
            height: 20,
        };
        grids.apply(&UiOp::GridResize {
            grid: GridId(2),
            width: 10,
            height: 6,
        });
        grids.apply(&UiOp::WinPos {
            grid: GridId(2),
            win: WinId(1),
            row: 0,
            col: 0,
            width: 10,
            height: 6,
        });
        for r in 1..4 {
            for c in 2..6 {
                grids.apply(&UiOp::GridLine {
                    grid: GridId(2),
                    row: r,
                    col: c,
                    cells: vec![crate::ui::Cell {
                        text: crate::embed::encode(1, r - 1, c - 2).expect("mark"),
                        hl: 0,
                        repeat: 1,
                    }],
                });
            }
        }
        let mut table = SurfaceTable::new();
        let surf = table.allocate(SurfaceKind::Canvas, BufId(10));
        table.transition(surf, SurfaceState::Ready).expect("ready");
        table.set_win_buf(WinId(1), BufId(2));
        let mut embeds = crate::embed::Embeds::new();
        assert!(embeds.set(
            BufId(2),
            1,
            crate::embed::EmbedSpec {
                source: BufId(10),
                rows: 3,
                cols: 4,
            },
        ));
        let key = ImageKey {
            owner: surf,
            part: PartId(0),
        };
        let scene = build_scene(&SceneInput {
            grids: &grids,
            table: &table,
            embeds: &embeds,
            cell,
            output: Size {
                width: 200,
                height: 200,
            },
            parts: &HashMap::new(),
            image_sizes: &HashMap::from([(
                key,
                Size {
                    width: 40,
                    height: 60,
                },
            )]),
            passthrough: None,
        });
        assert!(
            scene
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Embed { image, .. } if image == key))
        );
        // Embed düğümü atlanır; tıklama altındaki uygulama ızgarasına düşer.
        assert_eq!(
            hit_test(&scene, &grids, cell, Point { x: 35.0, y: 50.0 }),
            Some(Hit {
                target: InputTarget::Grid(GridId(2)),
                local: Point { x: 3.5, y: 2.5 },
            })
        );
    }
}
