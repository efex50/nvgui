//! Önizlemenin içindeyken (passthrough) basılan tuşların kaydırma/yakınlaştırma/arama karşılığı.
//!
//! `nvgui-typst/src/keys.rs` kümesi + `n`/`N` arama adımı.

use crate::protocol::OutboundMsg;
use nvgui_core::{geometry::Size, input::KeyEvent};

const STEP: f32 = 40.0;
const ZOOM_FACTOR: f32 = 1.25;
/// Belge sınırını aşan değer; oturum içerik sınırına kırpar.
const FAR: f32 = 1.0e9;

#[derive(Debug, Clone, PartialEq)]
pub enum KeyAction {
    View(OutboundMsg),
    SearchStep { dir: i32 },
}

pub fn key_action(key: &KeyEvent, view: Size) -> Option<KeyAction> {
    if !key.pressed || key.modifiers.alt || key.modifiers.logo {
        return None;
    }
    let page = (view.height as f32 - STEP).max(STEP);
    let half = (view.height as f32 / 2.0).max(STEP);
    let pan = |dx, dy| Some(KeyAction::View(OutboundMsg::Pan { dx, dy }));
    let zoom = |factor| Some(KeyAction::View(OutboundMsg::Zoom { factor }));
    if key.modifiers.ctrl {
        return match key.keysym.as_str() {
            "d" => pan(0.0, half),
            "u" => pan(0.0, -half),
            "f" => pan(0.0, page),
            "b" => pan(0.0, -page),
            _ => None,
        };
    }
    match key.keysym.as_str() {
        "Left" | "h" => pan(-STEP, 0.0),
        "Right" | "l" => pan(STEP, 0.0),
        "Down" | "j" => pan(0.0, STEP),
        "Up" | "k" => pan(0.0, -STEP),
        "Next" | "Page_Down" => pan(0.0, page),
        "space" if key.modifiers.shift => pan(0.0, -page),
        "space" => pan(0.0, page),
        "Prior" | "Page_Up" => pan(0.0, -page),
        "Home" | "g" => pan(0.0, -FAR),
        "End" | "G" => pan(0.0, FAR),
        "plus" | "KP_Add" => zoom(ZOOM_FACTOR),
        "minus" | "KP_Subtract" => zoom(1.0 / ZOOM_FACTOR),
        "0" | "equal" => zoom(0.0),
        "n" if key.modifiers.shift => Some(KeyAction::SearchStep { dir: -1 }),
        "n" => Some(KeyAction::SearchStep { dir: 1 }),
        "N" => Some(KeyAction::SearchStep { dir: -1 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::input::Modifiers;

    fn key(keysym: &str, shift: bool, pressed: bool) -> KeyEvent {
        KeyEvent {
            evdev: 1,
            keysym: keysym.to_owned(),
            text: None,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
            pressed,
            repeat: false,
        }
    }

    #[test]
    fn supports_typst_keys_plus_search_steps() {
        let view = Size {
            width: 600,
            height: 800,
        };
        assert_eq!(
            key_action(&key("j", false, true), view),
            Some(KeyAction::View(OutboundMsg::Pan { dx: 0.0, dy: STEP }))
        );
        assert_eq!(key_action(&key("j", false, false), view), None);
        assert_eq!(
            key_action(&key("n", false, true), view),
            Some(KeyAction::SearchStep { dir: 1 })
        );
        assert_eq!(
            key_action(&key("N", true, true), view),
            Some(KeyAction::SearchStep { dir: -1 })
        );
        assert_eq!(
            key_action(&key("n", true, true), view),
            Some(KeyAction::SearchStep { dir: -1 })
        );
        assert_eq!(
            key_action(&key("0", false, true), view),
            Some(KeyAction::View(OutboundMsg::Zoom { factor: 0.0 }))
        );
    }
}
