//! Canvas RGBA8 üçgen üreticisi.
//!
//! `NVGUI_CANVAS_SOCKET` üzerinden oturuma bağlanır, pencere boyutunu dinler ve
//! siyah opak zemin üzerine üst orta kırmızı, sol alt yeşil, sağ alt mavi köşeli
//! barycentric interpolasyonlu bir üçgen çizer. `--spin` verilirse 60 fps döner.

use nvgui_core::{
    frame::{AlphaMode, PixelFormat},
    geometry::{PixelRect, Size},
};
use nvgui_ipc::client::{CanvasClient, ClientError, Event};
use nvgui_ipc::shm::MAX_DIM;
use std::env;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const DEFAULT_SIZE: Size = Size {
    width: 512,
    height: 512,
};
const FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);
const SPIN_RAD_PER_SEC: f32 = 1.2;
const SLOTS: u32 = 2;

/// Siyah opak zemin üzerine barycentric interpolasyonlu RGBA8 üçgen çizer.
///
/// `angle == 0.0` iken köşeler:
/// - üst orta: saf kırmızı (`[255, 0, 0, 255]`)
/// - sol alt: saf yeşil (`[0, 255, 0, 255]`)
/// - sağ alt: saf mavi (`[0, 0, 255, 255]`)
pub fn draw(buf: &mut [u8], w: u32, h: u32, stride: u32, angle: f32) {
    if w == 0 || h == 0 {
        return;
    }
    let row_bytes = match (w as usize).checked_mul(4) {
        Some(b) => b,
        None => return,
    };
    let stride_usize = stride as usize;
    if stride_usize < row_bytes {
        return;
    }

    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = (w.min(h) as f32) * 0.42;

    let a0 = -FRAC_PI_2 + angle;
    let a1 = a0 - TAU / 3.0;
    let a2 = a0 + TAU / 3.0;

    let v0 = (cx + r * a0.cos(), cy + r * a0.sin());
    let v1 = (cx + r * a1.cos(), cy + r * a1.sin());
    let v2 = (cx + r * a2.cos(), cy + r * a2.sin());

    let denom = (v1.1 - v2.1) * (v0.0 - v2.0) + (v2.0 - v1.0) * (v0.1 - v2.1);
    let has_area = denom.abs() > 1e-6;

    for y in 0..h {
        let Some(row_start) = (y as usize).checked_mul(stride_usize) else {
            break;
        };
        let Some(row_end) = row_start.checked_add(row_bytes) else {
            break;
        };
        let Some(row) = buf.get_mut(row_start..row_end) else {
            break;
        };
        let py = y as f32 + 0.5;

        for (x, px_bytes) in row.chunks_exact_mut(4).enumerate() {
            let px = x as f32 + 0.5;
            if has_area {
                let l0 = ((v1.1 - v2.1) * (px - v2.0) + (v2.0 - v1.0) * (py - v2.1)) / denom;
                let l1 = ((v2.1 - v0.1) * (px - v2.0) + (v0.0 - v2.0) * (py - v2.1)) / denom;
                let l2 = 1.0 - l0 - l1;
                if l0 >= 0.0 && l1 >= 0.0 && l2 >= 0.0 {
                    px_bytes[0] = (l0 * 255.0).round().clamp(0.0, 255.0) as u8;
                    px_bytes[1] = (l1 * 255.0).round().clamp(0.0, 255.0) as u8;
                    px_bytes[2] = (l2 * 255.0).round().clamp(0.0, 255.0) as u8;
                    px_bytes[3] = 255;
                    continue;
                }
            }
            px_bytes.copy_from_slice(&[0, 0, 0, 255]);
        }
    }
}

fn clamp_size(size: Size) -> Size {
    Size {
        width: size.width.clamp(1, MAX_DIM),
        height: size.height.clamp(1, MAX_DIM),
    }
}

fn render_once(client: &mut CanvasClient, size: Size, angle: f32) -> Result<bool, ClientError> {
    let Some(mut frame) = client.acquire(Some(Duration::from_secs(2)))? else {
        return Ok(false);
    };
    let stride = frame.stride();
    draw(frame.pixels_mut(), size.width, size.height, stride, angle);
    frame.present(vec![PixelRect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    }])?;
    Ok(true)
}

fn run(spin: bool) -> Result<(), ClientError> {
    let mut client = CanvasClient::connect_from_env()?;
    let mut size = DEFAULT_SIZE;
    let mut visible = true;
    let mut angle = 0.0f32;
    let mut dirty = true;

    // İlk Resized olayı kısa sürede gelirse doğrudan o boyutta configure et.
    let init_deadline = Instant::now() + Duration::from_millis(100);
    while Instant::now() < init_deadline {
        let rem = init_deadline.saturating_duration_since(Instant::now());
        match client.poll_event(Some(rem))? {
            Some(Event::Resized { size: s, .. }) => {
                size = clamp_size(s);
                break;
            }
            Some(Event::Visible(v)) => visible = v,
            Some(Event::Closed) => return Ok(()),
            Some(_) => {}
            None => break,
        }
    }

    client.configure(
        size.width,
        size.height,
        PixelFormat::Rgba8,
        AlphaMode::Opaque,
        SLOTS,
    )?;

    let mut next_tick = Instant::now();
    let start = Instant::now();

    loop {
        if dirty && visible {
            if spin {
                angle = start.elapsed().as_secs_f32() * SPIN_RAD_PER_SEC;
            }
            match render_once(&mut client, size, angle) {
                Ok(true) => {
                    dirty = false;
                    next_tick = Instant::now() + FRAME_INTERVAL;
                }
                Ok(false) => {}
                Err(ClientError::Closed) => return Ok(()),
                Err(e) => return Err(e),
            }
        }

        let wait = if spin && visible {
            Some(next_tick.saturating_duration_since(Instant::now()))
        } else {
            None
        };

        match client.poll_event(wait)? {
            Some(Event::Resized { size: new_size, .. }) => {
                let clamped = clamp_size(new_size);
                if clamped != size {
                    size = clamped;
                    client.configure(
                        size.width,
                        size.height,
                        PixelFormat::Rgba8,
                        AlphaMode::Opaque,
                        SLOTS,
                    )?;
                }
                dirty = true;
            }
            Some(Event::Visible(v)) => {
                visible = v;
                if visible {
                    dirty = true;
                }
            }
            Some(Event::Closed) => return Ok(()),
            Some(Event::Message(_) | Event::Viewport(_) | Event::Click { .. } | Event::Key(_)) => {}
            None => {
                if spin && visible {
                    dirty = true;
                }
            }
        }
    }
}

fn main() -> ExitCode {
    let spin = env::args().skip(1).any(|arg| arg == "--spin");
    match run(spin) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nvgui-canvas-triangle: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(buf: &[u8], stride: u32, x: u32, y: u32) -> [u8; 4] {
        let off = y as usize * stride as usize + x as usize * 4;
        [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]
    }

    #[test]
    fn triangle_vertices_background_and_center() {
        let w = 200u32;
        let h = 200u32;
        let stride = w * 4;
        let mut buf = vec![123u8; (stride * h) as usize];

        draw(&mut buf, w, h, stride, 0.0);

        // Köşeler opak siyah zemin.
        assert_eq!(px(&buf, stride, 0, 0), [0, 0, 0, 255]);
        assert_eq!(px(&buf, stride, w - 1, 0), [0, 0, 0, 255]);
        assert_eq!(px(&buf, stride, 0, h - 1), [0, 0, 0, 255]);
        assert_eq!(px(&buf, stride, w - 1, h - 1), [0, 0, 0, 255]);

        // Tüm pikseller opak olmalı.
        for chunk in buf.chunks_exact(4) {
            assert_eq!(chunk[3], 255);
        }

        // Üst orta kırmızıya, sol alt yeşile, sağ alt maviye baskın olmalı.
        let r = (w.min(h) as f32) * 0.42;
        let top = px(&buf, stride, w / 2, (h as f32 * 0.5 - r + 4.0) as u32);
        assert!(top[0] > 200 && top[1] < 40 && top[2] < 40, "top={top:?}");

        let left = px(
            &buf,
            stride,
            (w as f32 * 0.5 - r * 0.866 + 5.0) as u32,
            (h as f32 * 0.5 + r * 0.5 - 3.0) as u32,
        );
        assert!(
            left[1] > 200 && left[0] < 40 && left[2] < 40,
            "left={left:?}"
        );

        let right = px(
            &buf,
            stride,
            (w as f32 * 0.5 + r * 0.866 - 5.0) as u32,
            (h as f32 * 0.5 + r * 0.5 - 3.0) as u32,
        );
        assert!(
            right[2] > 200 && right[0] < 40 && right[1] < 40,
            "right={right:?}"
        );

        // Merkez üç rengin eşit karışımı (~85, 85, 85).
        let center = px(&buf, stride, w / 2, h / 2);
        for c in &center[..3] {
            assert!((78..=92).contains(c), "center={center:?}");
        }
    }

    #[test]
    fn rotation_and_padded_stride() {
        let w = 64u32;
        let h = 64u32;
        let stride = w * 4 + 16;
        let mut a = vec![0xAAu8; (stride * h) as usize];
        let mut b = vec![0xAAu8; (stride * h) as usize];

        draw(&mut a, w, h, stride, 0.0);
        draw(&mut b, w, h, stride, 0.8);

        assert_ne!(a, b);
        for y in 0..h as usize {
            let pad_start = y * stride as usize + (w * 4) as usize;
            let pad_end = pad_start + 16;
            assert!(a[pad_start..pad_end].iter().all(|&byte| byte == 0xAA));
        }
    }

    #[test]
    fn degenerate_sizes_do_not_panic() {
        let mut empty = [];
        draw(&mut empty, 0, 0, 0, 0.0);
        let mut one = [0u8; 4];
        draw(&mut one, 1, 1, 4, 0.0);
        assert_eq!(one[3], 255);
    }
}
