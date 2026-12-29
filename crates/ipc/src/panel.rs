//! Yalnızca girdi veya boyut değiştiğinde çizilen canvas'lar için ortak döngü.
use crate::client::{CanvasClient, ClientError, Event};
use nvgui_core::{
    frame::{AlphaMode, PixelFormat},
    geometry::{PixelRect, Size},
};
use std::time::Duration;

pub trait Panel {
    fn input(&mut self, event: Event, client: &mut CanvasClient) -> Result<bool, ClientError>;
    fn prepare(&mut self, size: Size, client: &mut CanvasClient) -> Result<(), ClientError>;
    fn draw(&self, size: Size, stride: u32, pixels: &mut [u8]);
}

pub fn run(mut panel: impl Panel) -> Result<(), ClientError> {
    let mut client = CanvasClient::connect_from_env()?;
    let mut visible = true;
    let mut size = None;
    let mut configured = None;
    let mut dirty = false;
    loop {
        let mut event =
            client.poll_event((dirty && visible && size.is_some()).then_some(Duration::ZERO))?;
        // Fare hareketleri çizimi geride bırakmasın.
        for index in 0..128 {
            match event {
                Some(Event::Closed) => return Ok(()),
                Some(Event::Visible(v)) => {
                    visible = v;
                    dirty |= v;
                }
                Some(Event::Resized { size: s, .. }) => {
                    size = Some(Size {
                        width: s.width.clamp(1, crate::shm::MAX_DIM),
                        height: s.height.clamp(1, crate::shm::MAX_DIM),
                    });
                    dirty = true;
                }
                Some(e) => dirty |= panel.input(e, &mut client)?,
                None => break,
            }
            if index == 127 {
                break;
            }
            event = client.poll_event(Some(Duration::ZERO))?;
        }
        if let Some(s) = size
            && dirty
            && visible
        {
            if configured != size {
                client.configure(s.width, s.height, PixelFormat::Rgba8, AlphaMode::Opaque, 2)?;
                configured = size;
            }
            panel.prepare(s, &mut client)?;
            let Some(mut frame) = client.acquire(Some(Duration::from_secs(1)))? else {
                continue;
            };
            let stride = frame.stride();
            panel.draw(s, stride, frame.pixels_mut());
            frame.present(vec![PixelRect {
                x: 0,
                y: 0,
                width: s.width,
                height: s.height,
            }])?;
            dirty = false;
        }
    }
}
