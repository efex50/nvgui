//! Host Wayland compositor'undan kısa ömürlü bir `wayland-client` bağlantısıyla
//! XKB keymap metnini okur. Başarısız olursa `None` döner (Smithay `XKB_DEFAULT_*` kullanır).

use std::fs::File;
use std::os::unix::fs::FileExt;

use wayland_client::protocol::{
    wl_keyboard::{self, WlKeyboard},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

const MAX_KEYMAP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct KeymapState {
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    keymap: Option<String>,
}

impl Dispatch<WlRegistry, ()> for KeymapState {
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
            && interface == "wl_seat"
            && state.seat.is_none()
        {
            let seat = registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ());
            state.seat = Some(seat);
        }
    }
}

impl Dispatch<WlSeat, ()> for KeymapState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event
            && let WEnum::Value(caps) = capabilities
            && caps.contains(wl_seat::Capability::Keyboard)
            && state.keyboard.is_none()
        {
            state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
}

impl Dispatch<WlKeyboard, ()> for KeymapState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { format, fd, size } = event
            && format == WEnum::Value(wl_keyboard::KeymapFormat::XkbV1)
        {
            let len = size as usize;
            if len == 0 || len > MAX_KEYMAP_BYTES {
                tracing::warn!(size, "host keymap boyutu geçersiz");
                return;
            }
            let file = File::from(fd);
            let mut buf = vec![0u8; len];
            if let Err(err) = file.read_exact_at(&mut buf, 0) {
                tracing::warn!(error = %err, "host keymap FD okunamadı");
                return;
            }
            if let Some(nul) = buf.iter().position(|&b| b == 0) {
                buf.truncate(nul);
            }
            match String::from_utf8(buf) {
                Ok(text) if !text.is_empty() => state.keymap = Some(text),
                Ok(_) => tracing::warn!("host keymap boş"),
                Err(err) => tracing::warn!(error = %err, "host keymap UTF-8 değil"),
            }
        }
    }
}

pub fn fetch_host_keymap() -> Option<String> {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(error = %err, "wayland bağlantısı kurulamadı; XKB_DEFAULT_* kullanılacak");
            return None;
        }
    };

    let display = conn.display();
    let mut queue = conn.new_event_queue::<KeymapState>();
    let qh = queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = KeymapState::default();

    for round in 0..3 {
        if let Err(err) = queue.roundtrip(&mut state) {
            tracing::warn!(round, error = %err, "host keymap roundtrip hatası");
            break;
        }
        if state.keymap.is_some() {
            break;
        }
        if round == 0 && state.seat.is_none() {
            break;
        }
        if round == 1 && state.keyboard.is_none() {
            break;
        }
    }

    if let Some(kb) = state.keyboard.take() {
        kb.release();
    }
    if let Some(seat) = state.seat.take() {
        seat.release();
    }
    let _ = conn.flush();

    if state.keymap.is_some() {
        tracing::info!("host XKB keymap alındı");
    } else {
        tracing::warn!("host XKB keymap alınamadı; XKB_DEFAULT_* kullanılacak");
    }
    state.keymap
}
