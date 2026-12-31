//! Görünen bölge ölçekleme, mip alan ortalaması, dama deseni, premultiplied alfa ve PPM çıkışı.

use crate::decode::{RasterImage, SvgDoc};
use crate::view::ImageRect;
use nvgui_core::geometry::Size;
use resvg::tiny_skia;
use std::fs::File;
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Düz koyu gri zemin rengi (opak RGBA8).
pub const BG_COLOR: [u8; 4] = [0x2b, 0x2b, 0x2b, 0xff];
static BACKGROUND: OnceLock<[u8; 4]> = OnceLock::new();

/// Gömülü kullanım: kenarlar ve saydam alanlar bu renkte (dama deseni yok). Süreç başına bir kez.
pub fn set_background(rgb: [u8; 3]) {
    let _ = BACKGROUND.set([rgb[0], rgb[1], rgb[2], 0xff]);
}

fn background() -> [u8; 4] {
    BACKGROUND.get().copied().unwrap_or(BG_COLOR)
}

/// Saydam alan dama deseni koyu karesi.
pub const CHECKER_DARK: [u8; 4] = [0x40, 0x40, 0x40, 0xff];
/// Saydam alan dama deseni açık karesi.
pub const CHECKER_LIGHT: [u8; 4] = [0x60, 0x60, 0x60, 0xff];
/// Dama karesi kenar uzunluğu (ekran pikseli).
pub const CHECKER_SIZE: u32 = 12;
/// Premultiplied mip piramidi oluşturulacak en büyük kaynak RGBA8 boyutu (64 MiB).
const MIP_SOURCE_MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
struct MipLevel {
    width: u32,
    height: u32,
    /// Premultiplied `[pr, pg, pb, pa]` piksel verisi (`f32` yerine `u8`).
    pixels: Vec<u8>,
}

struct MipCache {
    source: Arc<[u8]>,
    width: u32,
    height: u32,
    levels: Vec<MipLevel>,
}

/// Resim ve SVG çizici. Yalnızca aktif resim için tembel mip piramidi tutar.
#[derive(Default)]
pub struct Renderer {
    mip_cache: Option<MipCache>,
}

impl Renderer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear_mip_cache(&mut self) {
        self.mip_cache = None;
    }

    /// Tüm tamponu düz zemin rengiyle (`BG_COLOR`) doldurur.
    pub fn render_blank(&mut self, buf: &mut [u8], size: Size, stride: u32) {
        self.mip_cache = None;
        fill_solid(buf, size.width, size.height, stride, background());
    }

    /// Raster görüntünün yalnızca görünen bölgesini dama deseni üzerine premultiplied çizer.
    pub fn render_raster(
        &mut self,
        img: &RasterImage,
        rect: ImageRect,
        win_size: Size,
        buf: &mut [u8],
        stride: u32,
    ) {
        fill_solid(buf, win_size.width, win_size.height, stride, background());
        let Some((dx0, dy0, dx1, dy1)) = visible_bounds(rect, win_size) else {
            return;
        };

        let scale = rect.scale.max(1e-4);
        let stride_usize = stride as usize;

        if scale > 2.0 {
            // 2x üstü büyütürken nearest neighbor.
            self.draw_nearest(img, rect, dx0, dy0, dx1, dy1, buf, stride_usize);
        } else if scale >= 1.0 {
            // 1.0x ..= 2.0x aralığında premultiplied bilinear (1.0x tam piksel eşleşir).
            draw_bilinear_premul(img, rect, dx0, dy0, dx1, dy1, buf, stride_usize);
        } else {
            // Küçültürken premultiplied alan ortalaması (uygunsa mip zincirinden).
            let use_mips = img.pixels.len() <= MIP_SOURCE_MAX_BYTES && scale <= 0.5;
            if use_mips {
                self.ensure_mips(img);
                if let Some(cache) = self.mip_cache.as_ref()
                    && Arc::ptr_eq(&cache.source, &img.pixels)
                    && cache.width == img.width
                    && cache.height == img.height
                    && !cache.levels.is_empty()
                {
                    let (level, lvl_scale) = pick_mip_level(cache, scale);
                    draw_area_premul_slice(
                        &level.pixels,
                        level.width,
                        level.height,
                        true,
                        rect.origin_x,
                        rect.origin_y,
                        lvl_scale,
                        dx0,
                        dy0,
                        dx1,
                        dy1,
                        buf,
                        stride_usize,
                    );
                    return;
                }
            }
            draw_area_premul_slice(
                &img.pixels,
                img.width,
                img.height,
                false,
                rect.origin_x,
                rect.origin_y,
                scale,
                dx0,
                dy0,
                dx1,
                dy1,
                buf,
                stride_usize,
            );
        }
    }

    /// SVG'yi yalnızca görünen dikdörtgen için hedef ölçekte yeniden rasterize eder.
    pub fn render_svg(
        &mut self,
        svg: &SvgDoc,
        rect: ImageRect,
        win_size: Size,
        buf: &mut [u8],
        stride: u32,
    ) {
        self.mip_cache = None;
        fill_solid(buf, win_size.width, win_size.height, stride, background());
        let Some((dx0, dy0, dx1, dy1)) = visible_bounds(rect, win_size) else {
            return;
        };
        let vis_w = dx1.saturating_sub(dx0);
        let vis_h = dy1.saturating_sub(dy0);
        if vis_w == 0 || vis_h == 0 {
            return;
        }
        let Some(mut pixmap) = tiny_skia::Pixmap::new(vis_w, vis_h) else {
            return;
        };
        let transform = tiny_skia::Transform::from_scale(rect.scale, rect.scale)
            .post_translate(rect.origin_x - dx0 as f32, rect.origin_y - dy0 as f32);
        let _ = catch_unwind(AssertUnwindSafe(|| {
            resvg::render(&svg.tree, transform, &mut pixmap.as_mut());
        }));

        // `tiny_skia::Pixmap` zaten premultiplied RGBA8 üretir.
        let src = pixmap.data();
        let stride_usize = stride as usize;
        let vis_w_usize = vis_w as usize;
        for row in 0..vis_h {
            let y = dy0 + row;
            let Some(dst_row_start) = (y as usize)
                .checked_mul(stride_usize)
                .and_then(|o| o.checked_add(dx0 as usize * 4))
            else {
                break;
            };
            let Some(dst_row_end) = dst_row_start.checked_add(vis_w_usize * 4) else {
                break;
            };
            let Some(dst_row) = buf.get_mut(dst_row_start..dst_row_end) else {
                break;
            };
            let src_off = row as usize * vis_w_usize * 4;
            let Some(src_row) = src.get(src_off..src_off + vis_w_usize * 4) else {
                break;
            };
            for (col, (dpx, spx)) in dst_row
                .chunks_exact_mut(4)
                .zip(src_row.chunks_exact(4))
                .enumerate()
            {
                let x = dx0 + col as u32;
                let bg = checker_color(x, y, rect.origin_x, rect.origin_y);
                let out = composite_premul_over([spx[0], spx[1], spx[2], spx[3]], bg);
                dpx.copy_from_slice(&out);
            }
        }
    }

    fn ensure_mips(&mut self, img: &RasterImage) {
        if let Some(cache) = self.mip_cache.as_ref()
            && Arc::ptr_eq(&cache.source, &img.pixels)
            && cache.width == img.width
            && cache.height == img.height
        {
            return;
        }
        let mut levels: Vec<MipLevel> = Vec::new();
        let mut prev_w = img.width;
        let mut prev_h = img.height;
        let mut first = true;

        while prev_w > 1 && prev_h > 1 {
            let next_w = (prev_w / 2).max(1);
            let next_h = (prev_h / 2).max(1);
            let mut next_px = vec![0u8; next_w as usize * next_h as usize * 4];
            let (prev_slice, prev_premul) = if first {
                (&*img.pixels, false)
            } else {
                (
                    levels
                        .last()
                        .unwrap_or_else(|| unreachable!())
                        .pixels
                        .as_slice(),
                    true,
                )
            };

            for ny in 0..next_h {
                let sy0 = ny * 2;
                let sy1 = (sy0 + 1).min(prev_h - 1);
                for nx in 0..next_w {
                    let sx0 = nx * 2;
                    let sx1 = (sx0 + 1).min(prev_w - 1);
                    let mut sr = 0u32;
                    let mut sg = 0u32;
                    let mut sb = 0u32;
                    let mut sa = 0u32;
                    for sy in [sy0, sy1] {
                        for sx in [sx0, sx1] {
                            let off = (sy as usize * prev_w as usize + sx as usize) * 4;
                            let p = if prev_premul {
                                [
                                    prev_slice[off],
                                    prev_slice[off + 1],
                                    prev_slice[off + 2],
                                    prev_slice[off + 3],
                                ]
                            } else {
                                premul_u8([
                                    prev_slice[off],
                                    prev_slice[off + 1],
                                    prev_slice[off + 2],
                                    prev_slice[off + 3],
                                ])
                            };
                            sr += u32::from(p[0]);
                            sg += u32::from(p[1]);
                            sb += u32::from(p[2]);
                            sa += u32::from(p[3]);
                        }
                    }
                    let dst_off = (ny as usize * next_w as usize + nx as usize) * 4;
                    next_px[dst_off] = ((sr + 2) / 4) as u8;
                    next_px[dst_off + 1] = ((sg + 2) / 4) as u8;
                    next_px[dst_off + 2] = ((sb + 2) / 4) as u8;
                    next_px[dst_off + 3] = ((sa + 2) / 4) as u8;
                }
            }

            levels.push(MipLevel {
                width: next_w,
                height: next_h,
                pixels: next_px,
            });
            prev_w = next_w;
            prev_h = next_h;
            first = false;
        }

        self.mip_cache = Some(MipCache {
            source: Arc::clone(&img.pixels),
            width: img.width,
            height: img.height,
            levels,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_nearest(
        &self,
        img: &RasterImage,
        rect: ImageRect,
        dx0: u32,
        dy0: u32,
        dx1: u32,
        dy1: u32,
        buf: &mut [u8],
        stride: usize,
    ) {
        let src = &img.pixels;
        let sw = img.width as usize;
        let sh = img.height as usize;
        let inv_scale = 1.0 / rect.scale.max(1e-4);

        for y in dy0..dy1 {
            let sy_f = (y as f32 + 0.5 - rect.origin_y) * inv_scale;
            let sy = (sy_f.floor().clamp(0.0, (sh - 1) as f32)) as usize;
            let Some(row_start) = (y as usize)
                .checked_mul(stride)
                .and_then(|o| o.checked_add(dx0 as usize * 4))
            else {
                break;
            };
            let row_bytes = (dx1 - dx0) as usize * 4;
            let Some(dst_row) = buf.get_mut(row_start..row_start + row_bytes) else {
                break;
            };
            let src_row_off = sy * sw * 4;
            for (i, dpx) in dst_row.chunks_exact_mut(4).enumerate() {
                let x = dx0 + i as u32;
                let sx_f = (x as f32 + 0.5 - rect.origin_x) * inv_scale;
                let sx = (sx_f.floor().clamp(0.0, (sw - 1) as f32)) as usize;
                let off = src_row_off + sx * 4;
                let bg = checker_color(x, y, rect.origin_x, rect.origin_y);
                let p = premul_u8([src[off], src[off + 1], src[off + 2], src[off + 3]]);
                dpx.copy_from_slice(&composite_premul_over(p, bg));
            }
        }
    }
}

fn pick_mip_level(cache: &MipCache, scale: f32) -> (&MipLevel, f32) {
    let mut best_idx = 0usize;
    for (idx, level) in cache.levels.iter().enumerate() {
        let lvl_scale = scale * (cache.width as f32 / level.width as f32);
        if lvl_scale <= 1.05 {
            best_idx = idx;
        } else {
            break;
        }
    }
    let level = &cache.levels[best_idx];
    let lvl_scale = scale * (cache.width as f32 / level.width as f32);
    (level, lvl_scale)
}

#[allow(clippy::too_many_arguments)]
fn draw_bilinear_premul(
    img: &RasterImage,
    rect: ImageRect,
    dx0: u32,
    dy0: u32,
    dx1: u32,
    dy1: u32,
    buf: &mut [u8],
    stride: usize,
) {
    let src = &img.pixels;
    let sw = img.width as usize;
    let sh = img.height as usize;
    let max_sx = (sw - 1) as isize;
    let max_sy = (sh - 1) as isize;
    let inv_scale = 1.0 / rect.scale.max(1e-4);

    for y in dy0..dy1 {
        let fy = (y as f32 + 0.5 - rect.origin_y) * inv_scale - 0.5;
        let y0 = fy.floor() as isize;
        let ty = fy - y0 as f32;
        let ry0 = y0.clamp(0, max_sy) as usize;
        let ry1 = (y0 + 1).clamp(0, max_sy) as usize;

        let Some(row_start) = (y as usize)
            .checked_mul(stride)
            .and_then(|o| o.checked_add(dx0 as usize * 4))
        else {
            break;
        };
        let row_bytes = (dx1 - dx0) as usize * 4;
        let Some(dst_row) = buf.get_mut(row_start..row_start + row_bytes) else {
            break;
        };

        for (i, dpx) in dst_row.chunks_exact_mut(4).enumerate() {
            let x = dx0 + i as u32;
            let fx = (x as f32 + 0.5 - rect.origin_x) * inv_scale - 0.5;
            let x0 = fx.floor() as isize;
            let tx = fx - x0 as f32;
            let rx0 = x0.clamp(0, max_sx) as usize;
            let rx1 = (x0 + 1).clamp(0, max_sx) as usize;

            let p00 = read_premul_f32(src, sw, rx0, ry0);
            let p10 = read_premul_f32(src, sw, rx1, ry0);
            let p01 = read_premul_f32(src, sw, rx0, ry1);
            let p11 = read_premul_f32(src, sw, rx1, ry1);

            let w00 = (1.0 - tx) * (1.0 - ty);
            let w10 = tx * (1.0 - ty);
            let w01 = (1.0 - tx) * ty;
            let w11 = tx * ty;

            let pr = p00[0] * w00 + p10[0] * w10 + p01[0] * w01 + p11[0] * w11;
            let pg = p00[1] * w00 + p10[1] * w10 + p01[1] * w01 + p11[1] * w11;
            let pb = p00[2] * w00 + p10[2] * w10 + p01[2] * w01 + p11[2] * w11;
            let pa = p00[3] * w00 + p10[3] * w10 + p01[3] * w01 + p11[3] * w11;

            let p = [
                pr.round().clamp(0.0, 255.0) as u8,
                pg.round().clamp(0.0, 255.0) as u8,
                pb.round().clamp(0.0, 255.0) as u8,
                pa.round().clamp(0.0, 255.0) as u8,
            ];
            let bg = checker_color(x, y, rect.origin_x, rect.origin_y);
            dpx.copy_from_slice(&composite_premul_over(p, bg));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_area_premul_slice(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_is_premul: bool,
    origin_x: f32,
    origin_y: f32,
    scale: f32,
    dx0: u32,
    dy0: u32,
    dx1: u32,
    dy1: u32,
    buf: &mut [u8],
    stride: usize,
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let inv_scale = 1.0 / scale.max(1e-4);

    for y in dy0..dy1 {
        let fy0 = ((y as f32 - origin_y) * inv_scale).clamp(0.0, sh as f32);
        let fy1 = ((y as f32 + 1.0 - origin_y) * inv_scale).clamp(0.0, sh as f32);
        let sy0 = (fy0.floor() as usize).min(sh - 1);
        let sy1 = (fy1.ceil() as usize).clamp(sy0 + 1, sh);
        let y_step = ((sy1 - sy0) / 8).max(1);

        let Some(row_start) = (y as usize)
            .checked_mul(stride)
            .and_then(|o| o.checked_add(dx0 as usize * 4))
        else {
            break;
        };
        let row_bytes = (dx1 - dx0) as usize * 4;
        let Some(dst_row) = buf.get_mut(row_start..row_start + row_bytes) else {
            break;
        };

        for (i, dpx) in dst_row.chunks_exact_mut(4).enumerate() {
            let x = dx0 + i as u32;
            let fx0 = ((x as f32 - origin_x) * inv_scale).clamp(0.0, sw as f32);
            let fx1 = ((x as f32 + 1.0 - origin_x) * inv_scale).clamp(0.0, sw as f32);
            let sx0 = (fx0.floor() as usize).min(sw - 1);
            let sx1 = (fx1.ceil() as usize).clamp(sx0 + 1, sw);
            let x_step = ((sx1 - sx0) / 8).max(1);

            let mut sr = 0.0f32;
            let mut sg = 0.0f32;
            let mut sb = 0.0f32;
            let mut sa = 0.0f32;
            let mut wsum = 0.0f32;

            let mut sy = sy0;
            while sy < sy1 {
                let wy = if y_step == 1 {
                    let top = (sy as f32).max(fy0);
                    let bot = ((sy + 1) as f32).min(fy1);
                    (bot - top).max(0.0)
                } else {
                    1.0
                };
                if wy > 0.0 {
                    let row_off = sy * sw * 4;
                    let mut sx = sx0;
                    while sx < sx1 {
                        let wx = if x_step == 1 {
                            let left = (sx as f32).max(fx0);
                            let right = ((sx + 1) as f32).min(fx1);
                            (right - left).max(0.0)
                        } else {
                            1.0
                        };
                        let w = wx * wy;
                        if w > 0.0 {
                            let off = row_off + sx * 4;
                            let p = if src_is_premul {
                                [src[off], src[off + 1], src[off + 2], src[off + 3]]
                            } else {
                                premul_u8([src[off], src[off + 1], src[off + 2], src[off + 3]])
                            };
                            sr += f32::from(p[0]) * w;
                            sg += f32::from(p[1]) * w;
                            sb += f32::from(p[2]) * w;
                            sa += f32::from(p[3]) * w;
                            wsum += w;
                        }
                        sx += x_step;
                    }
                }
                sy += y_step;
            }

            let p = if wsum > 0.0 {
                [
                    (sr / wsum).round().clamp(0.0, 255.0) as u8,
                    (sg / wsum).round().clamp(0.0, 255.0) as u8,
                    (sb / wsum).round().clamp(0.0, 255.0) as u8,
                    (sa / wsum).round().clamp(0.0, 255.0) as u8,
                ]
            } else {
                [0, 0, 0, 0]
            };
            let bg = checker_color(x, y, origin_x, origin_y);
            dpx.copy_from_slice(&composite_premul_over(p, bg));
        }
    }
}

fn visible_bounds(rect: ImageRect, win_size: Size) -> Option<(u32, u32, u32, u32)> {
    let x0 = rect.origin_x.floor().max(0.0) as u32;
    let y0 = rect.origin_y.floor().max(0.0) as u32;
    let x1 = (rect.origin_x + rect.drawn_w)
        .ceil()
        .clamp(0.0, win_size.width as f32) as u32;
    let y1 = (rect.origin_y + rect.drawn_h)
        .ceil()
        .clamp(0.0, win_size.height as f32) as u32;
    if x0 >= x1 || y0 >= y1 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

#[inline]
fn premul_u8(rgba: [u8; 4]) -> [u8; 4] {
    let a = u32::from(rgba[3]);
    if a == 255 {
        return rgba;
    }
    if a == 0 {
        return [0, 0, 0, 0];
    }
    [
        ((u32::from(rgba[0]) * a + 127) / 255) as u8,
        ((u32::from(rgba[1]) * a + 127) / 255) as u8,
        ((u32::from(rgba[2]) * a + 127) / 255) as u8,
        rgba[3],
    ]
}

#[inline]
fn read_premul_f32(src: &[u8], width: usize, x: usize, y: usize) -> [f32; 4] {
    let off = (y * width + x) * 4;
    let p = premul_u8([src[off], src[off + 1], src[off + 2], src[off + 3]]);
    [
        f32::from(p[0]),
        f32::from(p[1]),
        f32::from(p[2]),
        f32::from(p[3]),
    ]
}

#[inline]
fn checker_color(screen_x: u32, screen_y: u32, origin_x: f32, origin_y: f32) -> [u8; 4] {
    if let Some(color) = BACKGROUND.get() {
        return *color;
    }
    let lx = ((screen_x as f32 - origin_x).max(0.0) as u32) / CHECKER_SIZE;
    let ly = ((screen_y as f32 - origin_y).max(0.0) as u32) / CHECKER_SIZE;
    if (lx + ly) & 1 == 0 {
        CHECKER_LIGHT
    } else {
        CHECKER_DARK
    }
}

#[inline]
pub fn composite_premul_over(src_premul: [u8; 4], bg_opaque: [u8; 4]) -> [u8; 4] {
    let sa = u32::from(src_premul[3]);
    if sa == 255 {
        return [src_premul[0], src_premul[1], src_premul[2], 255];
    }
    if sa == 0 {
        return bg_opaque;
    }
    let inv_a = 255 - sa;
    [
        (u32::from(src_premul[0]) + (u32::from(bg_opaque[0]) * inv_a + 127) / 255).min(255) as u8,
        (u32::from(src_premul[1]) + (u32::from(bg_opaque[1]) * inv_a + 127) / 255).min(255) as u8,
        (u32::from(src_premul[2]) + (u32::from(bg_opaque[2]) * inv_a + 127) / 255).min(255) as u8,
        255,
    ]
}

fn fill_solid(buf: &mut [u8], w: u32, h: u32, stride: u32, color: [u8; 4]) {
    let row_bytes = w as usize * 4;
    let stride_usize = stride as usize;
    for y in 0..h as usize {
        let Some(start) = y.checked_mul(stride_usize) else {
            break;
        };
        let Some(end) = start.checked_add(row_bytes) else {
            break;
        };
        let Some(row) = buf.get_mut(start..end) else {
            break;
        };
        for px in row.chunks_exact_mut(4) {
            px.copy_from_slice(&color);
        }
    }
}

/// Opak RGBA8 tamponunu ikili PPM (`P6`) dosyasına yazar.
pub fn write_ppm(path: &Path, rgba: &[u8], width: u32, height: u32) -> io::Result<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "boyut taşması"))?;
    if rgba.len() < expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "piksel tamponu beklenenden kısa",
        ));
    }
    let mut file = File::create(path)?;
    writeln!(file, "P6\n{width} {height}\n255")?;
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for px in rgba[..expected].chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    file.write_all(&rgb)
}
