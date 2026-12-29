//! Host Wayland compositor'undan canlı bir `wayland-client` bağlantısıyla
//! XKB keymap metnini ve düzen grubunu (`wl_keyboard.modifiers.group`) izler.
//! Başlangıçta keymap alınamazsa `None` döner (Smithay `XKB_DEFAULT_*` kullanır).

use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use calloop::channel::{self, Event as ChannelEvent};
use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{
    wl_keyboard::{self, WlKeyboard},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use xkbcommon::xkb;

const MAX_KEYMAP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub enum HostKeymapEvent {
    Keymap(String),
    Group(u32),
}

struct WatcherState {
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    keymap: Option<String>,
    group: Option<u32>,
    last_sent_keymap: Option<String>,
    last_sent_group: Option<u32>,
    on_event: Option<Box<dyn Fn(HostKeymapEvent) + Send>>,
    /// `(rate, delay)`: host'un tuş tekrar ayarı.
    repeat: Option<(i32, i32)>,
    on_repeat: Option<RepeatCallback>,
}

type RepeatCallback = Box<dyn Fn(i32, i32) + Send>;

impl WatcherState {
    fn new() -> Self {
        Self {
            seat: None,
            keyboard: None,
            keymap: None,
            group: None,
            last_sent_keymap: None,
            last_sent_group: None,
            on_event: None,
            repeat: None,
            on_repeat: None,
        }
    }

    fn emit_keymap(&mut self, text: String) {
        if self.last_sent_keymap.as_deref() == Some(text.as_str()) {
            return;
        }
        self.keymap = Some(text.clone());
        if let Some(cb) = &self.on_event {
            self.last_sent_keymap = Some(text.clone());
            cb(HostKeymapEvent::Keymap(text));
        }
    }

    fn emit_group(&mut self, group: u32) {
        if self.last_sent_group == Some(group) {
            return;
        }
        self.group = Some(group);
        if let Some(cb) = &self.on_event {
            self.last_sent_group = Some(group);
            cb(HostKeymapEvent::Group(group));
        }
    }
}

impl Dispatch<WlRegistry, ()> for WatcherState {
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

impl Dispatch<WlSeat, ()> for WatcherState {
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

impl Dispatch<WlKeyboard, ()> for WatcherState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    return;
                }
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
                    Ok(text) if !text.is_empty() => state.emit_keymap(text),
                    Ok(_) => tracing::warn!("host keymap boş"),
                    Err(err) => tracing::warn!(error = %err, "host keymap UTF-8 değil"),
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat = Some((rate, delay));
                if let Some(cb) = &state.on_repeat {
                    cb(rate, delay);
                }
            }
            wl_keyboard::Event::Modifiers { group, .. } => {
                state.emit_group(group);
            }
            _ => {}
        }
    }
}

pub struct KeymapWatcher {
    stop_tx: channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for KeymapWatcher {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

pub struct InitialKeymap {
    pub keymap: Option<String>,
    pub group: u32,
    pub watcher: Option<KeymapWatcher>,
}

/// Host Wayland bağlantısını açar, ilk keymap'i okur ve ardından arka planda
/// canlı `keymap` ile `modifiers.group` değişikliklerini izler.
pub fn start_keymap_watcher(on_event: impl Fn(HostKeymapEvent) + Send + 'static) -> InitialKeymap {
    start_keyboard_watcher(on_event, |_, _| {})
}

/// [`start_keymap_watcher`] ile aynı; ayrıca tuş tekrar ayarını `(rate, delay)` olarak bildirir.
pub fn start_keyboard_watcher(
    on_event: impl Fn(HostKeymapEvent) + Send + 'static,
    on_repeat: impl Fn(i32, i32) + Send + 'static,
) -> InitialKeymap {
    let (stop_tx, stop_rx) = channel::channel::<()>();
    let (init_tx, init_rx) = mpsc::sync_channel::<(Option<String>, u32, bool)>(1);

    let thread = thread::Builder::new()
        .name("nvgui-keymap".to_owned())
        .spawn(move || {
            run_watcher(stop_rx, init_tx, Box::new(on_event), Box::new(on_repeat));
        });

    let handle = match thread {
        Ok(h) => h,
        Err(err) => {
            tracing::warn!(error = %err, "keymap izleyici thread başlatılamadı");
            return InitialKeymap {
                keymap: None,
                group: 0,
                watcher: None,
            };
        }
    };

    let (keymap, group, keep_alive) = init_rx.recv().unwrap_or((None, 0, false));
    let watcher = if keep_alive {
        Some(KeymapWatcher {
            stop_tx,
            thread: Some(handle),
        })
    } else {
        let _ = handle.join();
        None
    };

    if keymap.is_some() {
        tracing::info!(group, "host XKB keymap alındı");
    } else {
        tracing::warn!("host XKB keymap alınamadı; XKB_DEFAULT_* kullanılacak");
    }

    InitialKeymap {
        keymap,
        group,
        watcher,
    }
}

fn run_watcher(
    stop_rx: channel::Channel<()>,
    init_tx: mpsc::SyncSender<(Option<String>, u32, bool)>,
    on_event: Box<dyn Fn(HostKeymapEvent) + Send>,
    on_repeat: RepeatCallback,
) {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(error = %err, "wayland bağlantısı kurulamadı; XKB_DEFAULT_* kullanılacak");
            let _ = init_tx.send((None, 0, false));
            return;
        }
    };

    let display = conn.display();
    let mut queue = conn.new_event_queue::<WatcherState>();
    let qh = queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = WatcherState::new();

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

    if state.keyboard.is_none() {
        if let Some(seat) = state.seat.take() {
            seat.release();
        }
        let _ = conn.flush();
        let _ = init_tx.send((state.keymap.take(), state.group.unwrap_or(0), false));
        return;
    }

    let initial_keymap = state.keymap.clone();
    let initial_group = state.group.unwrap_or(0);
    state.last_sent_keymap = initial_keymap.clone();
    state.last_sent_group = state.group;
    state.on_event = Some(on_event);
    if let Some((rate, delay)) = state.repeat {
        on_repeat(rate, delay);
    }
    state.on_repeat = Some(on_repeat);

    let wayland_fd = match conn.as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(err) => {
            tracing::warn!(error = %err, "wayland fd kopyalanamadı; canlı keymap izleme kapalı");
            let _ = init_tx.send((initial_keymap, initial_group, false));
            return;
        }
    };

    let mut event_loop: EventLoop<'_, ()> = match EventLoop::try_new() {
        Ok(el) => el,
        Err(err) => {
            tracing::warn!(error = %err, "keymap calloop başlatılamadı");
            let _ = init_tx.send((initial_keymap, initial_group, false));
            return;
        }
    };
    let loop_handle = event_loop.handle();
    let stop_flag = std::rc::Rc::new(std::cell::Cell::new(false));
    let wl_ready = std::rc::Rc::new(std::cell::Cell::new(false));

    let stop_flag_cb = std::rc::Rc::clone(&stop_flag);
    if loop_handle
        .insert_source(stop_rx, move |event, _, _| match event {
            ChannelEvent::Msg(()) | ChannelEvent::Closed => stop_flag_cb.set(true),
        })
        .is_err()
    {
        let _ = init_tx.send((initial_keymap, initial_group, false));
        return;
    }

    let wl_ready_cb = std::rc::Rc::clone(&wl_ready);
    if loop_handle
        .insert_source(
            Generic::new(wayland_fd, Interest::READ, Mode::Level),
            move |_, _, _| {
                wl_ready_cb.set(true);
                Ok(PostAction::Continue)
            },
        )
        .is_err()
    {
        let _ = init_tx.send((initial_keymap, initial_group, false));
        return;
    }

    let _ = init_tx.send((initial_keymap, initial_group, true));

    while !stop_flag.get() {
        if queue.dispatch_pending(&mut state).is_err() {
            break;
        }
        if conn.flush().is_err() {
            break;
        }
        wl_ready.set(false);
        if event_loop.dispatch(None, &mut ()).is_err() {
            break;
        }
        if stop_flag.get() {
            break;
        }
        if wl_ready.get() {
            if let Some(guard) = queue.prepare_read() {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(err) => {
                        tracing::debug!(error = %err, "host keymap bağlantısı kapandı");
                        break;
                    }
                }
            }
            if queue.dispatch_pending(&mut state).is_err() {
                break;
            }
        }
    }

    if let Some(kb) = state.keyboard.take() {
        kb.release();
    }
    if let Some(seat) = state.seat.take() {
        seat.release();
    }
    let _ = conn.flush();
}

/// Sway gibi compositor'lar `wl_keyboard.modifiers`'ı yalnızca odaklı yüzeye gönderdiğinden,
/// winit'in `(evdev, logical_key)` çıktısını aktif XKB keymap'teki layout gruplarıyla
/// karşılaştırarak çoklu düzen (`tr,us`) grup değişimini ilk tuş vuruşunda yakalar.
pub struct LayoutGroupDetector {
    ctx: xkb::Context,
    keymap: Option<xkb::Keymap>,
    shift_mask: u32,
    current_group: u32,
}

impl Default for LayoutGroupDetector {
    fn default() -> Self {
        Self {
            ctx: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            keymap: None,
            shift_mask: 0,
            current_group: 0,
        }
    }
}

impl LayoutGroupDetector {
    pub fn set_keymap(&mut self, text: &str) {
        let compiled = xkb::Keymap::new_from_string(
            &self.ctx,
            text.to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        );
        if let Some(km) = compiled {
            let idx = km.mod_get_index(xkb::MOD_NAME_SHIFT);
            self.shift_mask = if idx < 32 { 1u32 << idx } else { 0 };
            let num = km.num_layouts();
            if self.current_group >= num {
                self.current_group = 0;
            }
            self.keymap = Some(km);
        }
    }

    pub fn set_group(&mut self, group: u32) {
        if let Some(km) = &self.keymap {
            self.current_group = if group < km.num_layouts() { group } else { 0 };
        } else {
            self.current_group = group;
        }
    }

    pub fn current_group(&self) -> u32 {
        self.current_group
    }

    /// Karakter mevcut gruptan farklı bir layout grubuna aitse `Some(yeni_grup)` döner.
    pub fn observe_key(&mut self, evdev: u32, ch: char, shift: bool) -> Option<u32> {
        let km = self.keymap.as_ref()?;
        let num = km.num_layouts();
        if num <= 1 || evdev == 0 {
            return None;
        }
        let kc = xkb::Keycode::new(evdev.saturating_add(8));
        let depressed = if shift { self.shift_mask } else { 0 };
        let matches_group = |group: u32| -> bool {
            let mut st = xkb::State::new(km);
            st.update_mask(depressed, 0, 0, 0, 0, group);
            let sym = st.key_get_one_sym(kc);
            xkb::keysym_to_utf32(sym) == u32::from(ch)
        };

        if matches_group(self.current_group) {
            return None;
        }
        for group in 0..num {
            if group != self.current_group && matches_group(group) {
                self.current_group = group;
                return Some(group);
            }
        }
        None
    }
}
