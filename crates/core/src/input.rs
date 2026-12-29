//! Platformdan bağımsız girdi. Host (winit) ve presenter aynı tipleri üretir.

use crate::{
    geometry::{Point, Size},
    id::{GridId, ImageKey},
};

/// Bir tekerlek adımının `wl_pointer.axis` piksel karşılığı.
pub const WHEEL_LINE_PX: f32 = 15.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

/// Fiziksel ve mantıksal bilgi ayrı taşınır: Wayland istemcisi evdev kodunu ve XKB
/// keymap'ini, Neovim ise düzen uygulanmış metni kullanır (Türkçe Q/F, AltGr, dead key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    pub evdev: u32,
    /// XKB keysym adı, ör. "Escape", "udiaeresis".
    pub keysym: String,
    pub text: Option<String>,
    pub modifiers: Modifiers,
    pub pressed: bool,
    /// Neovim'e iletilir, Wayland istemcisine iletilmez (istemci kendi tekrarını üretir).
    pub repeat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerEvent {
    Motion {
        position: Point,
    },
    /// evdev düğme kodu (BTN_LEFT = 0x110).
    Button {
        button: u32,
        pressed: bool,
    },
    Scroll {
        dx: f32,
        dy: f32,
    },
    Leave,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    Key(KeyEvent),
    Pointer(PointerEvent),
    Modifiers(Modifiers),
    Focus(bool),
    Resize { size: Size, scale: f64 },
    ImeCommit(String),
    CloseRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    #[default]
    Neovim,
    /// Kaçış tuşu dışında tüm tuşlar odaktaki uygulamaya gider.
    Passthrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputTarget {
    Grid(GridId),
    Image(ImageKey),
}
