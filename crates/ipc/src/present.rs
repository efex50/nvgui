//! nvgui-present <-> kalıcı oturum. Yalnızca bitmiş sahne ve girdi taşınır.

use nvgui_core::{
    frame::PixelLayout,
    geometry::{PixelRect, Size},
    input::PlatformEvent,
};

/// `connection` her bağlantıda artar; kopan bağlantının slotları geçersizdir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputLease {
    pub connection: u64,
    pub slot: u32,
    pub seq: u64,
}

#[derive(Debug, Clone)]
pub enum ToServer {
    Attach {
        version: u32,
        size: Size,
        scale: f64,
    },
    Input(PlatformEvent),
    /// Dış compositor'dan `wl_buffer.release` geldi; sunucu slotu ancak şimdi yazabilir.
    Release(OutputLease),
    /// Dış compositor'un frame callback'i; gömülü istemcilerin ritmi buna bağlanır.
    FrameDone,
    Detach,
}

#[derive(Debug, Clone)]
pub enum ToPresenter {
    Attached {
        version: u32,
        connection: u64,
    },
    /// `slots` adet memfd ile gelir; resize sonrası yeniden gönderilir.
    Buffers {
        layout: PixelLayout,
        slots: u32,
    },
    /// Bağlantının ilk karesinde `damage` tüm yüzeydir.
    Frame {
        lease: OutputLease,
        damage: Vec<PixelRect>,
    },
    /// Başka bir kontrolcü bağlı ya da TTY oturumu devraldı.
    Refused {
        reason: String,
    },
    Closed,
}
