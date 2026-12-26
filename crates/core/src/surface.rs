//! Surface yaşam döngüsü. Geçiş kuralları docs/ARCHITECTURE.md §5'te.

use crate::id::{BufId, SurfaceRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    Canvas,
    Wayland,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceState {
    Initializing,
    Ready,
    /// Hiçbir görünür pencerede değil: süreç yaşar, frame callback bekletilir.
    Suspended,
    Disconnected,
    Closing,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct SurfaceEntry {
    pub surface: SurfaceRef,
    pub owner: BufId,
    pub kind: SurfaceKind,
    pub state: SurfaceState,
}
