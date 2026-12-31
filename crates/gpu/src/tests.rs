//! Headless (`Offscreen`) ve saf birim testleri.
//! Adaptör yoksa GPU testleri açık mesajla atlanır.

use std::sync::Arc;

use nvgui_core::frame::{AlphaMode, CpuFrame, PixelFormat, PixelLayout};
use nvgui_core::geometry::{PixelRect, Point, Rect, Size, SurfaceTransform};
use nvgui_core::grid::{CursorState, DefaultColors, Grid, GridCell, Grids};
use nvgui_core::id::{GridId, ImageKey, PartId, SurfaceId, SurfaceRef};
use nvgui_core::scene::{Draw, RenderNode, Scene};
use nvgui_core::ui::{CursorShape, HlAttr, ModeInfo};

use crate::boxdraw::emit_box_or_block;
use crate::renderer::clamp_scissor;
use crate::upload::validate_layout;
use crate::{GpuError, Offscreen, Options, Renderer, WgpuRenderer};

fn make_renderer(format: wgpu::TextureFormat) -> Option<WgpuRenderer> {
    match WgpuRenderer::headless(
        Options {
            font_family: "monospace".to_owned(),
            font_px: 16.0,
        },
        format,
    ) {
        Ok(r) => Some(r),
        Err(GpuError::NoAdapter(msg)) => {
            eprintln!("GPU adaptörü yok, test atlanıyor: {msg}");
            None
        }
        Err(e) => panic!("beklenmeyen renderer hatası: {e}"),
    }
}

fn px_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

#[allow(clippy::too_many_arguments)]
fn solid_frame(
    key: ImageKey,
    seq: u64,
    w: u32,
    h: u32,
    format: PixelFormat,
    alpha: AlphaMode,
    pixel: [u8; 4],
    damage: Vec<PixelRect>,
) -> CpuFrame {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        pixels.extend_from_slice(&pixel);
    }
    CpuFrame {
        key,
        seq,
        layout: PixelLayout {
            width: w,
            height: h,
            stride: w * 4,
            format,
            alpha,
        },
        pixels: Arc::from(pixels),
        damage,
    }
}

fn key(id: u64, generation: u64, part: u32) -> ImageKey {
    ImageKey {
        owner: SurfaceRef {
            id: SurfaceId(id),
            generation,
        },
        part: PartId(part),
    }
}

fn full_rect(size: Size) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: size.width as f32,
        height: size.height as f32,
    }
}

fn make_grid(width: u32, height: u32, bg: u32, fg: u32) -> (GridId, Grids) {
    let id = GridId(1);
    let cells = vec![
        GridCell {
            text: " ".to_owned(),
            hl: 0,
        };
        (width * height) as usize
    ];
    let mut grids = Grids {
        colors: DefaultColors { fg, bg, sp: fg },
        ..Default::default()
    };
    grids.grids.insert(
        id,
        Grid {
            width,
            height,
            cells,
            revision: 1,
        },
    );
    (id, grids)
}

#[test]
fn unit_clamp_scissor_and_boxdraw_and_layout() {
    assert_eq!(
        clamp_scissor(
            Rect {
                x: -5.0,
                y: 10.0,
                width: 20.0,
                height: 30.0
            },
            100,
            100
        ),
        Some((0, 10, 15, 30))
    );
    assert_eq!(
        clamp_scissor(
            Rect {
                x: 200.0,
                y: 0.0,
                width: 10.0,
                height: 10.0
            },
            100,
            100
        ),
        None
    );
    assert_eq!(
        clamp_scissor(
            Rect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 10.0
            },
            100,
            100
        ),
        None
    );
    assert_eq!(
        clamp_scissor(
            Rect {
                x: f32::NAN,
                y: 0.0,
                width: 10.0,
                height: 10.0
            },
            100,
            100
        ),
        None
    );

    let required_box = [
        '\u{2500}', '\u{2502}', '\u{250C}', '\u{2510}', '\u{2514}', '\u{2518}', '\u{251C}',
        '\u{2524}', '\u{252C}', '\u{2534}', '\u{253C}',
    ];
    for ch in required_box {
        let mut out = Vec::new();
        assert!(
            emit_box_or_block(ch, 0.0, 0.0, 9.0, 18.0, [1.0; 4], &mut out),
            "U+{:04X}",
            ch as u32
        );
        assert!(!out.is_empty());
    }
    for code in 0x2580u32..=0x259Fu32 {
        let ch = char::from_u32(code).expect("valid char");
        let mut out = Vec::new();
        assert!(
            emit_box_or_block(ch, 0.0, 0.0, 9.0, 18.0, [1.0; 4], &mut out),
            "U+{code:04X}"
        );
        assert!(!out.is_empty());
    }

    // Layout doğrulama.
    let ok = PixelLayout {
        width: 4,
        height: 4,
        stride: 16,
        format: PixelFormat::Rgba8,
        alpha: AlphaMode::Straight,
    };
    assert!(validate_layout(ok, 64, 1024).is_ok());
    assert!(matches!(
        validate_layout(PixelLayout { stride: 12, ..ok }, 64, 1024),
        Err(GpuError::InvalidLayout(_))
    ));
    assert!(matches!(
        validate_layout(PixelLayout { width: 0, ..ok }, 64, 1024),
        Err(GpuError::InvalidLayout(_))
    ));
    assert!(matches!(
        validate_layout(
            PixelLayout {
                width: 2048,
                stride: 2048 * 4,
                ..ok
            },
            2048 * 4 * 4,
            1024
        ),
        Err(GpuError::TooLarge(_))
    ));
    assert!(matches!(
        validate_layout(
            PixelLayout {
                stride: u32::MAX,
                height: 4,
                ..ok
            },
            64,
            1024
        ),
        Err(GpuError::InvalidLayout(_))
    ));
    assert!(matches!(
        validate_layout(ok, 63, 1024),
        Err(GpuError::InvalidLayout(_))
    ));
}

#[test]
fn fill_and_cell_colors_are_exact_srgb() {
    for fmt in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ] {
        let Some(mut renderer) = make_renderer(fmt) else {
            return;
        };
        assert_eq!(renderer.format(), fmt.remove_srgb_suffix());

        let size = Size {
            width: 64,
            height: 64,
        };
        let off = Offscreen::new(&renderer, size).expect("offscreen");
        let target_rgb = [0x12u8, 0x34, 0xAB, 0xFF];
        let (gid, grids) = make_grid(2, 2, 0xC8_77_22, 0xFF_FF_FF);
        let cell = renderer.cell_size();

        let scene = Scene {
            nodes: vec![
                RenderNode {
                    z: 0,
                    order: 0,
                    clip: full_rect(size),
                    draw: Draw::Fill {
                        rgba: [
                            target_rgb[0] as f32 / 255.0,
                            target_rgb[1] as f32 / 255.0,
                            target_rgb[2] as f32 / 255.0,
                            1.0,
                        ],
                    },
                },
                RenderNode {
                    z: 1,
                    order: 0,
                    clip: Rect {
                        x: 8.0,
                        y: 8.0,
                        width: (cell.width * 2) as f32,
                        height: (cell.height * 2) as f32,
                    },
                    draw: Draw::Grid {
                        grid: gid,
                        origin: Point { x: 8.0, y: 8.0 },
                    },
                },
            ],
        };
        renderer.render(&scene, &grids, off.view()).expect("render");
        let rgba = off.read_rgba(&renderer).expect("readback");
        assert_eq!(px_at(&rgba, size.width, 2, 2), target_rgb, "fmt={fmt:?}");
        assert_eq!(
            px_at(&rgba, size.width, 10, 10),
            [0xC8, 0x77, 0x22, 0xFF],
            "fmt={fmt:?}"
        );
    }
}

#[test]
fn z_order_grid_over_image_and_clip_and_border() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let size = Size {
        width: 80,
        height: 80,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");
    let img_key = key(1, 1, 0);
    let frame = solid_frame(
        img_key,
        1,
        40,
        40,
        PixelFormat::Rgba8,
        AlphaMode::Opaque,
        [255, 0, 0, 255],
        vec![],
    );
    renderer.upload(&frame).expect("upload");

    let (gid, grids) = make_grid(4, 2, 0x00_FF_00, 0x00_00_00);
    // Düğüm sırası bilinçli olarak ters verilir; (z, order) sıralaması beklenir.
    let scene = Scene {
        nodes: vec![
            RenderNode {
                z: 2,
                order: 0,
                clip: Rect {
                    x: 10.0,
                    y: 10.0,
                    width: 20.0,
                    height: 20.0,
                },
                draw: Draw::Grid {
                    grid: gid,
                    origin: Point { x: 10.0, y: 10.0 },
                },
            },
            RenderNode {
                z: 1,
                order: 0,
                clip: Rect {
                    x: 5.0,
                    y: 5.0,
                    width: 40.0,
                    height: 40.0,
                },
                draw: Draw::Image {
                    image: img_key,
                    transform: SurfaceTransform {
                        origin: Point { x: 5.0, y: 5.0 },
                        scale: 1.0,
                        scroll: Point { x: 0.0, y: 0.0 },
                    },
                },
            },
            // Kenarlık test alanı.
            RenderNode {
                z: 3,
                order: 0,
                clip: Rect {
                    x: 50.0,
                    y: 10.0,
                    width: 20.0,
                    height: 20.0,
                },
                draw: Draw::Border {
                    rgba: [0.0, 0.0, 1.0, 1.0],
                    width: 2.0,
                },
            },
            // Ekran dışı kısmi clip ve boş clip.
            RenderNode {
                z: 4,
                order: 0,
                clip: Rect {
                    x: -5.0,
                    y: 60.0,
                    width: 15.0,
                    height: 15.0,
                },
                draw: Draw::Fill {
                    rgba: [1.0, 1.0, 0.0, 1.0],
                },
            },
            RenderNode {
                z: 5,
                order: 0,
                clip: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 20.0,
                },
                draw: Draw::Fill {
                    rgba: [1.0, 0.0, 1.0, 1.0],
                },
            },
        ],
    };

    renderer.render(&scene, &grids, off.view()).expect("render");
    let rgba = off.read_rgba(&renderer).expect("readback");

    // Image üstüne gelen grid yeşil olmalı.
    assert_eq!(px_at(&rgba, size.width, 15, 15), [0, 255, 0, 255]);
    // Grid clip dışında ama image içinde kalan nokta kırmızı olmalı.
    assert_eq!(px_at(&rgba, size.width, 7, 7), [255, 0, 0, 255]);
    assert_eq!(px_at(&rgba, size.width, 35, 35), [255, 0, 0, 255]);
    // Dışarısı temiz (şeffaf siyah).
    assert_eq!(px_at(&rgba, size.width, 2, 2), [0, 0, 0, 0]);
    // Kenarlık içeride, ortası boş.
    assert_eq!(px_at(&rgba, size.width, 50, 10), [0, 0, 255, 255]);
    assert_eq!(px_at(&rgba, size.width, 69, 29), [0, 0, 255, 255]);
    assert_eq!(px_at(&rgba, size.width, 60, 20), [0, 0, 0, 0]);
    // Kısmi ekran dışı sarı clip.
    assert_eq!(px_at(&rgba, size.width, 5, 65), [255, 255, 0, 255]);
    assert_eq!(px_at(&rgba, size.width, 12, 65), [0, 0, 0, 0]);
}

#[test]
fn all_four_formats_times_three_alpha_modes() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let size = Size {
        width: 16,
        height: 16,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");
    let grids = Grids::default();
    let bg = [20u8, 40, 200, 255];

    let formats = [
        PixelFormat::Rgba8,
        PixelFormat::Bgra8,
        PixelFormat::Rgbx8,
        PixelFormat::Bgrx8,
    ];
    let alphas = [
        AlphaMode::Opaque,
        AlphaMode::Straight,
        AlphaMode::Premultiplied,
    ];

    for (fi, &format) in formats.iter().enumerate() {
        for (ai, &alpha) in alphas.iter().enumerate() {
            let k = key(10 + fi as u64, 1, ai as u32);
            let force_opaque = matches!(format, PixelFormat::Rgbx8 | PixelFormat::Bgrx8)
                || alpha == AlphaMode::Opaque;
            // İstenen mantıksal renk: R=200, G=60, B=40; opak olmayan modlarda A=128.
            let (r, g, b, a) = if force_opaque {
                (200u8, 60u8, 40u8, 0u8) // A/X=0 olsa bile opak çizilmeli.
            } else {
                match alpha {
                    AlphaMode::Opaque => unreachable!(),
                    AlphaMode::Straight => (200u8, 60u8, 40u8, 128u8),
                    AlphaMode::Premultiplied => (100u8, 30u8, 20u8, 128u8),
                }
            };
            let stored = match format {
                PixelFormat::Rgba8 | PixelFormat::Rgbx8 => [r, g, b, a],
                PixelFormat::Bgra8 | PixelFormat::Bgrx8 => [b, g, r, a],
            };
            let frame = solid_frame(k, 1, 8, 8, format, alpha, stored, vec![]);
            renderer.upload(&frame).expect("upload");

            let scene = Scene {
                nodes: vec![
                    RenderNode {
                        z: 0,
                        order: 0,
                        clip: full_rect(size),
                        draw: Draw::Fill {
                            rgba: [
                                bg[0] as f32 / 255.0,
                                bg[1] as f32 / 255.0,
                                bg[2] as f32 / 255.0,
                                1.0,
                            ],
                        },
                    },
                    RenderNode {
                        z: 1,
                        order: 0,
                        clip: full_rect(size),
                        draw: Draw::Image {
                            image: k,
                            transform: SurfaceTransform {
                                origin: Point { x: 2.0, y: 2.0 },
                                scale: 1.0,
                                scroll: Point { x: 0.0, y: 0.0 },
                            },
                        },
                    },
                ],
            };
            renderer.render(&scene, &grids, off.view()).expect("render");
            let rgba = off.read_rgba(&renderer).expect("readback");
            let got = px_at(&rgba, size.width, 5, 5);

            let expected = if force_opaque {
                [200, 60, 40, 255]
            } else {
                // sRGB uzayında straight/premultiplied karışım: src_premul + dst * (1 - 128/255).
                let inv_a = 1.0 - 128.0 / 255.0;
                [
                    (200.0 * 128.0 / 255.0 + bg[0] as f32 * inv_a).round() as u8,
                    (60.0 * 128.0 / 255.0 + bg[1] as f32 * inv_a).round() as u8,
                    (40.0 * 128.0 / 255.0 + bg[2] as f32 * inv_a).round() as u8,
                    255,
                ]
            };
            for ch in 0..4 {
                let diff = got[ch].abs_diff(expected[ch]);
                assert!(
                    diff <= 1,
                    "format={format:?} alpha={alpha:?}: got={got:?} expected={expected:?}"
                );
            }
        }
    }
}

#[test]
fn damage_updates_only_damaged_region_and_seq_rejects_stale() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let size = Size {
        width: 16,
        height: 16,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");
    let grids = Grids::default();
    let k = key(2, 1, 0);

    // seq=5: tüm görüntü kırmızı.
    renderer
        .upload(&solid_frame(
            k,
            5,
            16,
            16,
            PixelFormat::Rgba8,
            AlphaMode::Opaque,
            [255, 0, 0, 255],
            vec![],
        ))
        .expect("upload 1");

    // seq=4 (eski): yok sayılmalı.
    renderer
        .upload(&solid_frame(
            k,
            4,
            16,
            16,
            PixelFormat::Rgba8,
            AlphaMode::Opaque,
            [0, 0, 255, 255],
            vec![],
        ))
        .expect("stale upload");

    // seq=6: CPU tamponu tamamen yeşil ama damage yalnızca (4, 4, 4, 4).
    renderer
        .upload(&solid_frame(
            k,
            6,
            16,
            16,
            PixelFormat::Rgba8,
            AlphaMode::Opaque,
            [0, 255, 0, 255],
            vec![PixelRect {
                x: 4,
                y: 4,
                width: 4,
                height: 4,
            }],
        ))
        .expect("damage upload");

    let scene = Scene {
        nodes: vec![RenderNode {
            z: 0,
            order: 0,
            clip: full_rect(size),
            draw: Draw::Image {
                image: k,
                transform: SurfaceTransform {
                    origin: Point { x: 0.0, y: 0.0 },
                    scale: 1.0,
                    scroll: Point { x: 0.0, y: 0.0 },
                },
            },
        }],
    };
    renderer.render(&scene, &grids, off.view()).expect("render");
    let rgba = off.read_rgba(&renderer).expect("readback");
    assert_eq!(px_at(&rgba, size.width, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px_at(&rgba, size.width, 5, 5), [0, 255, 0, 255]);
    assert_eq!(px_at(&rgba, size.width, 10, 10), [255, 0, 0, 255]);

    // release sonrası bilinmeyen ImageKey sessizce atlanmalı.
    renderer.release(k.owner);
    renderer
        .render(&scene, &grids, off.view())
        .expect("render after release");
    let rgba2 = off.read_rgba(&renderer).expect("readback 2");
    assert_eq!(px_at(&rgba2, size.width, 5, 5), [0, 0, 0, 0]);
}

#[test]
fn surface_transform_and_linear_magnification() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let size = Size {
        width: 32,
        height: 32,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");
    let grids = Grids::default();
    let k = key(3, 1, 0);

    // 2x1 görüntü: sol siyah, sağ beyaz.
    let pixels = vec![0u8, 0, 0, 255, 255, 255, 255, 255];
    renderer
        .upload(&CpuFrame {
            key: k,
            seq: 1,
            layout: PixelLayout {
                width: 2,
                height: 1,
                stride: 8,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            pixels: Arc::from(pixels),
            damage: vec![],
        })
        .expect("upload");

    // 1:1 piksel-kesin dönüşüm testi.
    let scene_1 = Scene {
        nodes: vec![RenderNode {
            z: 0,
            order: 0,
            clip: full_rect(size),
            draw: Draw::Image {
                image: k,
                transform: SurfaceTransform {
                    origin: Point { x: 10.0, y: 12.0 },
                    scale: 1.0,
                    scroll: Point { x: 0.0, y: 0.0 },
                },
            },
        }],
    };
    renderer
        .render(&scene_1, &grids, off.view())
        .expect("render 1:1");
    let rgba1 = off.read_rgba(&renderer).expect("readback 1:1");
    assert_eq!(px_at(&rgba1, size.width, 10, 12), [0, 0, 0, 255]);
    assert_eq!(px_at(&rgba1, size.width, 11, 12), [255, 255, 255, 255]);
    assert_eq!(px_at(&rgba1, size.width, 9, 12), [0, 0, 0, 0]);

    // Büyütme (scale=8) + scroll: ara pikseller linear (0 ve 255 arasında) olmalı.
    let scene_zoom = Scene {
        nodes: vec![RenderNode {
            z: 0,
            order: 0,
            clip: full_rect(size),
            draw: Draw::Image {
                image: k,
                transform: SurfaceTransform {
                    origin: Point { x: 4.0, y: 4.0 },
                    scale: 8.0,
                    scroll: Point { x: 0.5, y: 0.0 },
                },
            },
        }],
    };
    renderer
        .render(&scene_zoom, &grids, off.view())
        .expect("render zoom");
    let rgba2 = off.read_rgba(&renderer).expect("readback zoom");
    let mid = px_at(&rgba2, size.width, 8, 6);
    assert!(
        mid[0] > 0 && mid[0] < 255,
        "linear enterpolasyon bekleniyordu, got={mid:?}"
    );
}

#[test]
fn turkish_and_wide_glyphs_render_inside_cell_bounds() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let cell = renderer.cell_size();
    assert!(cell.width > 0 && cell.height > 0);

    let cols = 12u32;
    let rows = 4u32;
    let origin = Point { x: 16.0, y: 16.0 };
    let size = Size {
        width: cols * cell.width + 32,
        height: rows * cell.height + 32,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");

    let (gid, mut grids) = make_grid(cols, rows, 0x10_10_10, 0xFF_FF_FF);
    let grid = grids.grids.get_mut(&gid).expect("grid");
    let put_cell = |g: &mut Grid, r: u32, c: u32, t: &str, hl: u64| {
        g.cells[(r * g.width + c) as usize] = GridCell {
            text: t.to_owned(),
            hl,
        };
    };

    // Satır 0: tek Türkçe karakter izole (etrafı boş).
    put_cell(grid, 0, 2, "ğ", 1);
    put_cell(grid, 0, 4, "Ş", 2);
    put_cell(grid, 0, 6, "e\u{301}", 0);
    // Satır 2: geniş karakter (sonraki hücre boş).
    put_cell(grid, 2, 2, "漢", 0);
    put_cell(grid, 2, 3, "", 0);
    // Satır 2 sağ: box-drawing + block.
    put_cell(grid, 2, 6, "┌", 0);
    put_cell(grid, 2, 7, "─", 0);
    put_cell(grid, 2, 8, "█", 0);
    // Satır 3: imleç altı karakter.
    put_cell(grid, 3, 2, "M", 0);
    grids.highlights.insert(
        1,
        HlAttr {
            bold: true,
            ..Default::default()
        },
    );
    grids.highlights.insert(
        2,
        HlAttr {
            italic: true,
            underline: true,
            undercurl: true,
            strikethrough: true,
            ..Default::default()
        },
    );
    grids.cursor = CursorState {
        grid: Some(gid),
        row: 3,
        col: 2,
        mode: ModeInfo {
            shape: CursorShape::Block,
            percentage: 0,
            attr_id: 0,
        },
        busy: false,
    };

    let scene = Scene {
        nodes: vec![
            RenderNode {
                z: 0,
                order: 0,
                clip: full_rect(size),
                draw: Draw::Fill {
                    rgba: [0.0, 0.0, 0.0, 1.0],
                },
            },
            RenderNode {
                z: 1,
                order: 0,
                clip: full_rect(size),
                draw: Draw::Grid { grid: gid, origin },
            },
            RenderNode {
                z: 1,
                order: 1,
                clip: full_rect(size),
                draw: Draw::Cursor { grid: gid },
            },
        ],
    };

    renderer.render(&scene, &grids, off.view()).expect("render");
    let rgba = off.read_rgba(&renderer).expect("readback");

    let count_fg = |x0: u32, y0: u32, x1: u32, y1: u32, bg: [u8; 4]| -> usize {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if px_at(&rgba, size.width, x, y) != bg {
                    n += 1;
                }
            }
        }
        n
    };
    let bg = [0x10, 0x10, 0x10, 0xFF];
    let ox = origin.x as u32;
    let oy = origin.y as u32;

    // 'ğ' hücresi dolu olmalı ve komşu boş hücreye (col 1 ve col 3) taşmamalı.
    assert!(
        count_fg(
            ox + 2 * cell.width,
            oy,
            ox + 3 * cell.width,
            oy + cell.height,
            bg
        ) > 0
    );
    assert_eq!(
        count_fg(
            ox + cell.width,
            oy,
            ox + 2 * cell.width,
            oy + cell.height,
            bg
        ),
        0
    );
    assert_eq!(
        count_fg(
            ox + 3 * cell.width,
            oy,
            ox + 4 * cell.width,
            oy + cell.height,
            bg
        ),
        0
    );

    // 'Ş' ve 'é' hücreleri dolu olmalı.
    assert!(
        count_fg(
            ox + 4 * cell.width,
            oy,
            ox + 5 * cell.width,
            oy + cell.height,
            bg
        ) > 0
    );
    assert!(
        count_fg(
            ox + 6 * cell.width,
            oy,
            ox + 7 * cell.width,
            oy + cell.height,
            bg
        ) > 0
    );

    // Geniş karakter (col 2..4) dolu olmalı ve komşu boş hücreye taşmamalı.
    let wy0 = oy + 2 * cell.height;
    let wy1 = wy0 + cell.height;
    assert!(count_fg(ox + 2 * cell.width, wy0, ox + 4 * cell.width, wy1, bg) > 0);
    assert_eq!(
        count_fg(ox + cell.width, wy0, ox + 2 * cell.width, wy1, bg),
        0
    );
    assert_eq!(
        count_fg(ox + 4 * cell.width, wy0, ox + 5 * cell.width, wy1, bg),
        0
    );

    // Tam blok '█' (col 8) hücrenin her pikselini doldurmalı.
    assert_eq!(
        count_fg(ox + 8 * cell.width, wy0, ox + 9 * cell.width, wy1, bg),
        (cell.width * cell.height) as usize
    );

    // Block cursor ters renk + okunabilir glif (hem beyaz hem koyu piksel içermeli).
    let cy0 = oy + 3 * cell.height;
    let cy1 = cy0 + cell.height;
    let mut light = 0;
    let mut dark = 0;
    for y in cy0..cy1 {
        for x in ox + 2 * cell.width..ox + 3 * cell.width {
            let p = px_at(&rgba, size.width, x, y);
            if p[0] > 200 {
                light += 1;
            } else if p[0] < 40 {
                dark += 1;
            }
        }
    }
    assert!(
        light > 0 && dark > 0,
        "imleç ters renk glifi okunamadı: light={light} dark={dark}"
    );
}

#[test]
fn invalid_layout_rejected_and_device_lost_reported() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let k = key(9, 1, 0);
    let bad = CpuFrame {
        key: k,
        seq: 1,
        layout: PixelLayout {
            width: 4,
            height: 4,
            stride: 8,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Opaque,
        },
        pixels: Arc::from(vec![0u8; 64]),
        damage: vec![],
    };
    assert!(matches!(
        renderer.upload(&bad),
        Err(GpuError::InvalidLayout(_))
    ));

    let old_cell = renderer.cell_size();
    renderer.set_font(Options {
        font_family: "monospace".to_owned(),
        font_px: 28.0,
    });
    assert!(renderer.cell_size().height > old_cell.height);

    // Aygıt kaybını simüle et.
    let off = Offscreen::new(
        &renderer,
        Size {
            width: 16,
            height: 16,
        },
    )
    .expect("offscreen");
    renderer.device().destroy();
    let _ = renderer.device().poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(std::time::Duration::from_secs(2)),
    });
    assert!(matches!(
        renderer.render(&Scene::default(), &Grids::default(), off.view()),
        Err(GpuError::DeviceLost)
    ));
}

#[test]
fn cursor_shapes_unaligned_stride_and_revision_cache() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let cell = renderer.cell_size();
    let size = Size {
        width: cell.width * 4,
        height: cell.height * 2,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");

    // 4-bayt hizasız stride ile yükleme (width=4, stride=18).
    let k = key(77, 1, 0);
    let stride = 18usize;
    let mut pixels = vec![0u8; stride * 4];
    for row in 0..4 {
        for col in 0..4 {
            let p = row * stride + col * 4;
            pixels[p..p + 4].copy_from_slice(&[10, 200, 30, 255]);
        }
    }
    renderer
        .upload(&CpuFrame {
            key: k,
            seq: 1,
            layout: PixelLayout {
                width: 4,
                height: 4,
                stride: stride as u32,
                format: PixelFormat::Rgba8,
                alpha: AlphaMode::Opaque,
            },
            pixels: Arc::from(pixels),
            damage: vec![],
        })
        .expect("unaligned upload");
    let img_scene = Scene {
        nodes: vec![RenderNode {
            z: 0,
            order: 0,
            clip: full_rect(size),
            draw: Draw::Image {
                image: k,
                transform: SurfaceTransform {
                    origin: Point { x: 0.0, y: 0.0 },
                    scale: 1.0,
                    scroll: Point { x: 0.0, y: 0.0 },
                },
            },
        }],
    };
    renderer
        .render(&img_scene, &Grids::default(), off.view())
        .expect("render unaligned");
    let rgba = off.read_rgba(&renderer).expect("readback");
    assert_eq!(px_at(&rgba, size.width, 2, 2), [10, 200, 30, 255]);

    // Horizontal (alt %25) ve Vertical (sol %25) imleç şekilleri.
    let (gid, mut grids) = make_grid(4, 2, 0x00_00_00, 0xFF_FF_FF);
    let scene = Scene {
        nodes: vec![
            RenderNode {
                z: 0,
                order: 0,
                clip: full_rect(size),
                draw: Draw::Grid {
                    grid: gid,
                    origin: Point { x: 0.0, y: 0.0 },
                },
            },
            RenderNode {
                z: 1,
                order: 0,
                clip: full_rect(size),
                draw: Draw::Cursor { grid: gid },
            },
        ],
    };

    grids.cursor = CursorState {
        grid: Some(gid),
        row: 0,
        col: 0,
        mode: ModeInfo {
            shape: CursorShape::Horizontal,
            percentage: 25,
            attr_id: 0,
        },
        busy: false,
    };
    renderer
        .render(&scene, &grids, off.view())
        .expect("render h cursor");
    let h_rgba = off.read_rgba(&renderer).expect("readback h");
    assert_eq!(
        px_at(&h_rgba, size.width, cell.width / 2, 0),
        [0, 0, 0, 255]
    );
    assert_eq!(
        px_at(&h_rgba, size.width, cell.width / 2, cell.height - 1),
        [255, 255, 255, 255]
    );

    grids.cursor.mode.shape = CursorShape::Vertical;
    renderer
        .render(&scene, &grids, off.view())
        .expect("render v cursor");
    let v_rgba = off.read_rgba(&renderer).expect("readback v");
    assert_eq!(px_at(&v_rgba, size.width, 0, 1), [255, 255, 255, 255]);
    assert_eq!(
        px_at(&v_rgba, size.width, cell.width - 1, 1),
        [0, 0, 0, 255]
    );

    // Revision artmadan aynı grid önbellekten gelir; revision artınca güncellenir.
    grids.cursor.grid = None;
    let g = grids.grids.get_mut(&gid).expect("grid");
    g.cells[1] = GridCell {
        text: "█".to_owned(),
        hl: 0,
    };
    renderer
        .render(&scene, &grids, off.view())
        .expect("render cached");
    let cached_rgba = off.read_rgba(&renderer).expect("readback cached");
    assert_eq!(
        px_at(
            &cached_rgba,
            size.width,
            cell.width + cell.width / 2,
            cell.height / 2
        ),
        [0, 0, 0, 255]
    );

    let g = grids.grids.get_mut(&gid).expect("grid");
    g.revision += 1;
    renderer
        .render(&scene, &grids, off.view())
        .expect("render updated");
    let updated_rgba = off.read_rgba(&renderer).expect("readback updated");
    assert_eq!(
        px_at(
            &updated_rgba,
            size.width,
            cell.width + cell.width / 2,
            cell.height / 2
        ),
        [255, 255, 255, 255]
    );
}

/// Tek hücreye konan geniş harf kesinlikle taşar; italikle aynı yoldan geçer.
#[test]
fn overflowing_glyph_covers_next_cell_but_stays_in_grid() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let cell = renderer.cell_size();
    let size = Size {
        width: 8 * cell.width,
        height: cell.height,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");
    let (gid, mut grids) = make_grid(5, 1, 0x10_10_10, 0xFF_FF_FF);
    let next_bg = 0x00_00_80;
    grids.highlights.insert(
        1,
        HlAttr {
            italic: true,
            ..Default::default()
        },
    );
    grids.highlights.insert(
        2,
        HlAttr {
            bg: Some(next_bg),
            ..Default::default()
        },
    );
    let cells = &mut grids.grids.get_mut(&gid).expect("grid").cells;
    for (col, text, hl) in [(0, "漢", 1), (1, " ", 2), (4, "漢", 1)] {
        cells[col] = GridCell {
            text: text.to_owned(),
            hl,
        };
    }
    let scene = |cursor: bool| {
        let node = |order, draw| RenderNode {
            z: order as i32,
            order,
            clip: full_rect(size),
            draw,
        };
        let mut nodes = vec![
            node(
                0,
                Draw::Fill {
                    rgba: [0.0, 0.0, 0.0, 1.0],
                },
            ),
            node(
                1,
                Draw::Grid {
                    grid: gid,
                    origin: Point::default(),
                },
            ),
        ];
        if cursor {
            nodes.push(node(2, Draw::Cursor { grid: gid }));
        }
        Scene { nodes }
    };
    let mut count = |grids: &Grids, cursor: bool, col: u32, bg: [u8; 4]| {
        renderer
            .render(&scene(cursor), grids, off.view())
            .expect("render");
        let rgba = off.read_rgba(&renderer).expect("readback");
        (0..cell.height)
            .flat_map(|y| (col * cell.width..(col + 1) * cell.width).map(move |x| (x, y)))
            .filter(|(x, y)| px_at(&rgba, size.width, *x, *y) != bg)
            .count()
    };

    let blue = [0, 0, 0x80, 0xFF];
    assert!(count(&grids, false, 1, blue) > 0, "taşan kısım görünmeli");
    assert_eq!(
        count(&grids, false, 5, [0, 0, 0, 0xFF]),
        0,
        "grid dışına taştı"
    );

    // İmleç komşu hücredeyken taşan kısım imlecin üstünde kalır.
    grids.cursor = CursorState {
        grid: Some(gid),
        row: 0,
        col: 1,
        mode: ModeInfo {
            shape: CursorShape::Block,
            percentage: 0,
            attr_id: 0,
        },
        busy: false,
    };
    assert!(count(&grids, true, 1, [0xFF, 0xFF, 0xFF, 0xFF]) > 0);
}

#[test]
fn placeholder_cell_suppresses_glyph_and_embed_clips_to_run() {
    let Some(mut renderer) = make_renderer(wgpu::TextureFormat::Rgba8Unorm) else {
        return;
    };
    let cell = renderer.cell_size();
    let size = Size {
        width: cell.width * 4,
        height: cell.height * 2,
    };
    let off = Offscreen::new(&renderer, size).expect("offscreen");

    let key = ImageKey {
        owner: SurfaceRef {
            id: SurfaceId(91),
            generation: 1,
        },
        part: PartId(0),
    };
    let frame = solid_frame(
        key,
        1,
        cell.width * 2,
        cell.height,
        PixelFormat::Rgba8,
        AlphaMode::Opaque,
        [255, 0, 0, 255],
        vec![],
    );
    renderer.upload(&frame).expect("upload");

    let bg = 0x10_20_30;
    let fg = 0xEE_EE_EE;
    let (gid, mut grids) = make_grid(4, 2, bg, fg);
    let g = grids.grids.get_mut(&gid).expect("grid");
    let mark = nvgui_core::embed::encode(1, 0, 0).expect("mark");
    // Satır 0: normal 'A' (0), bozuk yer tutucu (1), geçerli yer tutucu (2), boş (3).
    // Satır 1: geçerli yer tutucu (0..2), normal boşluk (2..4).
    g.cells[0].text = "A".to_owned();
    g.cells[1].text = "\u{10EEEE}bozuk".to_owned();
    g.cells[2].text = mark.clone();
    g.cells[4].text = mark;
    g.cells[5].text = nvgui_core::embed::encode(1, 0, 1).expect("mark");
    g.revision += 1;

    // İmleç bozuk yer tutucunun üzerindeyken de yer tutucu yazısı çizilmemeli.
    let embed_clip = Rect {
        x: 0.0,
        y: cell.height as f32,
        width: (cell.width * 2) as f32,
        height: cell.height as f32,
    };
    let scene = Scene {
        nodes: vec![
            RenderNode {
                z: 0,
                order: 0,
                clip: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: size.width as f32,
                    height: size.height as f32,
                },
                draw: Draw::Grid {
                    grid: gid,
                    origin: Point::default(),
                },
            },
            RenderNode {
                z: 0,
                order: 1,
                clip: embed_clip,
                draw: Draw::Embed {
                    image: key,
                    transform: SurfaceTransform {
                        origin: Point {
                            x: 0.0,
                            y: cell.height as f32,
                        },
                        scale: 1.0,
                        scroll: Point::default(),
                    },
                },
            },
        ],
    };

    renderer.render(&scene, &grids, off.view()).expect("render");
    let rgba = off.read_rgba(&renderer).expect("readback");
    let bg_px = [0x10, 0x20, 0x30, 0xFF];

    // Yer tutucu hücrelerin tüm pikselleri saf zemin olmalı (tofu/yazı yok).
    for col in [1, 2] {
        for y in 0..cell.height {
            for x in (col * cell.width)..((col + 1) * cell.width) {
                assert_eq!(
                    px_at(&rgba, size.width, x, y),
                    bg_px,
                    "yer tutucu hücrede yazı çizildi: col={col} ({x},{y})"
                );
            }
        }
    }
    // Satır 1, sütun 0..2: Draw::Embed kırmızı çizer.
    assert_eq!(
        px_at(
            &rgba,
            size.width,
            cell.width / 2,
            cell.height + cell.height / 2
        ),
        [255, 0, 0, 255]
    );
    // Satır 1, sütun 2: kırpma dışında, zemin renginde kalır.
    assert_eq!(
        px_at(
            &rgba,
            size.width,
            cell.width * 2 + cell.width / 2,
            cell.height + cell.height / 2
        ),
        bg_px
    );

    // İmleç geçerli yer tutucunun üzerindeyken de yer tutucu yazısı çizilmemeli.
    grids.cursor = CursorState {
        grid: Some(gid),
        row: 0,
        col: 2,
        mode: ModeInfo {
            shape: CursorShape::Block,
            percentage: 0,
            attr_id: 0,
        },
        busy: false,
    };
    let mut cursor_scene = scene;
    cursor_scene.nodes.push(RenderNode {
        z: 1,
        order: 0,
        clip: Rect {
            x: 0.0,
            y: 0.0,
            width: size.width as f32,
            height: size.height as f32,
        },
        draw: Draw::Cursor { grid: gid },
    });
    renderer
        .render(&cursor_scene, &grids, off.view())
        .expect("render cursor");
    let rgba = off.read_rgba(&renderer).expect("readback cursor");
    let cursor_bg = [0xEE, 0xEE, 0xEE, 0xFF];
    for y in 0..cell.height {
        for x in (cell.width * 2)..(cell.width * 3) {
            assert_eq!(
                px_at(&rgba, size.width, x, y),
                cursor_bg,
                "imleç altındaki yer tutucu hücrede yazı çizildi: ({x},{y})"
            );
        }
    }
}
