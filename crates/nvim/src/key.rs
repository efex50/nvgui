//! `KeyEvent` -> `nvim_input` dizesi ve `nvim_input_mouse` argüman yardımcısı.

use nvgui_core::{
    id::GridId,
    input::{KeyEvent, Modifiers},
};
use rmpv::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Wheel,
    Move,
    X1,
    X2,
}

impl MouseButton {
    fn as_nvim_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
            Self::Wheel => "wheel",
            Self::Move => "move",
            Self::X1 => "x1",
            Self::X2 => "x2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Drag,
    Release,
    Up,
    Down,
    Left,
    Right,
}

impl MouseAction {
    fn as_nvim_str(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Drag => "drag",
            Self::Release => "release",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// `nvim_input_mouse(button, action, modifier, grid, row, col)` argüman listesi.
pub fn nvim_mouse(
    button: MouseButton,
    action: MouseAction,
    modifiers: Modifiers,
    grid: GridId,
    row: u32,
    col: u32,
) -> Vec<Value> {
    vec![
        Value::from(button.as_nvim_str()),
        Value::from(action.as_nvim_str()),
        Value::from(mouse_modifiers(modifiers)),
        Value::from(grid.0),
        Value::from(row),
        Value::from(col),
    ]
}

fn mouse_modifiers(mods: Modifiers) -> String {
    let mut s = String::new();
    if mods.ctrl {
        s.push('C');
    }
    if mods.alt {
        s.push('M');
    }
    if mods.shift {
        s.push('S');
    }
    if mods.logo {
        s.push('D');
    }
    s
}

/// Basma olayını Neovim `nvim_input` dizesine çevirir. Bırakma olayları ve salt değiştirici
/// tuşlar `None` döner.
pub fn nvim_key(ev: &KeyEvent) -> Option<String> {
    if !ev.pressed || is_modifier_or_dead(&ev.keysym) {
        return None;
    }

    let mut mods = ev.modifiers;
    let special = if ev.keysym == "ISO_Left_Tab" {
        mods.shift = true;
        Some("Tab")
    } else {
        special_key_name(&ev.keysym)
    };

    if let Some(name) = special {
        return Some(format_modified(name, mods));
    }

    if !mods.ctrl
        && !mods.alt
        && !mods.logo
        && let Some(text) = ev.text.as_deref()
        && !text.is_empty()
        && !text.chars().all(char::is_control)
    {
        return Some(text.replace('<', "<lt>"));
    }

    let base = keysym_to_key(&ev.keysym).or_else(|| {
        ev.text
            .as_deref()
            .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
            .map(escape_bracket_text)
    })?;

    let has_mods = mods.ctrl || mods.alt || mods.logo || mods.shift;
    if !has_mods {
        return Some(match base.as_str() {
            "Space" => " ".to_owned(),
            "lt" => "<lt>".to_owned(),
            "Bslash" => "\\".to_owned(),
            "Bar" => "|".to_owned(),
            _ => base,
        });
    }

    let normalized = if mods.shift && base.len() == 1 {
        base.to_ascii_lowercase()
    } else {
        base
    };
    Some(format_modified(&normalized, mods))
}

fn format_modified(key: &str, mods: Modifiers) -> String {
    let mut out = String::from("<");
    if mods.ctrl {
        out.push_str("C-");
    }
    if mods.alt {
        out.push_str("M-");
    }
    if mods.shift {
        out.push_str("S-");
    }
    if mods.logo {
        out.push_str("D-");
    }
    out.push_str(key);
    out.push('>');
    out
}

fn escape_bracket_text(text: &str) -> String {
    match text {
        "<" => "lt".to_owned(),
        "\\" => "Bslash".to_owned(),
        "|" => "Bar".to_owned(),
        " " => "Space".to_owned(),
        other => other.to_owned(),
    }
}

fn is_modifier_or_dead(keysym: &str) -> bool {
    matches!(
        keysym,
        "Shift_L"
            | "Shift_R"
            | "Control_L"
            | "Control_R"
            | "Alt_L"
            | "Alt_R"
            | "Meta_L"
            | "Meta_R"
            | "Super_L"
            | "Super_R"
            | "Hyper_L"
            | "Hyper_R"
            | "ISO_Level3_Shift"
            | "ISO_Level3_Latch"
            | "ISO_Level3_Lock"
            | "ISO_Level5_Shift"
            | "ISO_Level5_Latch"
            | "ISO_Level5_Lock"
            | "Caps_Lock"
            | "Num_Lock"
            | "Scroll_Lock"
            | "Mode_switch"
            | "Multi_key"
    ) || keysym.starts_with("dead_")
}

fn special_key_name(keysym: &str) -> Option<&'static str> {
    let name = match keysym {
        "Return" => "CR",
        "Escape" => "Esc",
        "BackSpace" => "BS",
        "Tab" => "Tab",
        "Delete" => "Del",
        "Insert" => "Insert",
        "Home" => "Home",
        "End" => "End",
        "Prior" | "Page_Up" => "PageUp",
        "Next" | "Page_Down" => "PageDown",
        "Up" => "Up",
        "Down" => "Down",
        "Left" => "Left",
        "Right" => "Right",
        "KP_Enter" => "kEnter",
        "KP_Space" => "Space",
        "KP_Tab" => "Tab",
        "KP_Up" => "kUp",
        "KP_Down" => "kDown",
        "KP_Left" => "kLeft",
        "KP_Right" => "kRight",
        "KP_Home" => "kHome",
        "KP_End" => "kEnd",
        "KP_Begin" => "kOrigin",
        "KP_Prior" | "KP_Page_Up" => "kPageUp",
        "KP_Next" | "KP_Page_Down" => "kPageDown",
        "KP_Delete" => "kDel",
        "KP_Insert" => "kInsert",
        "KP_Add" => "kPlus",
        "KP_Subtract" => "kMinus",
        "KP_Multiply" => "kMultiply",
        "KP_Divide" => "kDivide",
        "KP_Decimal" => "kPoint",
        "KP_Separator" => "kComma",
        "KP_Equal" => "kEqual",
        "KP_0" => "k0",
        "KP_1" => "k1",
        "KP_2" => "k2",
        "KP_3" => "k3",
        "KP_4" => "k4",
        "KP_5" => "k5",
        "KP_6" => "k6",
        "KP_7" => "k7",
        "KP_8" => "k8",
        "KP_9" => "k9",
        "F1" => "F1",
        "F2" => "F2",
        "F3" => "F3",
        "F4" => "F4",
        "F5" => "F5",
        "F6" => "F6",
        "F7" => "F7",
        "F8" => "F8",
        "F9" => "F9",
        "F10" => "F10",
        "F11" => "F11",
        "F12" => "F12",
        "F13" => "F13",
        "F14" => "F14",
        "F15" => "F15",
        "F16" => "F16",
        "F17" => "F17",
        "F18" => "F18",
        "F19" => "F19",
        "F20" => "F20",
        "F21" => "F21",
        "F22" => "F22",
        "F23" => "F23",
        "F24" => "F24",
        "F25" => "F25",
        "F26" => "F26",
        "F27" => "F27",
        "F28" => "F28",
        "F29" => "F29",
        "F30" => "F30",
        "F31" => "F31",
        "F32" => "F32",
        "F33" => "F33",
        "F34" => "F34",
        "F35" => "F35",
        _ => return None,
    };
    Some(name)
}

fn keysym_to_key(keysym: &str) -> Option<String> {
    if keysym.chars().count() == 1 {
        return Some(escape_bracket_text(keysym));
    }

    let mapped = match keysym {
        "space" => "Space",
        "less" => "lt",
        "greater" => ">",
        "slash" => "/",
        "backslash" => "Bslash",
        "bar" => "Bar",
        "minus" => "-",
        "underscore" => "_",
        "equal" => "=",
        "plus" => "+",
        "bracketleft" => "[",
        "bracketright" => "]",
        "braceleft" => "{",
        "braceright" => "}",
        "semicolon" => ";",
        "colon" => ":",
        "apostrophe" => "'",
        "quotedbl" => "\"",
        "comma" => ",",
        "period" => ".",
        "grave" => "`",
        "asciitilde" => "~",
        "exclam" => "!",
        "at" => "@",
        "numbersign" => "#",
        "dollar" => "$",
        "percent" => "%",
        "asciicircum" => "^",
        "ampersand" => "&",
        "asterisk" => "*",
        "parenleft" => "(",
        "parenright" => ")",
        "question" => "?",
        "gbreve" => "ğ",
        "Gbreve" => "Ğ",
        "scedilla" => "ş",
        "Scedilla" => "Ş",
        "idotless" => "ı",
        "Iabovedot" => "İ",
        "odiaeresis" => "ö",
        "Odiaeresis" => "Ö",
        "udiaeresis" => "ü",
        "Udiaeresis" => "Ü",
        "ccedilla" => "ç",
        "Ccedilla" => "Ç",
        _ => return None,
    };
    Some(mapped.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(keysym: &str, text: Option<&str>, mods: Modifiers) -> KeyEvent {
        KeyEvent {
            evdev: 0,
            keysym: keysym.into(),
            text: text.map(str::to_owned),
            modifiers: mods,
            pressed: true,
            repeat: false,
        }
    }

    #[test]
    fn key_translation_table() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let ctrl = Modifiers { ctrl: true, ..none };
        let alt = Modifiers { alt: true, ..none };
        let logo = Modifiers { logo: true, ..none };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..none
        };
        let all = Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
            logo: true,
        };

        // Release and modifier-only keys produce None.
        let mut released = key("a", Some("a"), none);
        released.pressed = false;
        assert_eq!(nvim_key(&released), None);
        for m in [
            "Shift_L",
            "Control_R",
            "Alt_L",
            "Super_L",
            "ISO_Level3_Shift",
            "dead_circumflex",
        ] {
            assert_eq!(nvim_key(&key(m, None, none)), None);
        }

        // Plain text and `<` escaping.
        assert_eq!(nvim_key(&key("a", Some("a"), none)).as_deref(), Some("a"));
        assert_eq!(nvim_key(&key("A", Some("A"), shift)).as_deref(), Some("A"));
        assert_eq!(
            nvim_key(&key("less", Some("<"), none)).as_deref(),
            Some("<lt>")
        );
        assert_eq!(
            nvim_key(&key("space", Some(" "), none)).as_deref(),
            Some(" ")
        );

        // Turkish characters and AltGr text (alt=false).
        for (sym, ch) in [
            ("gbreve", "ğ"),
            ("Gbreve", "Ğ"),
            ("udiaeresis", "ü"),
            ("Udiaeresis", "Ü"),
            ("scedilla", "ş"),
            ("Scedilla", "Ş"),
            ("idotless", "ı"),
            ("Iabovedot", "İ"),
            ("odiaeresis", "ö"),
            ("Odiaeresis", "Ö"),
            ("ccedilla", "ç"),
            ("Ccedilla", "Ç"),
            ("at", "@"),
            ("EuroSign", "€"),
            ("braceleft", "{"),
        ] {
            assert_eq!(nvim_key(&key(sym, Some(ch), none)).as_deref(), Some(ch));
        }

        // Special keys (including when XKB supplies control text like \r or \x1b).
        assert_eq!(
            nvim_key(&key("Return", Some("\r"), none)).as_deref(),
            Some("<CR>")
        );
        assert_eq!(
            nvim_key(&key("Escape", Some("\x1b"), none)).as_deref(),
            Some("<Esc>")
        );
        assert_eq!(
            nvim_key(&key("BackSpace", Some("\x08"), none)).as_deref(),
            Some("<BS>")
        );
        assert_eq!(
            nvim_key(&key("Tab", Some("\t"), none)).as_deref(),
            Some("<Tab>")
        );
        assert_eq!(
            nvim_key(&key("ISO_Left_Tab", None, shift)).as_deref(),
            Some("<S-Tab>")
        );
        assert_eq!(
            nvim_key(&key("ISO_Left_Tab", None, ctrl)).as_deref(),
            Some("<C-S-Tab>")
        );
        assert_eq!(
            nvim_key(&key("Delete", Some("\x7f"), none)).as_deref(),
            Some("<Del>")
        );
        assert_eq!(
            nvim_key(&key("Insert", None, none)).as_deref(),
            Some("<Insert>")
        );
        assert_eq!(
            nvim_key(&key("Home", None, none)).as_deref(),
            Some("<Home>")
        );
        assert_eq!(nvim_key(&key("End", None, none)).as_deref(), Some("<End>"));
        assert_eq!(
            nvim_key(&key("Prior", None, none)).as_deref(),
            Some("<PageUp>")
        );
        assert_eq!(
            nvim_key(&key("Next", None, none)).as_deref(),
            Some("<PageDown>")
        );
        assert_eq!(nvim_key(&key("Up", None, none)).as_deref(), Some("<Up>"));
        assert_eq!(
            nvim_key(&key("Down", None, shift)).as_deref(),
            Some("<S-Down>")
        );
        assert_eq!(
            nvim_key(&key("Left", None, none)).as_deref(),
            Some("<Left>")
        );
        assert_eq!(
            nvim_key(&key("Right", None, ctrl)).as_deref(),
            Some("<C-Right>")
        );
        assert_eq!(nvim_key(&key("F1", None, none)).as_deref(), Some("<F1>"));
        assert_eq!(nvim_key(&key("F35", None, none)).as_deref(), Some("<F35>"));
        assert_eq!(
            nvim_key(&key("KP_Enter", Some("\r"), none)).as_deref(),
            Some("<kEnter>")
        );
        assert_eq!(nvim_key(&key("KP_5", None, none)).as_deref(), Some("<k5>"));
        assert_eq!(
            nvim_key(&key("KP_Add", None, none)).as_deref(),
            Some("<kPlus>")
        );

        // Modifiers.
        assert_eq!(
            nvim_key(&key("a", Some("\x01"), ctrl)).as_deref(),
            Some("<C-a>")
        );
        assert_eq!(
            nvim_key(&key("A", Some("A"), ctrl_shift)).as_deref(),
            Some("<C-S-a>")
        );
        assert_eq!(
            nvim_key(&key("backslash", Some("\x1c"), ctrl)).as_deref(),
            Some("<C-Bslash>")
        );
        assert_eq!(
            nvim_key(&key("less", Some("<"), ctrl)).as_deref(),
            Some("<C-lt>")
        );
        assert_eq!(
            nvim_key(&key("x", Some("x"), alt)).as_deref(),
            Some("<M-x>")
        );
        assert_eq!(
            nvim_key(&key("k", Some("k"), logo)).as_deref(),
            Some("<D-k>")
        );
        assert_eq!(
            nvim_key(&key("gbreve", None, alt)).as_deref(),
            Some("<M-ğ>")
        );
        assert_eq!(
            nvim_key(&key("space", Some(" "), ctrl)).as_deref(),
            Some("<C-Space>")
        );
        assert_eq!(
            nvim_key(&key("Return", Some("\r"), all)).as_deref(),
            Some("<C-M-S-D-CR>")
        );
    }

    #[test]
    fn mouse_args_format() {
        let args = nvim_mouse(
            MouseButton::Left,
            MouseAction::Press,
            Modifiers {
                ctrl: true,
                alt: true,
                shift: false,
                logo: false,
            },
            GridId(3),
            4,
            9,
        );
        assert_eq!(
            args,
            vec![
                Value::from("left"),
                Value::from("press"),
                Value::from("CM"),
                Value::from(3u64),
                Value::from(4u64),
                Value::from(9u64),
            ]
        );
    }
}
