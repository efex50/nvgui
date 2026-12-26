//! Passthrough modundan çıkaran tuş dizileri (`<C-\>`, `<Esc><Esc>`).

use crate::input::{KeyEvent, Modifiers};
use crate::keysym::char_to_xkb_name;
use std::time::Duration;

/// Tutulan ilk tuş, dizi tamamlanmazsa bu süre sonunda uygulamaya iletilir.
pub const DEFAULT_ESCAPE_TIMEOUT: Duration = Duration::from_millis(300);

/// Kaçış dizisinin tek tuşu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscapeKey {
    pub keysym: String,
    pub modifiers: Modifiers,
}

impl Default for EscapeKey {
    fn default() -> Self {
        Self {
            keysym: "backslash".to_owned(),
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        }
    }
}

impl EscapeKey {
    pub fn matches(&self, key: &KeyEvent) -> bool {
        key.keysym == self.keysym && key.modifiers == self.modifiers
    }
}

pub type EscapeSequence = Vec<EscapeKey>;

pub fn default_sequences() -> Vec<EscapeSequence> {
    let esc = EscapeKey {
        keysym: "Escape".to_owned(),
        modifiers: Modifiers::default(),
    };
    vec![vec![EscapeKey::default()], vec![esc.clone(), esc]]
}

/// Neovim tuş gösterimini çözer. Tanınmayan gösterimde `None` döner.
pub fn parse_sequence(notation: &str) -> Option<EscapeSequence> {
    let mut keys = Vec::new();
    let mut rest = notation;
    while let Some(first) = rest.chars().next() {
        if first == '<'
            && let Some(end) = rest.find('>')
        {
            keys.push(parse_bracketed(&rest[1..end])?);
            rest = &rest[end + 1..];
        } else {
            keys.push(char_key(first, Modifiers::default()));
            rest = &rest[first.len_utf8()..];
        }
    }
    (!keys.is_empty()).then_some(keys)
}

fn parse_bracketed(mut body: &str) -> Option<EscapeKey> {
    let mut modifiers = Modifiers::default();
    while let Some((prefix, rest)) = body.split_once('-')
        && !rest.is_empty()
    {
        match prefix.to_ascii_uppercase().as_str() {
            "C" => modifiers.ctrl = true,
            "S" => modifiers.shift = true,
            "A" | "M" => modifiers.alt = true,
            "D" => modifiers.logo = true,
            _ => return None,
        }
        body = rest;
    }
    let mut chars = body.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        // Neovim'de olduğu gibi <C-A> ile <C-a> aynıdır.
        let ch = if modifiers.ctrl && !modifiers.shift {
            ch.to_ascii_lowercase()
        } else {
            ch
        };
        return Some(char_key(ch, modifiers));
    }
    let keysym = match body.to_ascii_lowercase().as_str() {
        "esc" => "Escape",
        "cr" | "enter" | "return" => "Return",
        "tab" => "Tab",
        "bs" => "BackSpace",
        "del" => "Delete",
        "space" => "space",
        "bslash" => "backslash",
        "lt" => "less",
        "bar" => "bar",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "Prior",
        "pagedown" => "Next",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
            return Some(EscapeKey {
                keysym: format!("F{}", &f[1..]),
                modifiers,
            });
        }
        _ => return None,
    };
    Some(EscapeKey {
        keysym: keysym.to_owned(),
        modifiers,
    })
}

fn char_key(ch: char, mut modifiers: Modifiers) -> EscapeKey {
    // Büyük harf host'tan Shift ile birlikte gelir.
    modifiers.shift |= ch.is_uppercase();
    EscapeKey {
        keysym: char_to_xkb_name(ch),
        modifiers,
    }
}

pub(crate) fn is_modifier_key(keysym: &str) -> bool {
    ["Shift_", "Control_", "Alt_", "Super_", "Meta_", "Hyper_"]
        .iter()
        .any(|p| keysym.starts_with(p))
        || matches!(
            keysym,
            "ISO_Level3_Shift" | "ISO_Level5_Shift" | "Caps_Lock"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_neovim_notation() {
        assert_eq!(parse_sequence("<C-\\>"), Some(vec![EscapeKey::default()]));
        let esc = parse_sequence("<esc><Esc>").unwrap();
        assert_eq!(esc, default_sequences()[1]);
        let jk: Vec<_> = parse_sequence("jk").unwrap();
        assert_eq!((jk[0].keysym.as_str(), jk[1].keysym.as_str()), ("j", "k"));
        let f = &parse_sequence("<C-S-F12>").unwrap()[0];
        assert!(f.keysym == "F12" && f.modifiers.ctrl && f.modifiers.shift);
        assert_eq!(parse_sequence("<C-A>"), parse_sequence("<C-a>"));
        assert_eq!(parse_sequence("<C-->").unwrap()[0].keysym, "minus");
        assert_eq!(parse_sequence(""), None);
        assert_eq!(parse_sequence("<Bilinmeyen>"), None);
    }
}
