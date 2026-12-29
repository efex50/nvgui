//! E2E testler için tek kalıcı sanal klavye (`zwp_virtual_keyboard_v1`) ve fare
//! (`zwlr_virtual_pointer_v1`) aracı.
//!
//! Gerçek XKB keymap (varsayılan `tr`) yükler ve stdin'den satır komutları okur:
//! - `type <metin>`
//! - `key ctrl+backslash` (ör. `Return`, `Escape`, `ctrl+w`, `shift+alt+x`)
//! - `click x y [button]` (button: `left`|`right`|`middle` veya evdev kodu)
//! - `drag x1 y1 x2 y2` (sol tuşla)
//! - `press x y` / `release` (sol tuşu basılı tutarak `move`)
//! - `scroll x y dy`
//! - `move x y`
//! - `keydown evdev` / `keyup evdev`
//! - `input-method` (tuşları yakalamadan giriş yöntemi bağlar)
//! - `sleep ms`

use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::protocol::{
    wl_keyboard::KeymapFormat,
    wl_pointer::{Axis, AxisSource, ButtonState},
    wl_registry::{self, WlRegistry},
    wl_seat::WlSeat,
};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2, zwp_input_method_v2::ZwpInputMethodV2,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};
use xkbcommon::xkb;

const EVDEV_KEY_LEFTSHIFT: u32 = 42;
const EVDEV_KEY_LEFTCTRL: u32 = 29;
const EVDEV_KEY_LEFTALT: u32 = 56;
const EVDEV_KEY_RIGHTALT: u32 = 100;
const EVDEV_KEY_LEFTMETA: u32 = 125;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

const KEY_RELEASED: u32 = 0;
const KEY_PRESSED: u32 = 1;

#[derive(Default)]
struct Globals {
    seat: Option<WlSeat>,
    input_method_manager: Option<u32>,
    vkbd_mgr: Option<ZwpVirtualKeyboardManagerV1>,
    vptr_mgr: Option<ZwlrVirtualPointerManagerV1>,
}

wayland_client::delegate_noop!(Globals: ignore ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(Globals: ignore ZwpInputMethodV2);

impl Dispatch<WlRegistry, ()> for Globals {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "zwp_input_method_manager_v2" => state.input_method_manager = Some(name),
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" if state.vkbd_mgr.is_none() => {
                    state.vkbd_mgr = Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_virtual_pointer_manager_v1" if state.vptr_mgr.is_none() => {
                    state.vptr_mgr = Some(registry.bind::<ZwlrVirtualPointerManagerV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for Globals {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wayland_client::protocol::wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for Globals {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for Globals {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for Globals {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for Globals {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[derive(Debug, Clone, Copy)]
struct KeyStroke {
    evdev: u32,
    shift: bool,
    altgr: bool,
    rank: (u8, u32),
}

struct ModBits {
    shift: u32,
    ctrl: u32,
    alt: u32,
    logo: u32,
    altgr: u32,
}

impl ModBits {
    fn from_keymap(keymap: &xkb::Keymap) -> Self {
        let bit = |name: &str| {
            let idx = keymap.mod_get_index(name);
            if idx < 32 { 1u32 << idx } else { 0 }
        };
        Self {
            shift: bit(xkb::MOD_NAME_SHIFT),
            ctrl: bit(xkb::MOD_NAME_CTRL),
            alt: bit(xkb::MOD_NAME_ALT),
            logo: bit(xkb::MOD_NAME_LOGO),
            altgr: bit(xkb::MOD_NAME_ISO_LEVEL3_SHIFT),
        }
    }
}

struct KeyTables {
    chars: HashMap<char, KeyStroke>,
    syms: HashMap<xkb::Keysym, KeyStroke>,
    mods: ModBits,
}

impl KeyTables {
    fn build(keymap: &xkb::Keymap) -> Self {
        let mods = ModBits::from_keymap(keymap);
        let mut chars: HashMap<char, KeyStroke> = HashMap::new();
        let mut syms: HashMap<xkb::Keysym, KeyStroke> = HashMap::new();

        let min_kc = keymap.min_keycode().raw();
        let max_kc = keymap.max_keycode().raw();
        let combos = [
            (0u8, false, false),
            (1u8, true, false),
            (2u8, false, true),
            (3u8, true, true),
        ];

        for (combo_rank, shift, altgr) in combos {
            let mut state = xkb::State::new(keymap);
            let mut depressed = 0u32;
            if shift {
                depressed |= mods.shift;
            }
            if altgr {
                depressed |= mods.altgr;
            }
            state.update_mask(depressed, 0, 0, 0, 0, 0);

            for raw_kc in min_kc..=max_kc {
                if raw_kc < 8 {
                    continue;
                }
                let evdev = raw_kc - 8;
                // Modifiers ve özel yüksek kodlardan önce standart yazım tuşlarını tercih et.
                if evdev == 0 || evdev >= 248 {
                    continue;
                }
                let kc = xkb::Keycode::new(raw_kc);
                let sym = state.key_get_one_sym(kc);
                if sym.raw() == xkb::keysyms::KEY_NoSymbol {
                    continue;
                }
                let name = xkb::keysym_get_name(sym);
                let keypad_penalty = if name.starts_with("KP_") { 10u8 } else { 0u8 };
                let stroke = KeyStroke {
                    evdev,
                    shift,
                    altgr,
                    rank: (combo_rank + keypad_penalty, evdev),
                };

                syms.entry(sym)
                    .and_modify(|cur| {
                        if stroke.rank < cur.rank {
                            *cur = stroke;
                        }
                    })
                    .or_insert(stroke);

                let cp = xkb::keysym_to_utf32(sym);
                if cp != 0
                    && let Some(ch) = char::from_u32(cp)
                {
                    chars
                        .entry(ch)
                        .and_modify(|cur| {
                            if stroke.rank < cur.rank {
                                *cur = stroke;
                            }
                        })
                        .or_insert(stroke);
                }
            }
        }

        Self { chars, syms, mods }
    }
}

struct Args {
    layout: String,
    width: u32,
    height: u32,
}

fn parse_args() -> Result<Args, String> {
    let mut layout = env::var("E2E_LAYOUT").unwrap_or_else(|_| "tr".to_owned());
    let mut width = 1280u32;
    let mut height = 800u32;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--layout" => {
                layout = args.next().ok_or("--layout için değer gerekli")?;
            }
            "--width" => {
                width = args
                    .next()
                    .ok_or("--width için değer gerekli")?
                    .parse()
                    .map_err(|_| "geçersiz --width")?;
            }
            "--height" => {
                height = args
                    .next()
                    .ok_or("--height için değer gerekli")?
                    .parse()
                    .map_err(|_| "geçersiz --height")?;
            }
            other => return Err(format!("bilinmeyen argüman: {other}")),
        }
    }
    Ok(Args {
        layout,
        width: width.max(1),
        height: height.max(1),
    })
}

struct Device {
    conn: Connection,
    vkbd: ZwpVirtualKeyboardV1,
    vptr: ZwlrVirtualPointerV1,
    tables: KeyTables,
    xkb_ctx: xkb::Context,
    width: u32,
    height: u32,
    start: Instant,
    depressed: u32,
    group: u32,
    step_delay: Duration,
}

impl Device {
    fn now_ms(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn flush(&self) -> Result<(), String> {
        self.conn
            .flush()
            .map_err(|e| format!("wayland flush hatası: {e}"))
    }

    fn set_mod_key(&mut self, evdev: u32, mask: u32, pressed: bool) {
        let t = self.now_ms();
        if pressed {
            self.depressed |= mask;
            self.vkbd.key(t, evdev, KEY_PRESSED);
        } else {
            self.depressed &= !mask;
            self.vkbd.key(t, evdev, KEY_RELEASED);
        }
        self.vkbd.modifiers(self.depressed, 0, 0, self.group);
    }

    fn set_group(&mut self, group: u32) -> Result<(), String> {
        self.group = group;
        self.vkbd.modifiers(self.depressed, 0, 0, self.group);
        self.flush()?;
        thread::sleep(self.step_delay);
        Ok(())
    }

    fn set_keymap_layout(&mut self, layout: &str) -> Result<(), String> {
        let keymap = xkb::Keymap::new_from_names(
            &self.xkb_ctx,
            "evdev",
            "pc105",
            layout,
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or_else(|| format!("XKB keymap derlenemedi (layout={layout})"))?;
        let keymap_str = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let (keymap_file, keymap_size) = create_keymap_memfd(&keymap_str)?;
        self.vkbd
            .keymap(KeymapFormat::XkbV1.into(), keymap_file.as_fd(), keymap_size);
        self.group = 0;
        self.depressed = 0;
        self.vkbd.modifiers(0, 0, 0, 0);
        self.tables = KeyTables::build(&keymap);
        self.flush()?;
        thread::sleep(Duration::from_millis(20));
        Ok(())
    }

    fn emit_stroke(
        &mut self,
        evdev: u32,
        ctrl: bool,
        alt: bool,
        logo: bool,
        shift: bool,
        altgr: bool,
    ) -> Result<(), String> {
        if ctrl {
            self.set_mod_key(EVDEV_KEY_LEFTCTRL, self.tables.mods.ctrl, true);
        }
        if alt {
            self.set_mod_key(EVDEV_KEY_LEFTALT, self.tables.mods.alt, true);
        }
        if logo {
            self.set_mod_key(EVDEV_KEY_LEFTMETA, self.tables.mods.logo, true);
        }
        if shift {
            self.set_mod_key(EVDEV_KEY_LEFTSHIFT, self.tables.mods.shift, true);
        }
        if altgr {
            self.set_mod_key(EVDEV_KEY_RIGHTALT, self.tables.mods.altgr, true);
        }

        let t_down = self.now_ms();
        self.vkbd.key(t_down, evdev, KEY_PRESSED);
        self.flush()?;
        thread::sleep(self.step_delay);

        let t_up = self.now_ms();
        self.vkbd.key(t_up, evdev, KEY_RELEASED);

        if altgr {
            self.set_mod_key(EVDEV_KEY_RIGHTALT, self.tables.mods.altgr, false);
        }
        if shift {
            self.set_mod_key(EVDEV_KEY_LEFTSHIFT, self.tables.mods.shift, false);
        }
        if logo {
            self.set_mod_key(EVDEV_KEY_LEFTMETA, self.tables.mods.logo, false);
        }
        if alt {
            self.set_mod_key(EVDEV_KEY_LEFTALT, self.tables.mods.alt, false);
        }
        if ctrl {
            self.set_mod_key(EVDEV_KEY_LEFTCTRL, self.tables.mods.ctrl, false);
        }
        self.flush()?;
        thread::sleep(self.step_delay);
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), String> {
        for ch in text.chars() {
            let stroke = match ch {
                '\n' => self
                    .tables
                    .syms
                    .get(&xkb::Keysym::new(xkb::keysyms::KEY_Return))
                    .copied(),
                '\t' => self
                    .tables
                    .syms
                    .get(&xkb::Keysym::new(xkb::keysyms::KEY_Tab))
                    .copied(),
                _ => self.tables.chars.get(&ch).copied(),
            };
            let Some(s) = stroke else {
                return Err(format!(
                    "karakter aktif keymap'te bulunamadı: {ch:?} (U+{:04X})",
                    ch as u32
                ));
            };
            self.emit_stroke(s.evdev, false, false, false, s.shift, s.altgr)?;
        }
        Ok(())
    }

    fn send_combo(&mut self, spec: &str) -> Result<(), String> {
        let parts: Vec<&str> = spec.split('+').filter(|s| !s.is_empty()).collect();
        let Some((key_name, mod_parts)) = parts.split_last() else {
            return Err(format!("boş key komutu: {spec}"));
        };
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut logo = false;
        let mut altgr = false;

        for m in mod_parts {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                "super" | "logo" | "meta" => logo = true,
                "altgr" => altgr = true,
                other => return Err(format!("bilinmeyen modifier: {other}")),
            }
        }

        let resolved = resolve_keysym(key_name);
        let stroke = if let Some(sym) = resolved {
            self.tables.syms.get(&sym).copied()
        } else if key_name.chars().count() == 1 {
            let ch = key_name.chars().next().unwrap_or('\0');
            self.tables.chars.get(&ch).copied()
        } else {
            None
        };
        let Some(s) = stroke else {
            return Err(format!("tuş aktif keymap'te bulunamadı: {key_name}"));
        };
        self.emit_stroke(s.evdev, ctrl, alt, logo, shift || s.shift, altgr || s.altgr)
    }

    fn move_to(&self, x: u32, y: u32) -> Result<(), String> {
        self.vptr
            .motion_absolute(self.now_ms(), x, y, self.width, self.height);
        self.vptr.frame();
        self.flush()
    }

    fn click(&self, x: u32, y: u32, button: u32) -> Result<(), String> {
        self.vptr
            .motion_absolute(self.now_ms(), x, y, self.width, self.height);
        self.vptr.frame();
        self.flush()?;
        thread::sleep(Duration::from_millis(10));
        self.vptr
            .button(self.now_ms(), button, ButtonState::Pressed);
        self.vptr.frame();
        self.flush()?;
        thread::sleep(Duration::from_millis(15));
        self.vptr
            .button(self.now_ms(), button, ButtonState::Released);
        self.vptr.frame();
        self.flush()
    }

    fn drag(&self, from: (u32, u32), to: (u32, u32)) -> Result<(), String> {
        const STEPS: i64 = 12;
        self.move_to(from.0, from.1)?;
        thread::sleep(Duration::from_millis(15));
        self.vptr
            .button(self.now_ms(), BTN_LEFT, ButtonState::Pressed);
        self.vptr.frame();
        self.flush()?;
        let at = |a: u32, b: u32, i: i64| {
            (i64::from(a) + (i64::from(b) - i64::from(a)) * i / STEPS) as u32
        };
        for i in 1..=STEPS {
            thread::sleep(Duration::from_millis(12));
            self.move_to(at(from.0, to.0, i), at(from.1, to.1, i))?;
        }
        thread::sleep(Duration::from_millis(15));
        self.vptr
            .button(self.now_ms(), BTN_LEFT, ButtonState::Released);
        self.vptr.frame();
        self.flush()
    }

    fn button(&self, state: ButtonState) -> Result<(), String> {
        self.vptr.button(self.now_ms(), BTN_LEFT, state);
        self.vptr.frame();
        self.flush()
    }

    fn scroll(&self, x: u32, y: u32, dy: f64) -> Result<(), String> {
        self.vptr
            .motion_absolute(self.now_ms(), x, y, self.width, self.height);
        self.vptr.frame();
        self.flush()?;
        thread::sleep(Duration::from_millis(10));
        let now = self.now_ms();
        self.vptr.axis_source(AxisSource::Wheel);
        let discrete = if dy > 0.0 {
            1
        } else if dy < 0.0 {
            -1
        } else {
            0
        };
        if discrete != 0 {
            self.vptr
                .axis_discrete(now, Axis::VerticalScroll, dy, discrete);
        } else {
            self.vptr.axis(now, Axis::VerticalScroll, dy);
        }
        self.vptr.frame();
        self.flush()
    }

    fn exec_line(&mut self, line: &str) -> Result<(), String> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return Ok(());
        }
        if let Some(text) = trimmed.strip_prefix("type ") {
            return self.type_text(text);
        }
        if let Some(spec) = trimmed.strip_prefix("key ") {
            return self.send_combo(spec.trim());
        }
        let mut parts = trimmed.split_whitespace();
        let Some(cmd) = parts.next() else {
            return Ok(());
        };
        match cmd {
            "move" => {
                let x = parse_u32(parts.next(), "move x")?;
                let y = parse_u32(parts.next(), "move y")?;
                self.move_to(x, y)
            }
            "click" => {
                let x = parse_u32(parts.next(), "click x")?;
                let y = parse_u32(parts.next(), "click y")?;
                let btn = match parts.next() {
                    None | Some("left") | Some("1") => BTN_LEFT,
                    Some("right") | Some("3") => BTN_RIGHT,
                    Some("middle") | Some("2") => BTN_MIDDLE,
                    Some(raw) => raw
                        .parse::<u32>()
                        .map_err(|_| format!("geçersiz fare düğmesi: {raw}"))?,
                };
                self.click(x, y, btn)
            }
            "drag" => {
                let mut next = || parse_u32(parts.next(), "drag koordinatı");
                let from = (next()?, next()?);
                let to = (next()?, next()?);
                self.drag(from, to)
            }
            "press" => {
                let mut next = || parse_u32(parts.next(), "press koordinatı");
                let (x, y) = (next()?, next()?);
                self.move_to(x, y)?;
                thread::sleep(Duration::from_millis(15));
                self.button(ButtonState::Pressed)
            }
            "release" => self.button(ButtonState::Released),
            "scroll" => {
                let x = parse_u32(parts.next(), "scroll x")?;
                let y = parse_u32(parts.next(), "scroll y")?;
                let dy = parts
                    .next()
                    .ok_or("scroll dy eksik")?
                    .parse::<f64>()
                    .map_err(|_| "geçersiz scroll dy")?;
                self.scroll(x, y, dy)
            }
            "group" => {
                let g = parse_u32(parts.next(), "group")?;
                self.set_group(g)
            }
            "keymap" => {
                let layout = parts.next().ok_or("keymap layout eksik")?;
                self.set_keymap_layout(layout)
            }
            "keydown" | "keyup" => {
                let evdev = parse_u32(parts.next(), "evdev")?;
                let state = if cmd == "keydown" {
                    KEY_PRESSED
                } else {
                    KEY_RELEASED
                };
                self.vkbd.key(self.now_ms(), evdev, state);
                self.flush()
            }
            "raw" => {
                let evdev = parse_u32(parts.next(), "raw evdev")?;
                self.emit_stroke(evdev, false, false, false, false, false)
            }
            "sleep" => {
                let ms = parse_u32(parts.next(), "sleep ms")?;
                thread::sleep(Duration::from_millis(u64::from(ms)));
                Ok(())
            }
            other => Err(format!("bilinmeyen komut: {other}")),
        }
    }
}

fn parse_u32(raw: Option<&str>, label: &str) -> Result<u32, String> {
    raw.ok_or_else(|| format!("{label} eksik"))?
        .parse::<u32>()
        .map_err(|_| format!("geçersiz {label}"))
}

fn resolve_keysym(name: &str) -> Option<xkb::Keysym> {
    let alias = match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => "Return",
        "esc" | "escape" => "Escape",
        "bs" | "backspace" => "BackSpace",
        "tab" => "Tab",
        "space" => "space",
        "backslash" => "backslash",
        "slash" => "slash",
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        "home" => "Home",
        "end" => "End",
        "pageup" | "prior" => "Prior",
        "pagedown" | "next" => "Next",
        "delete" | "del" => "Delete",
        _ => name,
    };
    let sym = xkb::keysym_from_name(alias, xkb::KEYSYM_NO_FLAGS);
    if sym.raw() != xkb::keysyms::KEY_NoSymbol {
        return Some(sym);
    }
    let sym_ci = xkb::keysym_from_name(alias, xkb::KEYSYM_CASE_INSENSITIVE);
    if sym_ci.raw() != xkb::keysyms::KEY_NoSymbol {
        return Some(sym_ci);
    }
    None
}

fn create_keymap_memfd(keymap_text: &str) -> Result<(File, u32), String> {
    let fd = memfd_create("vkbd-keymap", MemfdFlags::CLOEXEC)
        .map_err(|e| format!("memfd_create başarısız: {e}"))?;
    let mut file = File::from(fd);
    let mut bytes = keymap_text.as_bytes().to_vec();
    if bytes.last() != Some(&0) {
        bytes.push(0);
    }
    let size = u32::try_from(bytes.len()).map_err(|_| "keymap çok büyük")?;
    file.write_all(&bytes)
        .map_err(|e| format!("keymap yazılamadı: {e}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("keymap seek hatası: {e}"))?;
    Ok((file, size))
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let xkb_ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_names(
        &xkb_ctx,
        "evdev",
        "pc105",
        &args.layout,
        "",
        None,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .ok_or_else(|| format!("XKB keymap derlenemedi (layout={})", args.layout))?;
    let keymap_str = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
    let tables = KeyTables::build(&keymap);

    let conn = Connection::connect_to_env().map_err(|e| format!("wayland bağlantısı yok: {e}"))?;
    let display = conn.display();
    let mut queue = conn.new_event_queue::<Globals>();
    let qh = queue.handle();
    let registry = display.get_registry(&qh, ());
    let mut globals = Globals::default();
    queue
        .roundtrip(&mut globals)
        .map_err(|e| format!("wayland roundtrip hatası: {e}"))?;

    let seat = globals.seat.clone().ok_or("wl_seat bulunamadı")?;
    let vkbd_mgr = globals
        .vkbd_mgr
        .clone()
        .ok_or("zwp_virtual_keyboard_manager_v1 bulunamadı")?;
    let vptr_mgr = globals
        .vptr_mgr
        .clone()
        .ok_or("zwlr_virtual_pointer_manager_v1 bulunamadı")?;

    let vkbd = vkbd_mgr.create_virtual_keyboard(&seat, &qh, ());
    let vptr = vptr_mgr.create_virtual_pointer(Some(&seat), &qh, ());

    let (keymap_file, keymap_size) = create_keymap_memfd(&keymap_str)?;
    vkbd.keymap(KeymapFormat::XkbV1.into(), keymap_file.as_fd(), keymap_size);
    queue
        .roundtrip(&mut globals)
        .map_err(|e| format!("vkbd kurulum roundtrip hatası: {e}"))?;

    let mut device = Device {
        conn,
        vkbd,
        vptr,
        tables,
        xkb_ctx,
        width: args.width,
        height: args.height,
        start: Instant::now(),
        depressed: 0,
        group: 0,
        step_delay: Duration::from_millis(8),
    };

    let mut _input_method = None;
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| format!("stdin okuma hatası: {e}"))?;
        if line == "input-method" {
            let Some(name) = globals.input_method_manager.take() else {
                eprintln!("Giriş yöntemi bağlanamadı");
                continue;
            };
            let manager = registry.bind::<ZwpInputMethodManagerV2, _, _>(name, 1, &qh, ());
            _input_method = Some(manager.get_input_method(&seat, &qh, ()));
            queue.roundtrip(&mut globals).map_err(|e| e.to_string())?;
        } else {
            device.exec_line(&line)?;
        }
    }

    let _ = device.flush();
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("vkbd: {err}");
            ExitCode::FAILURE
        }
    }
}
