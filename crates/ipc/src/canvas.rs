//! Canvas üreticisi <-> oturum. Üretici `NVGUI_CANVAS_SOCKET` ile bağlanır.
//!
//! Sunucu memfd'leri oluşturur, F_SEAL_SHRINK | F_SEAL_GROW uygular ve FD'yi verir.
//! Mühür boyut değişimini (SIGBUS) engeller, eşzamanlı yazmayı engellemez; onu lease korur.

use nvgui_core::{
    frame::PixelLayout,
    geometry::{PixelRect, Size},
    id::SurfaceRef,
    input::{KeyEvent, Modifiers},
};

/// Bir tampon slotunun geçici sahipliği.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease {
    pub owner: SurfaceRef,
    pub slot: u32,
    pub seq: u64,
}

/// İçerik pikseli cinsinden kaydırma; `size` pencerenin fiziksel pikseli.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub zoom: f32,
    pub size: Size,
}

/// İşaretçi olayının türü.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    Motion,
    Press,
    Release,
    Leave,
}

/// Tampon pikseli cinsinden işaretçi olayı (yalnızca sürüm 2 üreticilerine).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    pub kind: PointerKind,
    pub x: f32,
    pub y: f32,
    /// evdev düğme kodu; hareket ve ayrılmada 0.
    pub button: u32,
    pub mods: Modifiers,
}

/// Tekerlek; `dx`/`dy` piksel, +y aşağı.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scroll {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub mods: Modifiers,
}

/// Mesaj gövdesi sınırı; aşan bağlantı kapatılır.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub enum ToServer {
    Hello {
        version: u32,
    },
    Configure {
        layout: PixelLayout,
        slots: u32,
    },
    Present {
        lease: Lease,
        damage: Vec<PixelRect>,
    },
    /// Üretici -> Lua eklentisi, ör. "şu satıra git". nvgui içeriği yorumlamaz.
    Message(Vec<u8>),
    /// Mantıksal içerik boyutu (ör. tüm sayfalar). Verilirse kaydırma GPU'da değil,
    /// üreticide yapılır: tampon yalnızca `Viewport` ile istenen bölgeyi taşır.
    ContentSize(Size),
}

#[derive(Debug, Clone)]
pub enum ToProducer {
    Welcome {
        version: u32,
        surface: SurfaceRef,
    },
    /// `slots` adet FD bu mesajla birlikte gelir.
    Buffers {
        layout: PixelLayout,
        slots: u32,
    },
    /// Slot üreticiye geçti. İlk teslimde ve GPU'ya kopyadan ya da kare atlandıktan sonra gelir.
    Release {
        lease: Lease,
    },
    Resized {
        size: Size,
        scale: f64,
    },
    Visible(bool),
    /// Lua eklentisi -> üretici, ör. kaydedilmemiş buffer metni.
    Message(Vec<u8>),
    /// Görünen bölge; yalnızca odaktaki pencere için, son değer geçerli olacak şekilde
    /// birleştirilerek gönderilir. Üretici net çizmek için bunu kullanır.
    Viewport(Viewport),
    /// Surface içindeyken (passthrough) basılan tuş; `repeat` tekrarları da gelir.
    Key(KeyEvent),
    /// Surface içinde normalize (0..1) tıklama.
    Click {
        u: f32,
        v: f32,
        button: u32,
    },
    Pointer(Pointer),
    Scroll(Scroll),
    /// Klavye odağı (passthrough) bu surface'e geldi ya da ayrıldı.
    Focus(bool),
    Closed,
}
