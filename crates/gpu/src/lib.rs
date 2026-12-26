//! wgpu kaynaklarının tek sahibi. Yalnızca `Scene`, `Grids` ve `CpuFrame` tüketir;
//! Neovim veya Wayland tipi görmez. Ana/render thread'inde yaşar.

use nvgui_core::{frame::CpuFrame, geometry::Size, grid::Grids, id::SurfaceRef, scene::Scene};

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("uygun GPU adaptörü yok: {0}")]
    NoAdapter(String),
    #[error("GPU aygıtı kayboldu")]
    DeviceLost,
    /// Tek surface'i Failed yapar, oturumu kapatmaz.
    #[error("texture sınırı aşıldı: {0:?}")]
    TooLarge(Size),
}

/// Aynı renderer pencereye (yerel) ve offscreen texture'a (headless) çizer.
pub trait Renderer {
    fn upload(&mut self, frame: &CpuFrame) -> Result<(), GpuError>;
    fn render(
        &mut self,
        scene: &Scene,
        grids: &Grids,
        target: &wgpu::TextureView,
    ) -> Result<(), GpuError>;
    /// Fiziksel piksel hücre boyutu; ölçek veya font değişince değişir.
    fn cell_size(&self) -> Size;
    fn release(&mut self, surface: SurfaceRef);
}
