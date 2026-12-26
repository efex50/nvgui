//! Önizlemenin içindeyken (passthrough) basılan tuşların kaydırma/yakınlaştırma karşılığı.

use crate::protocol::OutboundMsg;
use nvgui_core::{geometry::Size, input::KeyEvent};

const STEP: f32 = 40.0;
const ZOOM_FACTOR: f32 = 1.25;
/// Belge sınırını aşan değer; oturum içerik sınırına kırpar.
const FAR: f32 = 1.0e9;

pub fn view_action(key: &KeyEvent, view: Size) -> Option<OutboundMsg> {
    if !key.pressed || key.modifiers.alt || key.modifiers.logo {
        return None;
    }
    let page = (view.height as f32 - STEP).max(STEP);
    let half = (view.height as f32 / 2.0).max(STEP);
    let pan = |dx, dy| Some(OutboundMsg::Pan { dx, dy });
    let zoom = |factor| Some(OutboundMsg::Zoom { factor });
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
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::input::Modifiers;

    fn key(keysym: &str, pressed: bool) -> KeyEvent {
        KeyEvent {
            evdev: 1,
            keysym: keysym.to_owned(),
            text: None,
            modifiers: Modifiers::default(),
            pressed,
            repeat: false,
        }
    }

    #[test]
    fn arrows_and_letters_pan_on_press_only() {
        let view = Size {
            width: 600,
            height: 800,
        };
        for name in ["Down", "j"] {
            assert_eq!(
                view_action(&key(name, true), view),
                Some(OutboundMsg::Pan { dx: 0.0, dy: STEP })
            );
            assert_eq!(view_action(&key(name, false), view), None);
        }
        assert_eq!(
            view_action(&key("Next", true), view),
            Some(OutboundMsg::Pan { dx: 0.0, dy: 760.0 })
        );
        assert_eq!(view_action(&key("x", true), view), None);
    }
}
