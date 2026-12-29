use nvgui_core::{geometry::Size, router::BTN_LEFT};
use nvgui_ipc::{
    client::{CanvasClient, ClientError, Event},
    panel::{self, Panel},
};

type Color = [f32; 4];
const EDGE: f32 = 0.80;

fn rgb([h, s, v, _]: Color) -> [f32; 3] {
    [5., 3., 1.].map(|offset| {
        let k = (offset + h * 6.) % 6.;
        v * (1. - s * k.min(4. - k).clamp(0., 1.))
    })
}
fn over(c: Color, check: f32) -> [u8; 4] {
    let [r, g, b] = rgb(c).map(|x| ((x * c[3] + check * (1. - c[3])) * 255.).round() as u8);
    [r, g, b, 255]
}

#[derive(Clone, Copy)]
enum Zone {
    Square,
    Hue,
    Alpha,
}
struct Picker {
    old: Color,
    now: Color,
    zone: Option<Zone>,
    pending: Option<(u8, f32, f32)>,
}
impl Picker {
    fn pointer(&mut self, u: f32, v: f32, press: bool) {
        if press {
            self.zone = match (u < EDGE, v < EDGE) {
                (true, true) => Some(Zone::Square),
                (true, false) => Some(Zone::Alpha),
                (false, true) => Some(Zone::Hue),
                _ => None,
            };
        }
        let x = (u / EDGE).clamp(0., 1.);
        let y = (v / EDGE).clamp(0., 1.);
        self.pending = self.zone.map(|z| match z {
            Zone::Square => (1, x, 1. - y),
            Zone::Hue => (2, y, 0.),
            Zone::Alpha => (3, x, 0.),
        });
    }
    fn pixel(&self, size: Size, x: u32, y: u32) -> [u8; 4] {
        let w = size.width as f32 * EDGE;
        let h = size.height as f32 * EDGE;
        let u = x as f32 / w;
        let v = y as f32 / h;
        let check = if (x / 8 + y / 8).is_multiple_of(2) {
            0.75
        } else {
            0.47
        };
        let [hue, s, b, _] = self.now;
        let (color, distance) = match (u < 1., v < 1.) {
            (true, true) => (
                [hue, u, 1. - v, 1.],
                (((u - s) * w).hypot((v - 1. + b) * h) - 6.).abs(),
            ),
            (false, true) => ([v, 1., 1., 1.], (v - hue).abs() * h),
            (true, false) => ([hue, s, b, u], (u - self.now[3]).abs() * w),
            _ => return over(if u < 1.125 { self.old } else { self.now }, check),
        };
        if distance < 1. {
            [255; 4]
        } else if distance < 2. {
            [0, 0, 0, 255]
        } else {
            over(color, check)
        }
    }
}

impl Panel for Picker {
    fn input(&mut self, event: Event, _: &mut CanvasClient) -> Result<bool, ClientError> {
        match event {
            Event::Message(data) => {
                if let Ok(c) = serde_json::from_slice::<Color>(&data)
                    && c.iter().all(|v| (0.0..=1.0).contains(v))
                {
                    self.now = c;
                    return Ok(true);
                }
            }
            Event::Click { u, v, button } if button == 0 || button == BTN_LEFT => {
                self.pointer(u, v, button == BTN_LEFT);
                return Ok(self.pending.is_some());
            }
            _ => {}
        }
        Ok(false)
    }
    fn prepare(&mut self, _: Size, client: &mut CanvasClient) -> Result<(), ClientError> {
        if let Some((zone, u, v)) = self.pending.take() {
            client.send_message(format!("[{zone},{u},{v}]").as_bytes())?;
        }
        Ok(())
    }
    fn draw(&self, size: Size, stride: u32, pixels: &mut [u8]) {
        for (y, row) in pixels.chunks_exact_mut(stride as usize).enumerate() {
            for (x, pixel) in row
                .chunks_exact_mut(4)
                .take(size.width as usize)
                .enumerate()
            {
                pixel.copy_from_slice(&self.pixel(size, x as u32, y as u32));
            }
        }
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let old: Color = serde_json::from_str(&std::env::args().nth(1).ok_or("Renk gerekli")?)?;
    panel::run(Picker {
        old,
        now: old,
        zone: None,
        pending: None,
    })?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panel_pixels_and_drag() {
        let mut p = Picker {
            old: [0., 1., 1., 1.],
            now: [0.5, 1., 1., 1.],
            zone: None,
            pending: None,
        };
        let size = Size {
            width: 300,
            height: 300,
        };
        assert_eq!(p.pixel(size, 250, 260), [255, 0, 0, 255]);
        assert_eq!(p.pixel(size, 290, 260), [0, 255, 255, 255]);
        assert_eq!(p.pixel(size, 0, 0), [255; 4]);
        assert_ne!(p.pixel(size, 0, 256), p.pixel(size, 0, 264));
        assert_eq!(p.pixel(size, 250, 0), [255, 0, 0, 255]);
        p.pointer(0.1, 0.9, true);
        p.pointer(1., 0.3, false);
        assert_eq!(p.pending, Some((3, 1., 0.)));
        p.pointer(0.9, 0.4, true);
        assert_eq!(p.pending, Some((2, 0.5, 0.)));
        p.pointer(0.4, 0.2, true);
        assert_eq!(p.pending, Some((1, 0.5, 0.75)));
    }
}
