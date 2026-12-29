//! Pano, yapıştırma tuşu, bırakma ve tam ekran: gerçek Wayland istemcileriyle.

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use nvgui_core::{
    clipboard::{Data, PNG, Pipe, URI},
    geometry::{Point, Size},
    id::{ImageKey, PartId, SurfaceRef},
    input::{KeyEvent, Modifiers},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_buffer, wl_compositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use super::{TempDir, sref};
use crate::{Config, SpawnSpec, WaylandCmd, WaylandEvent, WaylandHandle, start};

const WAIT: Duration = Duration::from_secs(8);
const TEXT: &str = "text/plain;charset=utf-8";

/// İstemcinin kopyaladığı içeriği nasıl verdiği.
#[derive(Clone)]
enum Serve {
    All(Arc<Vec<u8>>),
    /// Yarısını yazıp boruyu kapatır.
    Half(Arc<Vec<u8>>),
}

#[derive(Default)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<WlDataDeviceManager>,
    configured: bool,
    fullscreen: bool,
    serial: u32,
    focused: bool,
    /// (evdev, basılı)
    keys: Vec<(u32, bool)>,
    mods: u32,
    offered: Vec<(WlDataOffer, Vec<String>)>,
    selection: Option<(WlDataOffer, Vec<String>)>,
    drag: Option<(WlDataOffer, Vec<String>)>,
    dropped: bool,
    serve: Option<Serve>,
    accept_drag: bool,
}

struct Client {
    queue: EventQueue<State>,
    state: State,
    conn: Connection,
    device: WlDataDevice,
    surface: wl_surface::WlSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    _keyboard: wl_keyboard::WlKeyboard,
    _buffer: wl_buffer::WlBuffer,
}

impl Client {
    fn connect(socket: &std::path::Path) -> Self {
        let stream = UnixStream::connect(socket).expect("yüzey soketine bağlanılamadı");
        let conn = Connection::from_socket(stream).expect("wayland bağlantısı");
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut state = State {
            accept_drag: true,
            ..State::default()
        };
        queue.roundtrip(&mut state).unwrap();
        let seat = state.seat.clone().unwrap();
        let keyboard = seat.get_keyboard(&qh, ());
        let device = state
            .manager
            .as_ref()
            .unwrap()
            .get_data_device(&seat, &qh, ());
        let surface = state.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = state
            .wm
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_app_id("nvgui-test".into());
        surface.commit();
        queue.roundtrip(&mut state).unwrap();
        assert!(state.configured, "configure gelmedi");
        let file = tempfile(64 * 64 * 4);
        let pool = state
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), 64 * 64 * 4, &qh, ());
        let buffer = pool.create_buffer(0, 64, 64, 256, wl_shm::Format::Argb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        queue.roundtrip(&mut state).unwrap();
        Self {
            queue,
            state,
            conn,
            device,
            surface,
            toplevel,
            _keyboard: keyboard,
            _buffer: buffer,
        }
    }

    fn sync(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("roundtrip");
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&State) -> bool) {
        let end = Instant::now() + WAIT;
        while !done(&self.state) {
            assert!(Instant::now() < end, "zaman aşımı: {what}");
            self.sync();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn copy(&mut self, mimes: &[&str], serve: Serve) -> WlDataSource {
        let qh = self.queue.handle();
        let source = self
            .state
            .manager
            .as_ref()
            .unwrap()
            .create_data_source(&qh, ());
        for mime in mimes {
            source.offer((*mime).into());
        }
        self.state.serve = Some(serve);
        self.device.set_selection(Some(&source), self.state.serial);
        self.sync();
        source
    }

    /// Seçimi ister; dönen boru ucu okunur.
    fn receive(&mut self, mime: &str) -> std::io::PipeReader {
        let (read, write) = std::io::pipe().unwrap();
        let (offer, _) = self.state.selection.as_ref().expect("seçim yok");
        offer.receive(mime.into(), write.as_fd());
        self.conn.flush().unwrap();
        drop(write);
        self.sync();
        read
    }

    /// Kaynak istemcinin `send` olayını işleyebilmesi için okurken iki ucu da döndürür.
    fn drain(&mut self, mut read: std::io::PipeReader, source: Option<&mut Client>) -> Vec<u8> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            read.read_to_end(&mut out).unwrap();
            let _ = tx.send(out);
        });
        let end = Instant::now() + WAIT;
        let mut source = source;
        loop {
            if let Ok(out) = rx.try_recv() {
                return out;
            }
            assert!(Instant::now() < end, "içerik gelmedi");
            if let Some(source) = source.as_deref_mut() {
                source.sync();
            }
            self.sync();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn tempfile(len: usize) -> File {
    let fd = rustix::fs::memfd_create("nvgui-test", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
    rustix::fs::ftruncate(&fd, len as u64).unwrap();
    File::from(fd)
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        r: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = e
        {
            match interface.as_str() {
                "wl_compositor" => s.compositor = Some(r.bind(name, 4, q, ())),
                "wl_shm" => s.shm = Some(r.bind(name, 1, q, ())),
                "xdg_wm_base" => s.wm = Some(r.bind(name, 1, q, ())),
                "wl_seat" => s.seat = Some(r.bind(name, 5, q, ())),
                "wl_data_device_manager" => s.manager = Some(r.bind(name, 3, q, ())),
                _ => {}
            }
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore WlDataDeviceManager);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        e: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        s: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        e: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            xdg.ack_configure(serial);
            s.configured = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        s: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        e: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { states, .. } = e {
            let full = xdg_toplevel::State::Fullscreen as u32;
            s.fullscreen = states
                .as_chunks::<4>()
                .0
                .iter()
                .any(|c| u32::from_ne_bytes(*c) == full);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_keyboard::Event::Enter { serial, .. } => {
                s.serial = serial;
                s.focused = true;
            }
            wl_keyboard::Event::Leave { .. } => s.focused = false,
            wl_keyboard::Event::Key { key, state, .. } => s
                .keys
                .push((key, state == WEnum::Value(wl_keyboard::KeyState::Pressed))),
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => s.mods = mods_depressed,
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    wayland_client::event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
    fn event(
        s: &mut Self,
        _: &WlDataDevice,
        e: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let take = |s: &mut Self, id: &WlDataOffer| {
            let at = s.offered.iter().position(|(o, _)| o.id() == id.id())?;
            Some(s.offered.remove(at))
        };
        match e {
            wl_data_device::Event::DataOffer { id } => s.offered.push((id, Vec::new())),
            wl_data_device::Event::Selection { id } => {
                s.selection = id.and_then(|id| take(s, &id));
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                s.drag = id.and_then(|id| take(s, &id));
                if let Some((offer, _)) = &s.drag
                    && s.accept_drag
                {
                    offer.accept(serial, Some(URI.into()));
                    offer.set_actions(DndAction::Copy, DndAction::Copy);
                }
            }
            wl_data_device::Event::Leave if !s.dropped => s.drag = None,
            wl_data_device::Event::Drop => s.dropped = true,
            _ => {}
        }
    }
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        s: &mut Self,
        offer: &WlDataOffer,
        e: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = e
            && let Some((_, mimes)) = s.offered.iter_mut().find(|(o, _)| o.id() == offer.id())
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<WlDataSource, ()> for State {
    fn event(
        s: &mut Self,
        _: &WlDataSource,
        e: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_source::Event::Send { fd, .. } = e {
            let serve = s.serve.clone();
            // Okumayan alıcı yazanı bloklar; istemcinin döngüsü sürmeli.
            std::thread::spawn(move || {
                let mut file = File::from(fd);
                match serve {
                    Some(Serve::All(bytes)) => {
                        let _ = file.write_all(&bytes);
                    }
                    Some(Serve::Half(bytes)) => {
                        let _ = file.write_all(&bytes[..bytes.len() / 2]);
                    }
                    None => {}
                }
            });
        }
    }
}

struct Rig {
    handle: WaylandHandle,
    events: Vec<WaylandEvent>,
    _tmp: TempDir,
    dir: std::path::PathBuf,
}

impl Rig {
    fn new(name: &str) -> Self {
        let tmp = TempDir::new(name);
        let dir = tmp.path().join("run");
        let handle = start(Config {
            runtime_dir: dir.clone(),
            waker: Arc::new(|| {}),
            output_size: Size {
                width: 800,
                height: 600,
            },
            keymap: None,
            dmabuf: None,
        })
        .expect("compositor başlatılamadı");
        Self {
            handle,
            events: Vec::new(),
            _tmp: tmp,
            dir,
        }
    }

    /// Yüzeyin süreci yalnızca bekler; protokolü testin istemcisi konuşur.
    fn client(&mut self, id: u64) -> Client {
        self.handle.send(WaylandCmd::Spawn(
            sref(id, 0),
            SpawnSpec {
                argv: vec!["sleep".into(), "60".into()],
                cwd: String::new(),
                env: Vec::new(),
                size: Size {
                    width: 64,
                    height: 64,
                },
            },
        ));
        let socket = self.dir.join(format!("s{id}-0.sock"));
        let end = Instant::now() + WAIT;
        while !socket.exists() {
            assert!(Instant::now() < end, "soket açılmadı");
            std::thread::sleep(Duration::from_millis(5));
        }
        Client::connect(&socket)
    }

    fn focus(&mut self, id: u64, client: &mut Client) {
        self.handle
            .send(WaylandCmd::KeyboardFocus(Some(key(sref(id, 0)))));
        client.until("klavye odağı", |s| s.focused);
    }

    fn event<T>(&mut self, what: &str, mut pick: impl FnMut(&WaylandEvent) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        loop {
            while let Some(ev) = self.handle.try_recv() {
                self.events.push(ev);
            }
            let found = self
                .events
                .iter()
                .enumerate()
                .find_map(|(i, ev)| Some((i, pick(ev)?)));
            if let Some((i, value)) = found {
                self.events.remove(i);
                return value;
            }
            assert!(Instant::now() < end, "olay gelmedi: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn offer_event(&mut self) -> (u64, Vec<String>) {
        self.event("pano bildirimi", |ev| match ev {
            WaylandEvent::Data(Data::Offer(id, mimes)) => Some((*id, mimes.clone())),
            _ => None,
        })
    }

    fn settle(&mut self) {
        std::thread::sleep(Duration::from_millis(150));
        while let Some(ev) = self.handle.try_recv() {
            self.events.push(ev);
        }
    }
}

fn key(owner: SurfaceRef) -> ImageKey {
    ImageKey {
        owner,
        part: PartId(0),
    }
}

fn five_megabytes() -> Arc<Vec<u8>> {
    Arc::new((0..5 * 1024 * 1024u32).map(|i| (i % 253) as u8).collect())
}

#[test]
fn text_and_large_png_between_two_clients() {
    let mut rig = Rig::new("clip-two");
    let mut a = rig.client(1);
    let mut b = rig.client(2);
    let text = Arc::new(
        "Türkçe ğüşıöç İ 🙂\nikinci satır\n\tüçüncü"
            .as_bytes()
            .to_vec(),
    );
    let png = five_megabytes();
    for (mime, content) in [(TEXT, &text), (PNG, &png)] {
        rig.focus(1, &mut a);
        let _source = a.copy(&[mime, "application/x-ozel"], Serve::All(content.clone()));
        let (_, mimes) = rig.offer_event();
        assert_eq!(mimes, [mime], "desteklenmeyen tür bildirilmez");
        rig.focus(2, &mut b);
        b.until("seçim", |s| {
            s.selection
                .as_ref()
                .is_some_and(|(_, m)| m.iter().any(|m| m == mime))
        });
        let read = b.receive(mime);
        let got = b.drain(read, Some(&mut a));
        assert!(got == **content, "{mime}: {} bayt geldi", got.len());
    }
}

#[test]
fn stalled_and_half_closed_clients_do_not_block() {
    let mut rig = Rig::new("clip-stall");
    let mut a = rig.client(1);
    let mut b = rig.client(2);
    rig.focus(1, &mut a);
    let _source = a.copy(&[TEXT], Serve::All(five_megabytes()));
    rig.offer_event();
    rig.focus(2, &mut b);
    b.until("seçim", |s| s.selection.is_some());
    // Hiç okunmayan boru: yazan bloklanır, compositor bloklanmaz.
    let unread = b.receive(TEXT);
    a.sync();
    rig.focus(1, &mut a);
    let _second = a.copy(&[TEXT], Serve::Half(Arc::new(vec![b'x'; 200_000])));
    rig.offer_event();
    rig.focus(2, &mut b);
    b.until("yeni seçim", |s| s.selection.is_some());
    let read = b.receive(TEXT);
    assert_eq!(b.drain(read, Some(&mut a)).len(), 100_000);
    drop(unread);
    assert!(rig.handle.is_alive());
    rig.focus(1, &mut a);
}

#[test]
fn desktop_selection_reaches_apps_without_echo() {
    let mut rig = Rig::new("clip-desktop");
    let mut a = rig.client(1);
    rig.focus(1, &mut a);
    rig.handle
        .send(WaylandCmd::Data(Data::Offer(9, vec![TEXT.into()])));
    a.until("masaüstü seçimi", |s| {
        s.selection
            .as_ref()
            .is_some_and(|(_, m)| m == &[TEXT.to_string()])
    });
    let read = a.receive(TEXT);
    let (id, mime, fd) = rig.event("okuma isteği", |ev| match ev {
        WaylandEvent::Data(Data::Read(id, mime, Pipe(Some(fd)))) => {
            Some((*id, mime.clone(), fd.clone()))
        }
        _ => None,
    });
    assert_eq!((id, mime.as_str()), (9, TEXT));
    File::from(fd.try_clone().unwrap())
        .write_all("masaüstünden".as_bytes())
        .unwrap();
    drop(fd);
    assert_eq!(a.drain(read, None), "masaüstünden".as_bytes());
    rig.settle();
    assert!(
        !rig.events
            .iter()
            .any(|ev| matches!(ev, WaylandEvent::Data(Data::Offer(..)))),
        "kendi koyduğumuz seçim geri bildirilmemeli"
    );
}

#[test]
fn app_selection_is_read_on_demand_and_stale_ids_are_refused() {
    let mut rig = Rig::new("clip-app");
    let mut a = rig.client(1);
    rig.focus(1, &mut a);
    let _source = a.copy(&[TEXT], Serve::All(Arc::new(b"uygulamadan".to_vec())));
    let (id, _) = rig.offer_event();
    for (ask, want) in [(id, &b"uygulamadan"[..]), (id + 100, b"")] {
        let (mut read, write) = std::io::pipe().unwrap();
        rig.handle.send(WaylandCmd::Data(Data::Read(
            ask,
            TEXT.into(),
            OwnedFd::from(write).into(),
        )));
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            read.read_to_end(&mut out).unwrap();
            out
        });
        let end = Instant::now() + WAIT;
        while !reader.is_finished() {
            assert!(Instant::now() < end, "boru kapanmadı");
            a.sync();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(reader.join().unwrap(), want);
    }
}

fn hold(rig: &Rig, evdev: u32, pressed: bool) {
    rig.handle.send(WaylandCmd::Key(KeyEvent {
        evdev,
        keysym: String::new(),
        text: None,
        modifiers: Modifiers::default(),
        pressed,
        repeat: false,
    }));
}

/// xkb değiştirici bitleri.
const SHIFT: u32 = 1;
const CTRL: u32 = 4;

#[test]
fn paste_injects_one_chord_and_leaves_modifiers_alone() {
    let mut rig = Rig::new("clip-paste");
    let mut a = rig.client(1);
    rig.focus(1, &mut a);
    let v_presses = |s: &State| s.keys.iter().filter(|k| **k == (47, true)).count();
    let run = |rig: &mut Rig, a: &mut Client, shift: bool, held: &[u32], mods: u32| {
        for &code in held {
            hold(rig, code, true);
        }
        a.until("basılı tuşlar", |s| s.mods == mods);
        a.state.keys.clear();
        rig.handle.send(WaylandCmd::Paste(sref(1, 0), shift));
        a.until("yapıştırma", |s| {
            v_presses(s) == 1 && s.mods == mods && s.keys.contains(&(47, false))
        });
        std::thread::sleep(Duration::from_millis(50));
        a.sync();
        assert_eq!(v_presses(&a.state), 1);
        let seen = a.state.keys.clone();
        for &code in held {
            hold(rig, code, false);
        }
        a.until("bırakma", |s| s.mods == 0);
        seen
    };
    let seen = run(&mut rig, &mut a, false, &[], 0);
    assert_eq!(seen, [(29, true), (47, true), (47, false), (29, false)]);
    let seen = run(&mut rig, &mut a, true, &[], 0);
    assert_eq!(
        seen,
        [
            (29, true),
            (42, true),
            (47, true),
            (47, false),
            (42, false),
            (29, false)
        ]
    );
    // Kullanıcının tuttuğu Ctrl bırakılmaz.
    let seen = run(&mut rig, &mut a, false, &[29], CTRL);
    assert_eq!(seen, [(47, true), (47, false)]);
    // Tutulan Shift yalnızca vuruş boyunca kaldırılır.
    let seen = run(&mut rig, &mut a, false, &[42], SHIFT);
    assert_eq!(
        seen,
        [
            (29, true),
            (42, false),
            (47, true),
            (47, false),
            (42, true),
            (29, false)
        ]
    );
    // Yeni odaklanan uygulamaya kısayol hemen gönderilmez; araya yazılan sona kalır.
    let mut b = rig.client(2);
    for typed in [false, true] {
        rig.focus(1, &mut a);
        b.state.keys.clear();
        let start = Instant::now();
        rig.handle
            .send(WaylandCmd::KeyboardFocus(Some(key(sref(2, 0)))));
        rig.handle.send(WaylandCmd::Paste(sref(2, 0), false));
        if typed {
            hold(&rig, 30, true);
            hold(&rig, 30, false);
        }
        b.until("geciken yapıştırma", |s| s.keys.contains(&(29, false)));
        let mut want = vec![(29, true), (47, true), (47, false), (29, false)];
        if typed {
            want.extend([(30, true), (30, false)]);
            b.until("yazılan", |s| s.keys.len() == want.len());
        } else {
            assert!(start.elapsed() >= Duration::from_millis(80));
        }
        assert_eq!(b.state.keys, want);
    }
    rig.focus(1, &mut a);
    // Odakta olmayan yüzeye tuş gitmez.
    a.state.keys.clear();
    rig.handle.send(WaylandCmd::Paste(sref(2, 0), false));
    rig.settle();
    a.sync();
    assert!(a.state.keys.is_empty());
}

#[test]
fn file_drag_reaches_accepting_app() {
    let mut rig = Rig::new("clip-dnd");
    let mut a = rig.client(1);
    rig.focus(1, &mut a);
    let p = Point { x: 10.0, y: 10.0 };
    let accepted = |ev: &WaylandEvent| match ev {
        WaylandEvent::Data(Data::Accept(5, yes)) => Some(*yes),
        _ => None,
    };
    rig.handle.send(WaylandCmd::Drag(5, key(sref(1, 0)), p));
    a.until("sürükleme girişi", |s| s.drag.is_some());
    let end = Instant::now() + WAIT;
    loop {
        a.sync();
        if rig.event("kabul", accepted) {
            break;
        }
        assert!(Instant::now() < end);
    }
    rig.handle.send(WaylandCmd::EndDrag(true));
    a.until("bırakma", |s| s.dropped);
    let (mut read, write) = std::io::pipe().unwrap();
    let (offer, mimes) = a.state.drag.clone().unwrap();
    assert_eq!(mimes, [URI]);
    offer.receive(URI.into(), write.as_fd());
    a.conn.flush().unwrap();
    drop(write);
    a.sync();
    let fd = rig.event("dosya listesi isteği", |ev| match ev {
        WaylandEvent::DropRead(fd) => Some(fd.clone()),
        _ => None,
    });
    File::from(fd.try_clone().unwrap())
        .write_all(b"file:///tmp/x\r\n")
        .unwrap();
    drop(fd);
    let mut got = String::new();
    read.read_to_string(&mut got).unwrap();
    assert_eq!(got, "file:///tmp/x\r\n");
    offer.finish();
    a.sync();

    // Kabul etmeyen uygulamaya bırakma olmaz; sonra işaretçi serbest kalır.
    a.state.drag = None;
    a.state.dropped = false;
    a.state.accept_drag = false;
    rig.settle();
    rig.events.clear();
    rig.handle.send(WaylandCmd::Drag(6, key(sref(1, 0)), p));
    a.until("ikinci giriş", |s| s.drag.is_some());
    rig.settle();
    assert!(
        !rig.events
            .iter()
            .any(|ev| matches!(ev, WaylandEvent::Data(Data::Accept(6, true))))
    );
    rig.handle.send(WaylandCmd::EndDrag(true));
    a.until("iptal", |s| s.drag.is_none());
    assert!(!a.state.dropped);
}

#[test]
fn fullscreen_requests_are_reported_and_confirmed() {
    let mut rig = Rig::new("clip-full");
    let mut a = rig.client(1);
    let app_id = rig.event("app_id", |ev| match ev {
        WaylandEvent::AppId(_, id) => Some(id.clone()),
        _ => None,
    });
    assert_eq!(app_id, "nvgui-test");
    let zoom = |ev: &WaylandEvent| match ev {
        WaylandEvent::Fullscreen(_, on) => Some(*on),
        _ => None,
    };
    a.toplevel.set_fullscreen(None);
    a.surface.commit();
    a.until("tam ekran configure", |s| s.fullscreen);
    assert!(rig.event("tam ekran", zoom));
    a.toplevel.unset_fullscreen();
    a.until("geri dönüş configure", |s| !s.fullscreen);
    assert!(!rig.event("tam ekrandan çıkış", zoom));
    // Kullanıcı Neovim'den kapatırsa istemciye bildirilir.
    a.toplevel.set_fullscreen(None);
    a.until("tam ekran", |s| s.fullscreen);
    rig.handle.send(WaylandCmd::Fullscreen(sref(1, 0), false));
    a.until("sunucudan çıkış", |s| !s.fullscreen);
}

#[test]
fn isolated_remote_app_neither_gets_nor_publishes_clipboard() {
    let mut rig = Rig::new("clip-isolated");
    let mut a = rig.client(1);
    rig.handle.send(WaylandCmd::Isolate(sref(1, 0)));
    rig.handle
        .send(WaylandCmd::Data(Data::Offer(3, vec![TEXT.into()])));
    rig.focus(1, &mut a);
    for _ in 0..10 {
        a.sync();
    }
    assert!(
        a.state.selection.is_none(),
        "masaüstü seçimi uzak uygulamaya gitti"
    );
    rig.settle();
    rig.events.clear();
    let _source = a.copy(&[TEXT], Serve::All(Arc::new(b"uzaktan".to_vec())));
    rig.settle();
    assert!(
        !rig.events
            .iter()
            .any(|ev| matches!(ev, WaylandEvent::Data(Data::Offer(..)))),
        "uzak uygulamanın kopyası dışarı bildirildi"
    );
    rig.handle.send(WaylandCmd::Drag(
        8,
        key(sref(1, 0)),
        Point { x: 5.0, y: 5.0 },
    ));
    let yes = rig.event("ret", |ev| match ev {
        WaylandEvent::Data(Data::Accept(8, yes)) => Some(*yes),
        _ => None,
    });
    assert!(!yes);
    a.sync();
    assert!(a.state.drag.is_none());
}

#[test]
fn isolated_before_spawn_and_after_focus_blocks_selection_and_old_offer() {
    let mut rig = Rig::new("clip-isolated-order");
    // Isolate komutu Spawn öncesinde gönderildiğinde istemci pano alamaz/yayınlayamaz.
    rig.handle.send(WaylandCmd::Isolate(sref(1, 0)));
    let mut a = rig.client(1);
    rig.handle
        .send(WaylandCmd::Data(Data::Offer(11, vec![TEXT.into()])));
    rig.focus(1, &mut a);
    for _ in 0..10 {
        a.sync();
    }
    assert!(
        a.state.selection.is_none(),
        "spawn öncesi yalıtılan uygulamaya seçim gitti"
    );
    rig.settle();
    rig.events.clear();
    let _src_a = a.copy(&[TEXT], Serve::All(Arc::new(b"gizli-a".to_vec())));
    rig.settle();
    assert!(
        !rig.events
            .iter()
            .any(|ev| matches!(ev, WaylandEvent::Data(Data::Offer(..)))),
        "spawn öncesi yalıtılan uygulamanın kopyası bildirildi"
    );

    // Odaklanmış istemci sonradan yalıtılınca drag iptal edilir ve eski teklif okunamaz.
    let mut b = rig.client(2);
    rig.focus(2, &mut b);
    b.until("masaüstü seçimi yerinde", |s| s.selection.is_some());
    let read = b.receive(TEXT);
    let fd = rig.event("yalıtılmışın kopyası seçim oldu", |ev| match ev {
        WaylandEvent::Data(Data::Read(11, _, Pipe(Some(fd)))) => Some(fd.clone()),
        _ => None,
    });
    drop(fd);
    drop(read);
    rig.handle
        .send(WaylandCmd::Data(Data::Offer(12, vec![TEXT.into()])));
    b.until("ilk seçim", |s| {
        s.selection
            .as_ref()
            .is_some_and(|(_, m)| m == &[TEXT.to_string()])
    });
    let old_offer = b.state.selection.as_ref().unwrap().0.clone();
    rig.handle.send(WaylandCmd::Drag(
        21,
        key(sref(2, 0)),
        Point { x: 5.0, y: 5.0 },
    ));
    b.until("yalıtım öncesi sürükleme", |s| s.drag.is_some());

    rig.settle();
    rig.events.clear();
    rig.handle.send(WaylandCmd::Isolate(sref(2, 0)));
    b.until("yalıtım sonrası drag iptali", |s| s.drag.is_none());
    b.sync();

    let (mut read, write) = std::io::pipe().unwrap();
    old_offer.receive(TEXT.into(), write.as_fd());
    b.conn.flush().unwrap();
    drop(write);
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        read.read_to_end(&mut out).unwrap();
        out
    });
    let end = Instant::now() + WAIT;
    while !reader.is_finished() {
        assert!(Instant::now() < end, "eski teklif borusu kapanmadı");
        b.sync();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        reader.join().unwrap().is_empty(),
        "yalıtılan istemci eski WlDataOffer ile veri okuyabildi"
    );
    rig.settle();
    assert!(
        !rig.events
            .iter()
            .any(|ev| matches!(ev, WaylandEvent::Data(Data::Read(12, ..)))),
        "yalıtılan istemci için Data::Read üretildi"
    );

    b.state.selection = None;
    rig.handle
        .send(WaylandCmd::Data(Data::Offer(13, vec![TEXT.into()])));
    rig.settle();
    for _ in 0..10 {
        b.sync();
    }
    assert!(
        b.state.selection.is_none(),
        "yalıtılan istemciye yeni seçim gitti"
    );
    rig.events.clear();
    let _src_b = b.copy(&[TEXT], Serve::All(Arc::new(b"gizli-b".to_vec())));
    rig.settle();
    assert!(
        !rig.events
            .iter()
            .any(|ev| matches!(ev, WaylandEvent::Data(Data::Offer(..)))),
        "yalıtılan istemcinin kopyası bildirildi"
    );
}
