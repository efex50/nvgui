//! Gömülü Smithay compositor'u. Kendi calloop thread'inde çalışır ve bütün Wayland
//! nesnelerinin tek sahibidir; dışarıya yalnızca aşağıdaki tipler çıkar.
//!
//! - Her SurfaceId'nin kendi dinleme soketi vardır; PID ile eşleştirme yoktur.
//! - `wl_shm` içeriği commit'te sahipli belleğe kopyalanır, hemen ardından
//!   `wl_buffer.release` gönderilir.
//! - DMA-BUF kopyalanmaz; `wl_buffer.release` renderer kareyi bırakınca (`BufferLease`) gider.
//! - Frame callback release'ten bağımsızdır: yalnızca `FrameTick` ile ve yalnızca
//!   görünür surface'lere gönderilir.

use nvgui_core::{
    frame::{CpuFrame, DmabufFrame},
    geometry::{Point, Rect, Size},
    id::{ImageKey, PartId, SurfaceRef},
    input::{KeyEvent, PointerEvent},
};

mod output;
mod process;
pub use output::{OutputReader, ProcessLog};
mod runtime;
mod server;
mod shm;
mod state;
#[cfg(test)]
mod tests;

pub use runtime::{Config, WaylandError, WaylandHandle, start, start_in_background};

impl std::fmt::Debug for SpawnSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnSpec")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct SpawnSpec {
    pub argv: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, Option<String>)>,
    pub size: Size,
}

#[derive(Debug, Clone)]
pub enum WaylandCmd {
    Data(nvgui_core::clipboard::Data),
    Paste(SurfaceRef, bool),
    Drag(u64, ImageKey, Point),
    EndDrag(bool),
    Fullscreen(SurfaceRef, bool),
    /// Uzak uygulama: seçimi alamaz, bırakma kabul etmez, kopyası dışarı bildirilmez.
    Isolate(SurfaceRef),
    Spawn(SurfaceRef, SpawnSpec),
    Configure(SurfaceRef, Size),
    Visible(SurfaceRef, bool),
    /// `None` odağı kaldırır; compositor basılı tuşları bırakır.
    KeyboardFocus(Option<ImageKey>),
    Key(KeyEvent),
    /// `local` hedefin kendi koordinatındadır.
    Pointer {
        target: ImageKey,
        local: Point,
        event: PointerEvent,
    },
    /// Host keymap'i (XKB metni).
    Keymap(String),
    /// Host klavye düzen grubu (XKB locked layout indeksi, ör. tr=0, us=1).
    LayoutGroup(u32),
    /// Uygulamalara bildirilen tuş tekrarı; host'unkiyle aynı olur.
    RepeatInfo {
        rate: i32,
        delay: i32,
    },
    FrameTick,
    /// Bırakılan tamponların `release` iletilerini hemen gönder.
    Flush,
    /// xdg close -> süre dolarsa kendi başlattığımız sürece SIGTERM.
    Close(SurfaceRef),
    /// Beklemeden süreç grubuna SIGTERM gönderir; süre dolarsa SIGKILL uygular.
    Terminate(SurfaceRef),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum WaylandEvent {
    Started(SurfaceRef, u32, ProcessLog),
    Data(nvgui_core::clipboard::Data),
    DropRead(std::sync::Arc<std::os::fd::OwnedFd>),
    AppId(SurfaceRef, String),
    Fullscreen(SurfaceRef, bool),
    Mapped(SurfaceRef),
    /// Kök, alt yüzey ve popup yerleşimi (köke göre, alttan üste).
    Layout(SurfaceRef, Vec<(PartId, Rect)>),
    /// ImageKey başına tek bekleyen karelik kutuya konur.
    Frame(CpuFrame),
    /// GPU belleğindeki kare; aynı tek karelik kutuyu paylaşır.
    Dmabuf(DmabufFrame),
    Title(SurfaceRef, String),
    /// Fare altındaki uygulamanın istediği imleç adı (CSS); `None` gizli.
    Cursor(Option<&'static str>),
    Exited {
        surface: SurfaceRef,
        code: Option<i32>,
    },
    Failed(SurfaceRef, String),
}
