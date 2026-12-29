//! wgpu kaynaklarının tek sahibi. Yalnızca `Scene`, `Grids` ve `CpuFrame` tüketir;
//! Neovim veya Wayland tipi görmez. Ana/render thread'inde yaşar.

use nvgui_core::{
    frame::{CpuFrame, DmabufFrame},
    geometry::Size,
    grid::Grids,
    id::SurfaceRef,
    scene::Scene,
};

mod atlas;
mod boxdraw;
mod cells;
mod colr;
mod device;
mod dmabuf;
mod emoji;
mod fontcache;
mod offscreen;
mod preload;
mod quad;
mod renderer;
mod text;
mod upload;

#[cfg(test)]
mod tests;

pub use device::{Options, SurfaceFrame, WindowSurface};
pub use offscreen::Offscreen;
pub use preload::{limit_drivers, preload_gpu};
pub use renderer::WgpuRenderer;
pub use text::preload_fonts;
pub use wgpu::TextureFormat;

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("uygun GPU adaptörü yok: {0}")]
    NoAdapter(String),
    #[error("GPU aygıtı kayboldu")]
    DeviceLost,
    /// Tek surface'i Failed yapar, oturumu kapatmaz.
    #[error("texture sınırı aşıldı: {0:?}")]
    TooLarge(Size),
    #[error("geçersiz piksel yerleşimi: {0}")]
    InvalidLayout(String),
}

/// Aynı renderer pencereye (yerel) ve offscreen texture'a (headless) çizer.
pub trait Renderer {
    fn upload(&mut self, frame: &CpuFrame) -> Result<(), GpuError>;
    /// İstemcinin GPU belleğindeki kareyi CPU'ya uğramadan kopyalar.
    fn upload_dmabuf(&mut self, frame: &DmabufFrame) -> Result<(), GpuError>;
    fn render(
        &mut self,
        scene: &Scene,
        grids: &Grids,
        target: &wgpu::TextureView,
    ) -> Result<(), GpuError>;
    /// Fiziksel piksel hücre boyutu; ölçek veya font değişince değişir.
    fn cell_size(&self) -> Size;
    fn release(&mut self, surface: SurfaceRef);
    /// `from` görüntülerini kopyalamadan `to`ya verir.
    fn rekey(&mut self, from: SurfaceRef, to: SurfaceRef);
}
