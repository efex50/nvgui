//! `wayland-client` ile uçtan uca protokol doğrulama testleri.

use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nvgui_core::{
    frame::{AlphaMode, PixelFormat},
    geometry::{Point, Rect, Size},
    id::{ImageKey, PartId, SurfaceId, SurfaceRef},
    input::PointerEvent,
};
use nvgui_wayland::{Config, SpawnSpec, WaylandCmd, WaylandEvent, WaylandHandle, start};
use smithay::input::keyboard::xkb;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_keyboard::{self, KeymapFormat, WlKeyboard},
        wl_pointer::{self, Axis, ButtonState, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, Capability, WlSeat},
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::{
    decoration::zv1::client::{
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        zxdg_toplevel_decoration_v1::{self, Mode as DecorationMode, ZxdgToplevelDecorationV1},
    },
    shell::client::{
        xdg_popup::{self, XdgPopup},
        xdg_positioner::{self, XdgPositioner},
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nvgui-wl-proto-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("geçici dizin oluşturulamadı");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sref(id: u64, generation: u64) -> SurfaceRef {
    SurfaceRef {
        id: SurfaceId(id),
        generation,
    }
}

fn start_compositor(rt: &Path, keymap: Option<String>) -> WaylandHandle {
    start(Config {
        runtime_dir: rt.to_path_buf(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 800,
            height: 600,
        },
        keymap,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı")
}

fn spawn_socket(handle: &WaylandHandle, rt: &Path, sr: SurfaceRef, size: Size) -> PathBuf {
    handle.send(WaylandCmd::Spawn(
        sr,
        SpawnSpec {
            argv: vec!["sleep".to_owned(), "30".to_owned()],
            cwd: String::new(),
            env: Vec::new(),
            size,
        },
    ));
    let sock = rt.join(format!("s{}-{}.sock", sr.id.0, sr.generation));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !sock.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(sock.exists(), "soket oluşmadı: {}", sock.display());
    sock
}

fn recv_until<F>(handle: &WaylandHandle, timeout: Duration, mut pred: F) -> Option<WaylandEvent>
where
    F: FnMut(&WaylandEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        while let Some(ev) = handle.try_recv() {
            if pred(&ev) {
                return Some(ev);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

fn create_shm_file(dir: &Path, name: &str, bytes: &[u8]) -> File {
    let path = dir.join(name);
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .expect("shm dosyası açılamadı");
    file.write_all(bytes).expect("shm dosyasına yazılamadı");
    file.flush().expect("shm dosyası flush edilemedi");
    file
}

#[derive(Default)]
struct ClientState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    wm_base: Option<XdgWmBase>,
    decoration_manager: Option<ZxdgDecorationManagerV1>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,

    decoration_modes: Vec<DecorationMode>,
    configured_surfaces: Vec<(XdgSurface, u32)>,
    popup_geos: Vec<(i32, i32, i32, i32)>,
    frame_done_count: usize,
    keymap_received: Option<(KeymapFormat, String)>,
    pointer_events: Vec<RecordedPointer>,
}

#[derive(Debug, PartialEq)]
enum RecordedPointer {
    Enter {
        x: f64,
        y: f64,
    },
    Motion {
        x: f64,
        y: f64,
    },
    Button {
        button: u32,
        state: WEnum<ButtonState>,
    },
    Axis {
        axis: WEnum<Axis>,
        value: f64,
    },
    Frame,
}

impl Dispatch<WlRegistry, ()> for ClientState {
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
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "zxdg_decoration_manager_v1" => {
                    state.decoration_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<XdgWmBase, ()> for ClientState {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for ClientState {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state
                .configured_surfaces
                .push((xdg_surface.clone(), serial));
        }
    }
}

impl Dispatch<XdgPopup, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::Configure {
            x,
            y,
            width,
            height,
        } = event
        {
            state.popup_geos.push((x, y, width, height));
        }
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event
            && let WEnum::Value(mode) = mode
        {
            state.decoration_modes.push(mode);
        }
    }
}

impl Dispatch<WlCallback, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            state.frame_done_count += 1;
        }
    }
}

impl Dispatch<WlSeat, ()> for ClientState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if caps.contains(Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: WEnum::Value(fmt),
            fd,
            size,
        } = event
        {
            let mut file = File::from(fd);
            file.seek(SeekFrom::Start(0)).expect("keymap seek");
            let mut buf = vec![0u8; size as usize];
            file.read_exact(&mut buf).expect("keymap okunamadı");
            if let Some(end) = buf.iter().position(|&b| b == 0) {
                buf.truncate(end);
            }
            let text = String::from_utf8(buf).expect("keymap utf8 değil");
            state.keymap_received = Some((fmt, text));
        }
    }
}

impl Dispatch<WlPointer, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => state.pointer_events.push(RecordedPointer::Enter {
                x: surface_x,
                y: surface_y,
            }),
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.pointer_events.push(RecordedPointer::Motion {
                x: surface_x,
                y: surface_y,
            }),
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => state.pointer_events.push(RecordedPointer::Button {
                button,
                state: btn_state,
            }),
            wl_pointer::Event::Axis { axis, value, .. } => {
                state
                    .pointer_events
                    .push(RecordedPointer::Axis { axis, value });
            }
            wl_pointer::Event::Frame => state.pointer_events.push(RecordedPointer::Frame),
            _ => {}
        }
    }
}

delegate_noop!(ClientState: ignore WlCompositor);
delegate_noop!(ClientState: ignore WlShm);
delegate_noop!(ClientState: ignore WlShmPool);
delegate_noop!(ClientState: ignore WlBuffer);
delegate_noop!(ClientState: ignore WlSurface);
delegate_noop!(ClientState: ignore XdgToplevel);
delegate_noop!(ClientState: ignore XdgPositioner);
delegate_noop!(ClientState: ignore ZxdgDecorationManagerV1);

struct ConnectedClient {
    conn: Connection,
    queue: EventQueue<ClientState>,
    state: ClientState,
}

impl ConnectedClient {
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("wayland soketine bağlanılamadı");
        let conn = Connection::from_socket(stream).expect("Connection::from_socket başarısız");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut state = ClientState::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).expect("ilk roundtrip");
        // Seat capability olayları ve keyboard/pointer bağlama için ikinci roundtrip.
        queue.roundtrip(&mut state).expect("ikinci roundtrip");
        Self { conn, queue, state }
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).expect("roundtrip");
    }

    #[allow(clippy::too_many_arguments)]
    fn create_buffer(
        &self,
        dir: &Path,
        name: &str,
        width: i32,
        height: i32,
        stride: i32,
        offset: i32,
        format: Format,
        pixels: &[u8],
    ) -> (File, WlShmPool, WlBuffer) {
        let qh = self.queue.handle();
        let shm = self.state.shm.as_ref().expect("wl_shm yok");
        let file = create_shm_file(dir, name, pixels);
        let pool = shm.create_pool(file.as_fd(), pixels.len() as i32, &qh, ());
        let buffer = pool.create_buffer(offset, width, height, stride, format, &qh, ());
        (file, pool, buffer)
    }

    fn create_toplevel(&mut self, name: &str) -> (WlSurface, XdgSurface, XdgToplevel) {
        let qh = self.queue.handle();
        let wl = self
            .state
            .compositor
            .as_ref()
            .expect("wl_compositor yok")
            .create_surface(&qh, ());
        let xdg = self
            .state
            .wm_base
            .as_ref()
            .expect("xdg_wm_base yok")
            .get_xdg_surface(&wl, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_title(name.to_owned());
        wl.commit();
        self.roundtrip();
        (wl, xdg, toplevel)
    }
}

fn solid_buffer(w: usize, h: usize, px: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    for _ in 0..(w * h) {
        out.extend_from_slice(&px);
    }
    out
}

#[test]
fn xdg_decoration_always_server_side() {
    let tmp = TempDir::new("deco");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);
    let sr = sref(1, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 400,
            height: 300,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let deco_mgr = client
        .state
        .decoration_manager
        .clone()
        .expect("zxdg_decoration_manager_v1 ilan edilmemiş");
    let qh = client.queue.handle();

    // 1) İlk commit'ten önce decoration oluşturup ClientSide iste.
    let wl1 = client
        .state
        .compositor
        .as_ref()
        .expect("wl_compositor")
        .create_surface(&qh, ());
    let xdg1 = client
        .state
        .wm_base
        .as_ref()
        .expect("xdg_wm_base")
        .get_xdg_surface(&wl1, &qh, ());
    let tl1 = xdg1.get_toplevel(&qh, ());
    let deco1 = deco_mgr.get_toplevel_decoration(&tl1, &qh, ());
    deco1.set_mode(DecorationMode::ClientSide);
    wl1.commit();
    client.roundtrip();

    assert_eq!(
        client.state.decoration_modes,
        vec![DecorationMode::ServerSide]
    );
    let prev_configures = client.state.configured_surfaces.len();

    // 2) İlk configure sonrası ClientSide / unset_mode istekleri configure üretir, mod asla ClientSide olmaz.
    deco1.set_mode(DecorationMode::ClientSide);
    client.roundtrip();
    assert!(client.state.configured_surfaces.len() > prev_configures);
    deco1.unset_mode();
    client.roundtrip();
    assert!(
        client
            .state
            .decoration_modes
            .iter()
            .all(|&m| m == DecorationMode::ServerSide),
        "ClientSide gönderildi: {:?}",
        client.state.decoration_modes
    );

    // 3) İlk configure sonrası get_toplevel_decoration çağrıldığında hemen ServerSide gönderilir.
    let (_, _, tl2) = client.create_toplevel("second");
    let before = client.state.decoration_modes.len();
    let _deco2 = deco_mgr.get_toplevel_decoration(&tl2, &qh, ());
    client.roundtrip();
    assert_eq!(
        client.state.decoration_modes[before..],
        [DecorationMode::ServerSide]
    );
    assert!(handle.is_alive());
}

#[test]
fn second_toplevel_is_centered() {
    let tmp = TempDir::new("center");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);
    let sr = sref(2, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 400,
            height: 300,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let (wl1, _, _tl1) = client.create_toplevel("root");
    let root_bytes = solid_buffer(400, 300, [10, 20, 30, 255]);
    let (_f1, _p1, b1) = client.create_buffer(
        tmp.path(),
        "root.shm",
        400,
        300,
        400 * 4,
        0,
        Format::Xrgb8888,
        &root_bytes,
    );
    wl1.attach(Some(&b1), 0, 0);
    wl1.commit();
    client.roundtrip();

    let (wl2, _, _tl2) = client.create_toplevel("dialog");
    let dlg_bytes = solid_buffer(100, 60, [200, 100, 50, 255]);
    let (_f2, _p2, b2) = client.create_buffer(
        tmp.path(),
        "dlg.shm",
        100,
        60,
        100 * 4,
        0,
        Format::Xrgb8888,
        &dlg_bytes,
    );
    wl2.attach(Some(&b2), 0, 0);
    wl2.commit();
    client.roundtrip();

    let layout = recv_until(
        &handle,
        Duration::from_secs(3),
        |ev| matches!(ev, WaylandEvent::Layout(s, parts) if *s == sr && parts.len() == 2),
    );
    let Some(WaylandEvent::Layout(_, parts)) = layout else {
        panic!("2 toplevel'lı Layout gelmedi");
    };
    assert_eq!(
        parts,
        vec![
            (
                PartId(0),
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 400.0,
                    height: 300.0,
                }
            ),
            (
                PartId(1),
                Rect {
                    x: 150.0,
                    y: 120.0,
                    width: 100.0,
                    height: 60.0,
                }
            ),
        ]
    );
}

#[test]
fn xdg_popup_is_positioned_relative_to_root() {
    let tmp = TempDir::new("popup");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);
    let sr = sref(3, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 400,
            height: 300,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let (root_wl, root_xdg, _root_tl) = client.create_toplevel("root");
    let root_bytes = solid_buffer(400, 300, [0, 0, 0, 255]);
    let (_f1, _p1, b1) = client.create_buffer(
        tmp.path(),
        "root.shm",
        400,
        300,
        400 * 4,
        0,
        Format::Xrgb8888,
        &root_bytes,
    );
    root_wl.attach(Some(&b1), 0, 0);
    root_wl.commit();
    client.roundtrip();

    let qh = client.queue.handle();
    let wm_base = client.state.wm_base.clone().expect("xdg_wm_base");
    let pos = wm_base.create_positioner(&qh, ());
    pos.set_size(80, 50);
    pos.set_anchor_rect(40, 20, 10, 10);
    pos.set_anchor(xdg_positioner::Anchor::BottomRight);
    pos.set_gravity(xdg_positioner::Gravity::BottomRight);

    let popup_wl = client
        .state
        .compositor
        .as_ref()
        .expect("wl_compositor")
        .create_surface(&qh, ());
    let popup_xdg = wm_base.get_xdg_surface(&popup_wl, &qh, ());
    let _popup = popup_xdg.get_popup(Some(&root_xdg), &pos, &qh, ());
    popup_wl.commit();
    client.roundtrip();

    assert_eq!(client.state.popup_geos, vec![(50, 30, 80, 50)]);

    let pop_bytes = solid_buffer(80, 50, [255, 0, 0, 255]);
    let (_f2, _p2, b2) = client.create_buffer(
        tmp.path(),
        "pop.shm",
        80,
        50,
        80 * 4,
        0,
        Format::Argb8888,
        &pop_bytes,
    );
    popup_wl.attach(Some(&b2), 0, 0);
    popup_wl.commit();
    client.roundtrip();

    let layout = recv_until(
        &handle,
        Duration::from_secs(3),
        |ev| matches!(ev, WaylandEvent::Layout(s, parts) if *s == sr && parts.len() == 2),
    );
    let Some(WaylandEvent::Layout(_, parts)) = layout else {
        panic!("popup'lı Layout gelmedi");
    };
    assert_eq!(
        parts,
        vec![
            (
                PartId(0),
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 400.0,
                    height: 300.0,
                }
            ),
            (
                PartId(1),
                Rect {
                    x: 50.0,
                    y: 30.0,
                    width: 80.0,
                    height: 50.0,
                }
            ),
        ]
    );
}

#[test]
fn bad_shm_only_kills_offending_client() {
    let tmp = TempDir::new("badshm");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);

    let good_sr = sref(10, 0);
    let good_sock = spawn_socket(
        &handle,
        &rt,
        good_sr,
        Size {
            width: 32,
            height: 32,
        },
    );
    let mut good = ConnectedClient::connect(&good_sock);
    let (good_wl, _, _good_tl) = good.create_toplevel("good");

    let cases = [
        "bad_stride",
        "bad_size",
        "resize_zero",
        "resize_negative",
        "sigbus_truncated",
    ];
    for (idx, case) in cases.iter().enumerate() {
        let bad_sr = sref(20 + idx as u64, 0);
        let bad_sock = spawn_socket(
            &handle,
            &rt,
            bad_sr,
            Size {
                width: 16,
                height: 16,
            },
        );
        let mut bad = ConnectedClient::connect(&bad_sock);
        let qh = bad.queue.handle();
        let shm = bad.state.shm.clone().expect("wl_shm");

        match *case {
            "bad_stride" => {
                let file = create_shm_file(tmp.path(), "bad-stride.shm", &vec![0u8; 4096]);
                let pool = shm.create_pool(file.as_fd(), 4096, &qh, ());
                // width=10 için en az stride=40 gerekir; stride=8 geçersiz.
                let _buf = pool.create_buffer(0, 10, 10, 8, Format::Argb8888, &qh, ());
                let _ = bad.queue.roundtrip(&mut bad.state);
                assert!(
                    bad.conn.protocol_error().is_some(),
                    "bad_stride protokol hatası vermeli"
                );
            }
            "bad_size" => {
                let file = create_shm_file(tmp.path(), "bad-size.shm", &[0u8; 64]);
                let pool = shm.create_pool(file.as_fd(), 64, &qh, ());
                // 10x10x4 = 400 > 64.
                let _buf = pool.create_buffer(0, 10, 10, 40, Format::Argb8888, &qh, ());
                let _ = bad.queue.roundtrip(&mut bad.state);
                assert!(
                    bad.conn.protocol_error().is_some(),
                    "bad_size protokol hatası vermeli"
                );
            }
            "resize_zero" => {
                let file = create_shm_file(tmp.path(), "resize0.shm", &[0u8; 64]);
                let pool = shm.create_pool(file.as_fd(), 64, &qh, ());
                pool.resize(0);
                let _ = bad.queue.roundtrip(&mut bad.state);
                assert!(
                    bad.conn.protocol_error().is_some(),
                    "resize(0) paniklemek yerine protokol hatası vermeli"
                );
            }
            "resize_negative" => {
                let file = create_shm_file(tmp.path(), "resizeneg.shm", &[0u8; 64]);
                let pool = shm.create_pool(file.as_fd(), 64, &qh, ());
                pool.resize(-16);
                let _ = bad.queue.roundtrip(&mut bad.state);
                assert!(
                    bad.conn.protocol_error().is_some(),
                    "resize(-16) paniklemek yerine protokol hatası vermeli"
                );
            }
            "sigbus_truncated" => {
                let (bad_wl, _, _bad_tl) = bad.create_toplevel("sigbus");
                let file = create_shm_file(tmp.path(), "sigbus.shm", &vec![0u8; 4096]);
                let pool = shm.create_pool(file.as_fd(), 4096, &qh, ());
                let buf = pool.create_buffer(0, 8, 8, 32, Format::Argb8888, &qh, ());
                // Havuzu kısalt: commit sırasında okuma SIGBUS üretir.
                file.set_len(0).expect("truncate başarısız");
                bad_wl.attach(Some(&buf), 0, 0);
                bad_wl.commit();
                let _ = bad.queue.roundtrip(&mut bad.state);
                let failed = recv_until(
                    &handle,
                    Duration::from_secs(3),
                    |ev| matches!(ev, WaylandEvent::Failed(s, _) if *s == bad_sr),
                );
                assert!(failed.is_some(), "SIGBUS Failed olayı üretmeli");
            }
            _ => unreachable!(),
        }

        assert!(handle.is_alive(), "{case} compositor'u düşürmemeli");

        // İyi istemci kare üretmeye devam etmeli.
        let marker = idx as u8 + 1;
        let bytes = solid_buffer(32, 32, [marker, 20, 30, 255]);
        let (_f, _p, buf) = good.create_buffer(
            tmp.path(),
            &format!("good-{idx}.shm"),
            32,
            32,
            32 * 4,
            0,
            Format::Xrgb8888,
            &bytes,
        );
        good_wl.attach(Some(&buf), 0, 0);
        good_wl.commit();
        good.roundtrip();
        let frame = recv_until(
            &handle,
            Duration::from_secs(3),
            |ev| matches!(ev, WaylandEvent::Frame(f) if f.key.owner == good_sr && f.pixels[0] == marker),
        );
        assert!(frame.is_some(), "{case} sonrası iyi istemci kare alamadı");
    }
}

#[test]
fn oversized_shm_only_fails_offending_surface() {
    let tmp = TempDir::new("oversized-shm");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);

    let good_sr = sref(70, 0);
    let good_sock = spawn_socket(
        &handle,
        &rt,
        good_sr,
        Size {
            width: 32,
            height: 32,
        },
    );
    let mut good = ConnectedClient::connect(&good_sock);
    let (good_wl, _, _good_tl) = good.create_toplevel("good");

    let bad_sr = sref(71, 0);
    let bad_sock = spawn_socket(
        &handle,
        &rt,
        bad_sr,
        Size {
            width: 32,
            height: 32,
        },
    );
    let mut bad = ConnectedClient::connect(&bad_sock);
    let (bad_wl, _, _bad_tl) = bad.create_toplevel("huge");
    let qh = bad.queue.handle();
    let shm = bad.state.shm.clone().expect("wl_shm");

    // 8192 * 8193 * 4 = 268_468_224 (> 256 MiB, <= i32::MAX) seyrek dosya.
    let w = 8192i32;
    let h = 8193i32;
    let stride = w * 4;
    let total = (stride as u64) * (h as u64);
    let file = create_shm_file(tmp.path(), "huge.shm", &[]);
    file.set_len(total).expect("seyrek shm dosyası");
    let pool = shm.create_pool(file.as_fd(), total as i32, &qh, ());
    let buf = pool.create_buffer(0, w, h, stride, Format::Argb8888, &qh, ());
    bad_wl.attach(Some(&buf), 0, 0);
    bad_wl.commit();
    let _ = bad.queue.roundtrip(&mut bad.state);

    let failed = recv_until(
        &handle,
        Duration::from_secs(3),
        |ev| matches!(ev, WaylandEvent::Failed(s, _) if *s == bad_sr),
    );
    assert!(failed.is_some(), "aşırı büyük wl_shm Failed üretmeli");
    assert!(handle.is_alive(), "compositor düşmemeli");

    let bytes = solid_buffer(32, 32, [9, 20, 30, 255]);
    let (_f, _p, gbuf) = good.create_buffer(
        tmp.path(),
        "good-after-huge.shm",
        32,
        32,
        32 * 4,
        0,
        Format::Xrgb8888,
        &bytes,
    );
    good_wl.attach(Some(&gbuf), 0, 0);
    good_wl.commit();
    good.roundtrip();
    let frame = recv_until(
        &handle,
        Duration::from_secs(3),
        |ev| matches!(ev, WaylandEvent::Frame(f) if f.key.owner == good_sr && f.pixels[0] == 9),
    );
    assert!(frame.is_some(), "iyi istemci kare almaya devam etmeli");
}

#[test]
fn pixel_contents_exact_argb_and_xrgb() {
    let tmp = TempDir::new("pixels");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);
    let sr = sref(4, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 3,
            height: 2,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let (wl, _, _tl) = client.create_toplevel("pixels");

    // 3x2 piksel, ofset=16 ve stride=20 (4 bayt satır dolgusu).
    let expected: [[u8; 4]; 6] = [
        [0x11, 0x22, 0x33, 0x44],
        [0x55, 0x66, 0x77, 0x88],
        [0x99, 0xAA, 0xBB, 0xCC],
        [0x01, 0x02, 0x03, 0xFF],
        [0xFE, 0xDC, 0xBA, 0x80],
        [0x10, 0x20, 0x30, 0x40],
    ];
    let offset = 16usize;
    let src_stride = 20usize;
    let mut pool_bytes = vec![0xEEu8; offset + src_stride * 2];
    for row in 0..2 {
        for col in 0..3 {
            let start = offset + row * src_stride + col * 4;
            pool_bytes[start..start + 4].copy_from_slice(&expected[row * 3 + col]);
        }
    }
    let expected_packed: Vec<u8> = expected.iter().flatten().copied().collect();

    for (name, wl_fmt, exp_fmt, exp_alpha) in [
        (
            "argb.shm",
            Format::Argb8888,
            PixelFormat::Bgra8,
            AlphaMode::Premultiplied,
        ),
        (
            "xrgb.shm",
            Format::Xrgb8888,
            PixelFormat::Bgrx8,
            AlphaMode::Opaque,
        ),
    ] {
        let (_f, _p, buf) = client.create_buffer(
            tmp.path(),
            name,
            3,
            2,
            src_stride as i32,
            offset as i32,
            wl_fmt,
            &pool_bytes,
        );
        wl.attach(Some(&buf), 0, 0);
        wl.commit();
        client.roundtrip();

        let frame = recv_until(
            &handle,
            Duration::from_secs(3),
            |ev| matches!(ev, WaylandEvent::Frame(f) if f.key.owner == sr && f.layout.format == exp_fmt),
        );
        let Some(WaylandEvent::Frame(f)) = frame else {
            panic!("{name} karesi gelmedi");
        };
        assert_eq!(f.layout.width, 3);
        assert_eq!(f.layout.height, 2);
        assert_eq!(f.layout.stride, 12);
        assert_eq!(f.layout.format, exp_fmt);
        assert_eq!(f.layout.alpha, exp_alpha);
        assert_eq!(f.pixels.as_ref(), expected_packed.as_slice());
    }
}

#[test]
fn frame_callback_only_on_frame_tick_and_when_visible() {
    let tmp = TempDir::new("framecb");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);
    let sr = sref(5, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 32,
            height: 32,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let (wl, _, _tl) = client.create_toplevel("framecb");
    let qh = client.queue.handle();

    // 1) Görünürken FrameTick gelmeden callback yanıtlanmamalı.
    let _cb1 = wl.frame(&qh, ());
    wl.commit();
    client.roundtrip();
    std::thread::sleep(Duration::from_millis(50));
    client.roundtrip();
    assert_eq!(
        client.state.frame_done_count, 0,
        "FrameTick olmadan callback gelmemeli"
    );

    // 2) FrameTick sonrası callback yanıtlanmalı.
    handle.send(WaylandCmd::FrameTick);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && client.state.frame_done_count < 1 {
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.state.frame_done_count, 1);

    // 3) Gizliyken FrameTick gönderilse bile callback yanıtlanmamalı.
    handle.send(WaylandCmd::Visible(sr, false));
    let _cb2 = wl.frame(&qh, ());
    wl.commit();
    client.roundtrip();
    for _ in 0..5 {
        handle.send(WaylandCmd::FrameTick);
        std::thread::sleep(Duration::from_millis(20));
    }
    client.roundtrip();
    assert_eq!(
        client.state.frame_done_count, 1,
        "gizliyken callback gelmemeli"
    );

    // 4) Tekrar görünür yapıp FrameTick gönderince bekleyen callback yanıtlanmalı.
    handle.send(WaylandCmd::Visible(sr, true));
    handle.send(WaylandCmd::FrameTick);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && client.state.frame_done_count < 2 {
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.state.frame_done_count, 2);
}

#[test]
fn pointer_coords_button_and_scroll_delivered() {
    let tmp = TempDir::new("pointer");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, None);
    let sr = sref(6, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 200,
            height: 150,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let (wl, _, _tl) = client.create_toplevel("ptr");
    let bytes = solid_buffer(200, 150, [0, 0, 0, 255]);
    let (_f, _p, buf) = client.create_buffer(
        tmp.path(),
        "ptr.shm",
        200,
        150,
        200 * 4,
        0,
        Format::Xrgb8888,
        &bytes,
    );
    wl.attach(Some(&buf), 0, 0);
    wl.commit();
    client.roundtrip();

    // Sunucu tarafında PartId(0)'ın oluştuğundan emin ol.
    let got_frame = recv_until(
        &handle,
        Duration::from_secs(3),
        |ev| matches!(ev, WaylandEvent::Frame(f) if f.key.owner == sr),
    );
    assert!(got_frame.is_some());

    let target = ImageKey {
        owner: sr,
        part: PartId(0),
    };
    const BTN_LEFT: u32 = 0x110;
    handle.send(WaylandCmd::Pointer {
        target,
        local: Point { x: 42.5, y: 73.25 },
        event: PointerEvent::Motion {
            position: Point { x: 0.0, y: 0.0 },
        },
    });
    handle.send(WaylandCmd::Pointer {
        target,
        local: Point { x: 42.5, y: 73.25 },
        event: PointerEvent::Button {
            button: BTN_LEFT,
            pressed: true,
        },
    });
    handle.send(WaylandCmd::Pointer {
        target,
        local: Point { x: 42.5, y: 73.25 },
        event: PointerEvent::Button {
            button: BTN_LEFT,
            pressed: false,
        },
    });
    handle.send(WaylandCmd::Pointer {
        target,
        local: Point { x: 42.5, y: 73.25 },
        event: PointerEvent::Scroll { dx: 1.5, dy: -3.25 },
    });

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && client.state.pointer_events.len() < 8 {
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(10));
    }

    let evs = &client.state.pointer_events;
    assert!(
        evs.iter().any(|e| matches!(
            e,
            RecordedPointer::Enter { x, y } if (*x - 42.5).abs() < 0.01 && (*y - 73.25).abs() < 0.01
        )),
        "Enter koordinatı hatalı: {evs:?}"
    );
    assert!(
        evs.contains(&RecordedPointer::Button {
            button: BTN_LEFT,
            state: WEnum::Value(ButtonState::Pressed),
        }),
        "Button Pressed gelmedi: {evs:?}"
    );
    assert!(
        evs.contains(&RecordedPointer::Button {
            button: BTN_LEFT,
            state: WEnum::Value(ButtonState::Released),
        }),
        "Button Released gelmedi: {evs:?}"
    );
    assert!(
        evs.iter().any(|e| matches!(
            e,
            RecordedPointer::Axis {
                axis: WEnum::Value(Axis::HorizontalScroll),
                value,
            } if (*value - 1.5).abs() < 0.01
        )),
        "Horizontal scroll gelmedi: {evs:?}"
    );
    assert!(
        evs.iter().any(|e| matches!(
            e,
            RecordedPointer::Axis {
                axis: WEnum::Value(Axis::VerticalScroll),
                value,
            } if (*value + 3.25).abs() < 0.01
        )),
        "Vertical scroll gelmedi: {evs:?}"
    );
    // GTK 4, konumla aynı pakette gelen kaydırmayı atar.
    assert!(
        evs.split(|e| *e == RecordedPointer::Frame).all(|frame| {
            let has = |f: fn(&RecordedPointer) -> bool| frame.iter().any(f);
            !(has(|e| matches!(e, RecordedPointer::Motion { .. }))
                && has(|e| matches!(e, RecordedPointer::Axis { .. })))
        }),
        "konum ve kaydırma aynı pakette: {evs:?}"
    );
}

#[test]
fn keymap_tr_layout_delivered_to_client() {
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let tr_keymap =
        xkb::Keymap::new_from_names(&ctx, "", "", "tr", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("tr keymap derlenemedi");
    let tr_text = tr_keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);

    let tmp = TempDir::new("keymap-tr");
    let rt = tmp.path().join("run");
    let handle = start_compositor(&rt, Some(tr_text.clone()));
    let sr = sref(7, 0);
    let sock = spawn_socket(
        &handle,
        &rt,
        sr,
        Size {
            width: 100,
            height: 100,
        },
    );

    let mut client = ConnectedClient::connect(&sock);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && client.state.keymap_received.is_none() {
        client.roundtrip();
        std::thread::sleep(Duration::from_millis(10));
    }

    let (fmt, received) = client
        .state
        .keymap_received
        .expect("wl_keyboard.keymap olayı gelmedi");
    assert_eq!(fmt, KeymapFormat::XkbV1);
    assert_eq!(
        received.trim_end_matches('\0'),
        tr_text.trim_end_matches('\0')
    );
    let parsed = xkb::Keymap::new_from_string(
        &ctx,
        received,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .expect("istemciye gelen keymap yeniden derlenemedi");
    assert_eq!(parsed.layout_get_name(0), "Turkish");
    for (evdev, expected) in [
        (26u32, "ğ"), // AD11
        (27, "ü"),    // AD12
        (39, "ş"),    // AC10
        (23, "ı"),    // AD08
        (51, "ö"),    // AB08
        (52, "ç"),    // AB09
    ] {
        let syms = parsed.key_get_syms_by_level(xkb::Keycode::new(evdev + 8), 0, 0);
        let ch = syms
            .first()
            .map(|&s| xkb::keysym_to_utf8(s))
            .unwrap_or_default();
        assert_eq!(ch, expected, "evdev {evdev} için '{expected}' bekleniyordu");
    }
}
