//! Küçük bir sahneyi headless olarak çizip PPM (P6) dosyasına yazar.
//! Kullanım: `scripts/host cargo run -p nvgui-gpu --example shot -- [çıktı.ppm]`

use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::Arc;

use nvgui_core::frame::{AlphaMode, CpuFrame, PixelFormat, PixelLayout};
use nvgui_core::geometry::{Point, Rect, Size, SurfaceTransform};
use nvgui_core::grid::{CursorState, DefaultColors, Grid, GridCell, Grids};
use nvgui_core::id::{GridId, ImageKey, PartId, SurfaceId, SurfaceRef};
use nvgui_core::scene::{Draw, RenderNode, Scene};
use nvgui_core::ui::{CursorShape, HlAttr, ModeInfo};
use nvgui_gpu::{Offscreen, Options, Renderer, WgpuRenderer};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/shot.ppm".to_owned());

    let size = Size {
        width: 640,
        height: 320,
    };
    let mut renderer = WgpuRenderer::headless(
        Options {
            font_family: "monospace".to_owned(),
            font_px: 18.0,
        },
        wgpu::TextureFormat::Rgba8Unorm,
    )?;
    let cell = renderer.cell_size();

    // Örnek gradyan görüntü (Straight RGBA8).
    let iw = 120u32;
    let ih = 80u32;
    let mut pixels = Vec::with_capacity((iw * ih * 4) as usize);
    for y in 0..ih {
        for x in 0..iw {
            let r = (x * 255 / iw) as u8;
            let g = (y * 255 / ih) as u8;
            let b = 200u8;
            let a = if (x / 12 + y / 12) % 2 == 0 { 255 } else { 180 };
            pixels.extend_from_slice(&[r, g, b, a]);
        }
    }
    let img_key = ImageKey {
        owner: SurfaceRef {
            id: SurfaceId(1),
            generation: 1,
        },
        part: PartId(0),
    };
    renderer.upload(&CpuFrame {
        key: img_key,
        seq: 1,
        layout: PixelLayout {
            width: iw,
            height: ih,
            stride: iw * 4,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Straight,
        },
        pixels: Arc::from(pixels),
        damage: vec![],
    })?;

    // Örnek grid.
    let cols = 42u32;
    let rows = 10u32;
    let mut cells = vec![
        GridCell {
            text: " ".to_owned(),
            hl: 0,
        };
        (cols * rows) as usize
    ];
    let put = |cells: &mut [GridCell], row: u32, col: u32, s: &str, hl: u64| {
        for (c, ch) in (col..).zip(s.chars()) {
            if c >= cols {
                break;
            }
            let idx = (row * cols + c) as usize;
            cells[idx] = GridCell {
                text: ch.to_string(),
                hl,
            };
        }
    };

    put(
        &mut cells,
        0,
        0,
        "┌────────────────────────────────────────┐",
        2,
    );
    for r in 1..9 {
        put(&mut cells, r, 0, "│", 2);
        put(&mut cells, r, 41, "│", 2);
    }
    put(
        &mut cells,
        9,
        0,
        "└────────────────────────────────────────┘",
        2,
    );
    put(&mut cells, 1, 2, "nvgui wgpu renderer — şğıöüçİĞÖÜŞÇ", 1);
    put(&mut cells, 2, 2, "Birleşik: ", 0);
    cells[(2 * cols + 12) as usize] = GridCell {
        text: "e\u{301}".to_owned(),
        hl: 3,
    };
    put(&mut cells, 3, 2, "Bold", 4);
    put(&mut cells, 3, 8, "Italic", 5);
    put(&mut cells, 3, 16, "Underline", 6);
    put(&mut cells, 3, 27, "Undercurl", 7);
    put(&mut cells, 4, 2, "Strike", 8);
    put(&mut cells, 4, 10, "░▒▓█▀▄▌▐", 2);
    // Geniş karakter örneği (sonraki hücre boş).
    cells[(5 * cols + 2) as usize] = GridCell {
        text: "漢".to_owned(),
        hl: 1,
    };
    cells[(5 * cols + 3) as usize] = GridCell {
        text: String::new(),
        hl: 1,
    };
    cells[(5 * cols + 4) as usize] = GridCell {
        text: "字".to_owned(),
        hl: 1,
    };
    cells[(5 * cols + 5) as usize] = GridCell {
        text: String::new(),
        hl: 1,
    };
    cells[(5 * cols + 7) as usize] = GridCell {
        text: "🦀".to_owned(),
        hl: 0,
    };
    cells[(5 * cols + 8) as usize] = GridCell {
        text: String::new(),
        hl: 0,
    };
    put(&mut cells, 7, 2, "cursor -> X", 0);

    let grid_id = GridId(1);
    let mut grids = Grids {
        colors: DefaultColors {
            fg: 0xCDD6F4,
            bg: 0x1E1E2E,
            sp: 0xF38BA8,
        },
        cursor: CursorState {
            grid: Some(grid_id),
            row: 7,
            col: 12,
            mode: ModeInfo {
                shape: CursorShape::Block,
                percentage: 0,
                attr_id: 0,
            },
            busy: false,
        },
        ..Default::default()
    };
    grids.highlights.insert(
        1,
        HlAttr {
            fg: Some(0xA6E3A1),
            bold: true,
            ..Default::default()
        },
    );
    grids.highlights.insert(
        2,
        HlAttr {
            fg: Some(0x89B4FA),
            ..Default::default()
        },
    );
    grids.highlights.insert(
        3,
        HlAttr {
            fg: Some(0xF9E2AF),
            ..Default::default()
        },
    );
    grids.highlights.insert(
        4,
        HlAttr {
            bold: true,
            fg: Some(0xFAB387),
            ..Default::default()
        },
    );
    grids.highlights.insert(
        5,
        HlAttr {
            italic: true,
            fg: Some(0xCBA6F7),
            ..Default::default()
        },
    );
    grids.highlights.insert(
        6,
        HlAttr {
            underline: true,
            sp: Some(0x94E2D5),
            ..Default::default()
        },
    );
    grids.highlights.insert(
        7,
        HlAttr {
            undercurl: true,
            sp: Some(0xF38BA8),
            ..Default::default()
        },
    );
    grids.highlights.insert(
        8,
        HlAttr {
            strikethrough: true,
            fg: Some(0x9399B2),
            ..Default::default()
        },
    );
    grids.grids.insert(
        grid_id,
        Grid {
            width: cols,
            height: rows,
            cells,
            revision: 1,
        },
    );

    let full = Rect {
        x: 0.0,
        y: 0.0,
        width: size.width as f32,
        height: size.height as f32,
    };
    let grid_origin = Point { x: 24.0, y: 24.0 };
    let grid_clip = Rect {
        x: grid_origin.x,
        y: grid_origin.y,
        width: (cols * cell.width) as f32,
        height: (rows * cell.height) as f32,
    };
    let img_clip = Rect {
        x: 380.0,
        y: 120.0,
        width: 220.0,
        height: 150.0,
    };

    let scene = Scene {
        nodes: vec![
            RenderNode {
                z: 0,
                order: 0,
                clip: full,
                draw: Draw::Fill {
                    rgba: [
                        0x11 as f32 / 255.0,
                        0x11 as f32 / 255.0,
                        0x1B as f32 / 255.0,
                        1.0,
                    ],
                },
            },
            RenderNode {
                z: 1,
                order: 0,
                clip: grid_clip,
                draw: Draw::Grid {
                    grid: grid_id,
                    origin: grid_origin,
                },
            },
            RenderNode {
                z: 1,
                order: 1,
                clip: grid_clip,
                draw: Draw::Cursor { grid: grid_id },
            },
            RenderNode {
                z: 2,
                order: 0,
                clip: img_clip,
                draw: Draw::Image {
                    image: img_key,
                    transform: SurfaceTransform {
                        origin: Point { x: 380.0, y: 120.0 },
                        scale: 2.0,
                        scroll: Point { x: 10.0, y: 5.0 },
                    },
                },
            },
            RenderNode {
                z: 2,
                order: 1,
                clip: img_clip,
                draw: Draw::Border {
                    rgba: [
                        0xF9 as f32 / 255.0,
                        0xE2 as f32 / 255.0,
                        0xAF as f32 / 255.0,
                        1.0,
                    ],
                    width: 3.0,
                },
            },
        ],
    };

    let offscreen = Offscreen::new(&renderer, size)?;
    renderer.render(&scene, &grids, offscreen.view())?;
    let rgba = offscreen.read_rgba(&renderer)?;

    if let Some(parent) = std::path::Path::new(&out_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = BufWriter::new(File::create(&out_path)?);
    writeln!(file, "P6\n{} {}\n255", size.width, size.height)?;
    for px in rgba.chunks_exact(4) {
        file.write_all(&px[..3])?;
    }
    file.flush()?;
    println!(
        "PPM yazıldı: {out_path} ({}x{}, hücre={}x{})",
        size.width, size.height, cell.width, cell.height
    );
    Ok(())
}
