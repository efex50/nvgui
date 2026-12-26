//! Önizlemenin içindeyken (passthrough) basılan tuşların pan/zoom/fit/actual karşılığı.
//!
//! `nvgui-typst/src/keys.rs` ile aynı pan/zoom tuş düzenini korur; ek olarak `gg`
//! için iki tuşlu bekleme, `0` = fit ve `1` = %100 destekler.

use nvgui_core::{geometry::Size, input::KeyEvent};

const STEP: f32 = 40.0;
const ZOOM_FACTOR: f32 = 1.25;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeyAction {
    Pan { dx: f32, dy: f32 },
    ScrollTop,
    ScrollBottom,
    ZoomBy { factor: f32 },
    Fit,
    Actual,
}

#[derive(Debug, Default)]
pub struct KeyTranslator {
    pending_g: bool,
}

impl KeyTranslator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn translate(&mut self, key: &KeyEvent, view: Size) -> Option<KeyAction> {
        if !key.pressed || key.modifiers.alt || key.modifiers.logo {
            return None;
        }
        let page = (view.height as f32 - STEP).max(STEP);
        let half = (view.height as f32 / 2.0).max(STEP);

        if key.modifiers.ctrl {
            self.pending_g = false;
            return match key.keysym.as_str() {
                "d" => Some(KeyAction::Pan { dx: 0.0, dy: half }),
                "u" => Some(KeyAction::Pan { dx: 0.0, dy: -half }),
                "f" => Some(KeyAction::Pan { dx: 0.0, dy: page }),
                "b" => Some(KeyAction::Pan { dx: 0.0, dy: -page }),
                _ => None,
            };
        }

        if key.keysym == "g" && !key.modifiers.shift {
            if self.pending_g {
                self.pending_g = false;
                return Some(KeyAction::ScrollTop);
            }
            self.pending_g = true;
            return None;
        }
        self.pending_g = false;

        match key.keysym.as_str() {
            "Left" | "h" => Some(KeyAction::Pan { dx: -STEP, dy: 0.0 }),
            "Right" | "l" => Some(KeyAction::Pan { dx: STEP, dy: 0.0 }),
            "Down" | "j" => Some(KeyAction::Pan { dx: 0.0, dy: STEP }),
            "Up" | "k" => Some(KeyAction::Pan { dx: 0.0, dy: -STEP }),
            "Next" | "Page_Down" => Some(KeyAction::Pan { dx: 0.0, dy: page }),
            "space" if key.modifiers.shift => Some(KeyAction::Pan { dx: 0.0, dy: -page }),
            "space" => Some(KeyAction::Pan { dx: 0.0, dy: page }),
            "Prior" | "Page_Up" => Some(KeyAction::Pan { dx: 0.0, dy: -page }),
            "Home" => Some(KeyAction::ScrollTop),
            "End" | "G" => Some(KeyAction::ScrollBottom),
            "plus" | "KP_Add" => Some(KeyAction::ZoomBy {
                factor: ZOOM_FACTOR,
            }),
            "minus" | "KP_Subtract" => Some(KeyAction::ZoomBy {
                factor: 1.0 / ZOOM_FACTOR,
            }),
            "0" | "equal" => Some(KeyAction::Fit),
            "1" => Some(KeyAction::Actual),
            _ => None,
        }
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
    fn handles_pan_zoom_fit_actual_and_gg() {
        let mut tr = KeyTranslator::new();
        let view = Size {
            width: 600,
            height: 800,
        };

        assert_eq!(
            tr.translate(&key("j", true), view),
            Some(KeyAction::Pan { dx: 0.0, dy: STEP })
        );
        assert_eq!(tr.translate(&key("j", false), view), None);
        assert_eq!(
            tr.translate(&key("h", true), view),
            Some(KeyAction::Pan { dx: -STEP, dy: 0.0 })
        );
        assert_eq!(
            tr.translate(&key("l", true), view),
            Some(KeyAction::Pan { dx: STEP, dy: 0.0 })
        );
        assert_eq!(
            tr.translate(&key("k", true), view),
            Some(KeyAction::Pan { dx: 0.0, dy: -STEP })
        );
        assert_eq!(
            tr.translate(&key("Next", true), view),
            Some(KeyAction::Pan { dx: 0.0, dy: 760.0 })
        );
        assert_eq!(
            tr.translate(&key("Prior", true), view),
            Some(KeyAction::Pan {
                dx: 0.0,
                dy: -760.0
            })
        );
        assert_eq!(
            tr.translate(&key("Home", true), view),
            Some(KeyAction::ScrollTop)
        );
        assert_eq!(
            tr.translate(&key("End", true), view),
            Some(KeyAction::ScrollBottom)
        );
        assert_eq!(
            tr.translate(&key("G", true), view),
            Some(KeyAction::ScrollBottom)
        );
        assert_eq!(tr.translate(&key("0", true), view), Some(KeyAction::Fit));
        assert_eq!(tr.translate(&key("1", true), view), Some(KeyAction::Actual));
        assert_eq!(
            tr.translate(&key("plus", true), view),
            Some(KeyAction::ZoomBy {
                factor: ZOOM_FACTOR
            })
        );
        assert_eq!(
            tr.translate(&key("minus", true), view),
            Some(KeyAction::ZoomBy {
                factor: 1.0 / ZOOM_FACTOR
            })
        );

        // gg dizisi
        assert_eq!(tr.translate(&key("g", true), view), None);
        assert_eq!(
            tr.translate(&key("g", true), view),
            Some(KeyAction::ScrollTop)
        );
        // araya başka tuş girerse iptal olur
        assert_eq!(tr.translate(&key("g", true), view), None);
        assert_eq!(tr.translate(&key("x", true), view), None);
        assert_eq!(tr.translate(&key("g", true), view), None);
    }
}
