//! Oturum motoru. Grid'lerin, surface tablosunun, sahnenin ve girdi yönlendiricinin
//! tek sahibi. Winit'i, SSH'ı ve süreç giriş noktalarını bilmez.
//!
//! Yerel pencere ve headless sunucu aynı `Session`'ı sürer.

use nvgui_core::{input::PlatformEvent, scene::Scene};
use nvgui_nvim::NvimEvent;
use nvgui_wayland::WaylandEvent;
use std::time::Instant;

mod canvas;
pub mod crash;
mod reports;
mod session;

#[cfg(test)]
mod tests;

pub use nvgui_gpu::{
    GpuError, Offscreen, TextureFormat, limit_drivers, preload_fonts, preload_gpu,
};
pub use nvgui_nvim::Endpoint;
pub use session::{NvimStartup, Session, SessionConfig, Waker};

#[derive(Debug)]
pub enum SessionEvent {
    Nvim(NvimEvent),
    Wayland(WaylandEvent),
    Platform(PlatformEvent),
    /// Sunum tamamlandı: yerelde present, uzakta presenter'ın FrameDone'ı.
    Presented,
    Timer,
}

/// Grafik UI'ın nvim'e bağlılık durumu (docs/ARCHITECTURE.md §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiOwnership {
    Graphical,
    /// Bir TTY bağlı: grafik UI detach, uygulamalar askıda ama canlı.
    Tty,
}

/// Ön yüzlerin (yerel pencere, headless sunucu) kullandığı sınır.
pub trait Engine {
    /// Bloklamaz; yeniden çizim gerekiyorsa `true` döner.
    fn dispatch(&mut self, event: SessionEvent) -> bool;
    fn scene(&self) -> &Scene;
    fn next_deadline(&self) -> Option<Instant>;
}
