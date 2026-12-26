//! winit 0.30 girdi olaylarının platformdan bağımsız `nvgui_core::input` tiplerine çevrimi.

use nvgui_core::input::{KeyEvent, Modifiers, PointerEvent};
use winit::event::{ElementState, KeyEvent as WinitKeyEvent, MouseButton, MouseScrollDelta};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::platform::scancode::PhysicalKeyExtScancode;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

/// winit `LineDelta` birimini Wayland `wl_pointer.axis` piksel ölçeğine çevirir.
const WHEEL_LINE_PX: f32 = 15.0;

#[derive(Debug, Default)]
pub struct InputTranslator {
    mods: Modifiers,
    alt_gr_down: bool,
}

impl InputTranslator {
    pub fn set_modifiers(&mut self, state: ModifiersState) {
        self.mods = Modifiers {
            shift: state.shift_key(),
            ctrl: state.control_key(),
            alt: state.alt_key(),
            logo: state.super_key(),
        };
    }

    pub fn focus_lost(&mut self) {
        self.mods = Modifiers::default();
        self.alt_gr_down = false;
    }

    pub fn is_altgr_down(&self) -> bool {
        self.alt_gr_down
    }

    pub fn translate_key(&mut self, event: &WinitKeyEvent) -> KeyEvent {
        let pressed = event.state == ElementState::Pressed;
        if matches!(event.logical_key, Key::Named(NamedKey::AltGraph)) {
            self.alt_gr_down = pressed;
        }

        let evdev = event.physical_key.to_scancode().unwrap_or(0);
        let text = if pressed {
            event.text.as_deref().map(str::to_owned)
        } else {
            None
        };

        let mut modifiers = self.mods;
        // AltGr ile üretilen yazdırılabilir metinde alt bayrağını temizle.
        if self.alt_gr_down
            && let Some(t) = text.as_deref()
            && !t.is_empty()
            && !t.chars().all(char::is_control)
        {
            modifiers.alt = false;
        }

        let key_for_sym = match &event.logical_key {
            Key::Character(s) if s.chars().all(char::is_control) => event.key_without_modifiers(),
            other => other.clone(),
        };
        let keysym = key_to_xkb_name(&key_for_sym, event.location, modifiers.shift);

        KeyEvent {
            evdev,
            keysym,
            text,
            modifiers,
            pressed,
            repeat: event.repeat,
        }
    }
}

pub fn translate_mouse_button(button: MouseButton, state: ElementState) -> Option<PointerEvent> {
    let code = match button {
        MouseButton::Left => BTN_LEFT,
        MouseButton::Right => BTN_RIGHT,
        MouseButton::Middle => BTN_MIDDLE,
        MouseButton::Back => BTN_SIDE,
        MouseButton::Forward => BTN_EXTRA,
        MouseButton::Other(_) => return None,
    };
    Some(PointerEvent::Button {
        button: code,
        pressed: state == ElementState::Pressed,
    })
}

/// winit'te yukarı kaydırma +y'dir; Wayland ve `PointerEvent::Scroll`'da aşağı +y'dir.
pub fn translate_scroll(delta: MouseScrollDelta) -> Option<PointerEvent> {
    let (dx, dy) = match delta {
        MouseScrollDelta::LineDelta(x, y) => (-x * WHEEL_LINE_PX, -y * WHEEL_LINE_PX),
        MouseScrollDelta::PixelDelta(pos) => (-pos.x as f32, -pos.y as f32),
    };
    if dx == 0.0 && dy == 0.0 {
        return None;
    }
    Some(PointerEvent::Scroll { dx, dy })
}

fn key_to_xkb_name(key: &Key, location: KeyLocation, shift: bool) -> String {
    match key {
        Key::Named(named) => named_key_xkb(*named, location, shift).to_owned(),
        Key::Character(s) => {
            let mut chars = s.chars();
            let Some(ch) = chars.next() else {
                return String::new();
            };
            if chars.next().is_some() {
                return String::new();
            }
            char_to_xkb_name(ch)
        }
        Key::Dead(Some(ch)) => dead_key_xkb(*ch).to_owned(),
        Key::Dead(None) | Key::Unidentified(_) => String::new(),
    }
}

fn named_key_xkb(named: NamedKey, location: KeyLocation, shift: bool) -> &'static str {
    let right = location == KeyLocation::Right;
    match named {
        NamedKey::Enter => "Return",
        NamedKey::Tab => {
            if shift {
                "ISO_Left_Tab"
            } else {
                "Tab"
            }
        }
        NamedKey::Space => "space",
        NamedKey::Backspace => "BackSpace",
        NamedKey::Escape => "Escape",
        NamedKey::Delete => "Delete",
        NamedKey::Insert => "Insert",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::PageUp => "Prior",
        NamedKey::PageDown => "Next",
        NamedKey::ArrowUp => "Up",
        NamedKey::ArrowDown => "Down",
        NamedKey::ArrowLeft => "Left",
        NamedKey::ArrowRight => "Right",
        NamedKey::Shift => {
            if right {
                "Shift_R"
            } else {
                "Shift_L"
            }
        }
        NamedKey::Control => {
            if right {
                "Control_R"
            } else {
                "Control_L"
            }
        }
        NamedKey::Alt => {
            if right {
                "Alt_R"
            } else {
                "Alt_L"
            }
        }
        NamedKey::AltGraph => "ISO_Level3_Shift",
        NamedKey::Super => {
            if right {
                "Super_R"
            } else {
                "Super_L"
            }
        }
        NamedKey::Meta => {
            if right {
                "Meta_R"
            } else {
                "Meta_L"
            }
        }
        NamedKey::CapsLock => "Caps_Lock",
        NamedKey::NumLock => "Num_Lock",
        NamedKey::ScrollLock => "Scroll_Lock",
        NamedKey::PrintScreen => "Print",
        NamedKey::Pause => "Pause",
        NamedKey::ContextMenu => "Menu",
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        NamedKey::F13 => "F13",
        NamedKey::F14 => "F14",
        NamedKey::F15 => "F15",
        NamedKey::F16 => "F16",
        NamedKey::F17 => "F17",
        NamedKey::F18 => "F18",
        NamedKey::F19 => "F19",
        NamedKey::F20 => "F20",
        NamedKey::F21 => "F21",
        NamedKey::F22 => "F22",
        NamedKey::F23 => "F23",
        NamedKey::F24 => "F24",
        NamedKey::F25 => "F25",
        NamedKey::F26 => "F26",
        NamedKey::F27 => "F27",
        NamedKey::F28 => "F28",
        NamedKey::F29 => "F29",
        NamedKey::F30 => "F30",
        NamedKey::F31 => "F31",
        NamedKey::F32 => "F32",
        NamedKey::F33 => "F33",
        NamedKey::F34 => "F34",
        NamedKey::F35 => "F35",
        _ => "",
    }
}

fn dead_key_xkb(ch: char) -> &'static str {
    match ch {
        '`' => "dead_grave",
        '\'' | '´' => "dead_acute",
        '^' => "dead_circumflex",
        '~' => "dead_tilde",
        '"' | '¨' => "dead_diaeresis",
        '¸' => "dead_cedilla",
        '˘' => "dead_breve",
        '˙' => "dead_abovedot",
        '˚' => "dead_abovering",
        'ˇ' => "dead_caron",
        '¯' => "dead_macron",
        '˛' => "dead_ogonek",
        '˝' => "dead_doubleacute",
        _ => "dead_circumflex",
    }
}

fn char_to_xkb_name(ch: char) -> String {
    let known = match ch {
        ' ' => "space",
        '!' => "exclam",
        '"' => "quotedbl",
        '#' => "numbersign",
        '$' => "dollar",
        '%' => "percent",
        '&' => "ampersand",
        '\'' => "apostrophe",
        '(' => "parenleft",
        ')' => "parenright",
        '*' => "asterisk",
        '+' => "plus",
        ',' => "comma",
        '-' => "minus",
        '.' => "period",
        '/' => "slash",
        ':' => "colon",
        ';' => "semicolon",
        '<' => "less",
        '=' => "equal",
        '>' => "greater",
        '?' => "question",
        '@' => "at",
        '[' => "bracketleft",
        '\\' => "backslash",
        ']' => "bracketright",
        '^' => "asciicircum",
        '_' => "underscore",
        '`' => "grave",
        '{' => "braceleft",
        '|' => "bar",
        '}' => "braceright",
        '~' => "asciitilde",
        'ä' => "adiaeresis",
        'Ä' => "Adiaeresis",
        'ö' => "odiaeresis",
        'Ö' => "Odiaeresis",
        'ü' => "udiaeresis",
        'Ü' => "Udiaeresis",
        'ç' => "ccedilla",
        'Ç' => "Ccedilla",
        'ğ' => "gbreve",
        'Ğ' => "Gbreve",
        'ş' => "scedilla",
        'Ş' => "Scedilla",
        'ı' => "idotless",
        'İ' => "Iabovedot",
        'ß' => "ssharp",
        '€' => "EuroSign",
        '£' => "sterling",
        '§' => "section",
        '°' => "degree",
        'â' => "acircumflex",
        'Â' => "Acircumflex",
        'ê' => "ecircumflex",
        'Ê' => "Ecircumflex",
        'î' => "icircumflex",
        'Î' => "Icircumflex",
        'ô' => "ocircumflex",
        'Ô' => "Ocircumflex",
        'û' => "ucircumflex",
        'Û' => "Ucircumflex",
        'é' => "eacute",
        'É' => "Eacute",
        'è' => "egrave",
        'È' => "Egrave",
        _ if ch.is_ascii_alphanumeric() => return ch.to_string(),
        _ => return format!("U{:04X}", ch as u32),
    };
    known.to_owned()
}
