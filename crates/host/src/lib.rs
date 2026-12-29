//! Yerel pencere (`nvgui`) ile ince istemcinin (`nvgui-present`) paylaştığı pencere katmanı:
//! winit olaylarının `PlatformEvent`'e çevrimi ve masaüstü keymap'inin izlenmesi.

pub mod data_device;
pub mod keymap;
mod keys;

use nvgui_core::geometry::{Point, Size};
use nvgui_core::input::{Modifiers, PlatformEvent, PointerEvent};
use tracing::level_filters::LevelFilter;
use winit::event::{Ime, WindowEvent};
use winit::window::{CursorIcon, Fullscreen, Window};

use crate::keymap::LayoutGroupDetector;
use crate::keys::InputTranslator;

#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    Platform(PlatformEvent),
    /// Klavye düzeni tuş metninden anlaşıldı (ör. tr → us).
    LayoutGroup(u32),
}

/// Pencerenin girdi durumu: basılı değiştiriciler, düzen grubu, boyut ve ölçek.
pub struct HostInput {
    translator: InputTranslator,
    groups: LayoutGroupDetector,
    size: Size,
    scale: f64,
}

impl HostInput {
    pub fn new(keymap: Option<&str>, group: u32) -> Self {
        let mut groups = LayoutGroupDetector::default();
        if let Some(text) = keymap {
            groups.set_keymap(text);
        }
        groups.set_group(group);
        Self {
            translator: InputTranslator::default(),
            groups,
            size: Size::default(),
            scale: 1.0,
        }
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    pub fn group(&self) -> u32 {
        self.groups.current_group()
    }

    pub fn set_keymap(&mut self, text: &str) {
        self.groups.set_keymap(text);
    }

    pub fn set_group(&mut self, group: u32) {
        self.groups.set_group(group);
    }

    /// Pencere oluşunca ve ölçek değişince geçerli boyutu alır.
    pub fn read_geometry(&mut self, window: &Window) {
        let phys = window.inner_size();
        self.size = Size {
            width: phys.width,
            height: phys.height,
        };
        self.scale = window.scale_factor();
    }

    fn resized(&self) -> Vec<HostEvent> {
        vec![HostEvent::Platform(PlatformEvent::Resize {
            size: self.size,
            scale: self.scale,
        })]
    }

    pub fn translate(&mut self, event: &WindowEvent, window: &Window) -> Vec<HostEvent> {
        let one = |ev| vec![HostEvent::Platform(ev)];
        let pointer = |ev| vec![HostEvent::Platform(PlatformEvent::Pointer(ev))];
        match event {
            WindowEvent::CloseRequested => one(PlatformEvent::CloseRequested),
            WindowEvent::Resized(phys) => {
                self.size = Size {
                    width: phys.width,
                    height: phys.height,
                };
                self.resized()
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.read_geometry(window);
                self.scale = *scale_factor;
                self.resized()
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    self.translator.focus_lost();
                }
                one(PlatformEvent::Focus(*focused))
            }
            WindowEvent::ModifiersChanged(mods) => {
                let m = mods.state();
                self.translator.set_modifiers(m);
                one(PlatformEvent::Modifiers(Modifiers {
                    shift: m.shift_key(),
                    ctrl: m.control_key(),
                    alt: m.alt_key(),
                    logo: m.super_key(),
                }))
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let key = self.translator.translate_key(event);
                let mut out = Vec::new();
                if key.pressed
                    && !key.repeat
                    && !key.modifiers.ctrl
                    && !key.modifiers.alt
                    && !key.modifiers.logo
                    && !self.translator.is_altgr_down()
                    && let winit::keyboard::Key::Character(s) = &event.logical_key
                    && s.chars().count() == 1
                    && let Some(ch) = s.chars().next()
                    && !ch.is_control()
                    && let Some(group) = self.groups.observe_key(key.evdev, ch, key.modifiers.shift)
                {
                    tracing::info!(group, "host klavye düzen grubu güncellendi");
                    out.push(HostEvent::LayoutGroup(group));
                }
                out.push(HostEvent::Platform(PlatformEvent::Key(key)));
                out
            }
            WindowEvent::Ime(Ime::Commit(text)) if !text.is_empty() => {
                one(PlatformEvent::ImeCommit(text.clone()))
            }
            WindowEvent::CursorMoved { position, .. } => pointer(PointerEvent::Motion {
                position: Point {
                    x: position.x as f32,
                    y: position.y as f32,
                },
            }),
            WindowEvent::CursorLeft { .. } => pointer(PointerEvent::Leave),
            WindowEvent::MouseInput { state, button, .. } => {
                keys::translate_mouse_button(*button, *state).map_or_else(Vec::new, pointer)
            }
            WindowEvent::MouseWheel { delta, .. } => {
                keys::translate_scroll(*delta).map_or_else(Vec::new, pointer)
            }
            _ => Vec::new(),
        }
    }
}

/// CSS imleç adını uygular; `None` imleci gizler.
pub fn apply_cursor(window: &Window, name: Option<&str>) {
    window.set_cursor_visible(name.is_some());
    if let Some(name) = name {
        let icon: CursorIcon = name.parse().unwrap_or_default();
        window.set_cursor(icon);
    }
}

/// `NVGUI_LOG` düzeyine göre stderr günlüğü.
/// `None` durumu tersine çevirir; masaüstünün kendi kısayoluyla yapılan değişiklik de sayılır.
pub fn apply_fullscreen(window: &Window, on: Option<bool>) {
    let on = on.unwrap_or_else(|| window.fullscreen().is_none());
    window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
}

pub fn init_tracing() {
    let level = match std::env::var("NVGUI_LOG") {
        Ok(val) => match val.trim().to_ascii_lowercase().as_str() {
            "" | "info" => LevelFilter::INFO,
            "trace" => LevelFilter::TRACE,
            "debug" => LevelFilter::DEBUG,
            "warn" | "warning" => LevelFilter::WARN,
            "error" => LevelFilter::ERROR,
            "off" => LevelFilter::OFF,
            other => {
                // `crate=level` gibi bileşik yönergelerde ilk seviyeyi yakala.
                if other.contains("trace") {
                    LevelFilter::TRACE
                } else if other.contains("debug") {
                    LevelFilter::DEBUG
                } else if other.contains("warn") {
                    LevelFilter::WARN
                } else if other.contains("error") {
                    LevelFilter::ERROR
                } else {
                    LevelFilter::INFO
                }
            }
        },
        Err(_) => LevelFilter::WARN,
    };

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(level)
        .init();
}
