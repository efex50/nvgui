//! winit bağlantısında bağımsız Wayland kuyruğu.
use calloop::{
    EventLoop,
    channel::{self, Event},
};
use calloop_wayland_source::WaylandSource;
use nvgui_core::{
    clipboard::{Data, LIMIT, Pipe, URI, supported},
    geometry::Point,
};
use std::{
    collections::HashMap,
    io::{Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::Arc,
    thread,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    backend::Backend,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
    },
};
use winit::{
    raw_window_handle::{HasDisplayHandle, RawDisplayHandle},
    window::Window,
};

enum Command {
    Data(Data),
    /// Bırakılan içerik okundu; kaynağa bitti denebilir.
    Read,
    Stop,
}

pub struct Device {
    tx: channel::Sender<Command>,
    thread: Option<thread::JoinHandle<()>>,
    _window: Arc<Window>,
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            tracing::warn!("pano iş parçacığı beklenmedik şekilde kapandı")
        }
    }
}

impl Device {
    pub fn start(
        window: Arc<Window>,
        share: bool,
        emit: impl Fn(Data) + Send + 'static,
    ) -> Option<Self> {
        let RawDisplayHandle::Wayland(d) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: winit'in geçerli wl_display'i ödünç alınır. Drop, pencere Arc'ını
        // bırakmadan önce kuyruğu ve Backend'in tüm kopyalarını taşıyan thread'i bekler.
        let backend = unsafe { Backend::from_foreign_display(d.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (tx, rx) = channel::channel();
        let commands = tx.clone();
        let thread = thread::Builder::new()
            .name("nvgui-pano".into())
            .spawn(move || {
                let queue = conn.new_event_queue::<State>();
                let qh = queue.handle();
                let _registry = conn.display().get_registry(&qh, ());
                let mut state = State {
                    share,
                    emit: Some(Box::new(emit)),
                    commands: Some(commands),
                    ..Default::default()
                };
                let Ok(mut el) = EventLoop::<State>::try_new() else {
                    return tracing::warn!("pano olay döngüsü açılamadı");
                };
                if WaylandSource::new(conn.clone(), queue)
                    .insert(el.handle())
                    .is_err()
                    || el
                        .handle()
                        .insert_source(rx, move |msg, _, s| match msg {
                            Event::Msg(Command::Data(data)) => s.command(data, &qh),
                            Event::Msg(Command::Read) => s.finish_drop(),
                            _ => s.stop = true,
                        })
                        .is_err()
                {
                    return tracing::warn!("pano kuyruğu bağlanamadı");
                }
                while !state.stop {
                    if let Err(e) = el.dispatch(None, &mut state) {
                        tracing::warn!(%e,"pano kuyruğu kapandı");
                        break;
                    }
                }
                if let Some(src) = state.source {
                    src.destroy()
                }
                if let Some(dev) = state.device.filter(|d| d.version() >= 2) {
                    dev.release()
                }
                if let Some(k) = state.keyboard.filter(|k| k.version() >= 3) {
                    k.release()
                }
                if let Some(p) = state.pointer.filter(|p| p.version() >= 3) {
                    p.release()
                }
                if let Some(seat) = state.seat.filter(|s| s.version() >= 5) {
                    seat.release()
                }
                if let Err(e) = conn.flush() {
                    tracing::debug!(%e,"pano kapatılıyor")
                }
            })
            .map_err(|e| tracing::warn!(%e,"pano başlatılamadı"))
            .ok()?;
        Some(Self {
            tx,
            thread: Some(thread),
            _window: window,
        })
    }
    pub fn send(&self, data: Data) {
        if self.tx.send(Command::Data(data)).is_err() {
            tracing::debug!("pano kuyruğu kapalı")
        }
    }
}

#[derive(Default)]
struct State {
    stop: bool,
    share: bool,
    emit: Option<Box<dyn Fn(Data) + Send>>,
    commands: Option<channel::Sender<Command>>,
    /// Bırakılan ama henüz okunmakta olan teklif.
    dropped: Option<WlDataOffer>,
    manager: Option<WlDataDeviceManager>,
    seat: Option<WlSeat>,
    device: Option<WlDataDevice>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    serial: Option<u32>,
    pending: Option<(u64, Vec<String>)>,
    source: Option<WlDataSource>,
    offers: HashMap<u32, Vec<String>>,
    selection: Option<WlDataOffer>,
    seq: u64,
    drag: Option<(WlDataOffer, u32)>,
    motion: u64,
    accepted: bool,
}

fn marker() -> String {
    format!("application/x-nvgui-owner-{}", std::process::id())
}

impl State {
    fn emit(&self, d: Data) {
        if let Some(cb) = &self.emit {
            cb(d)
        }
    }
    fn publish(&mut self, qh: &QueueHandle<Self>) {
        let (Some(m), Some(dev), Some(serial)) = (&self.manager, &self.device, self.serial) else {
            return;
        };
        let Some((seq, mimes)) = self.pending.take() else {
            return;
        };
        let src = (!mimes.is_empty()).then(|| {
            let src = m.create_data_source(qh, seq);
            for mime in mimes {
                src.offer(mime)
            }
            src.offer(marker());
            src
        });
        dev.set_selection(src.as_ref(), serial);
        if let Some(old) = std::mem::replace(&mut self.source, src) {
            old.destroy()
        }
    }
    fn command(&mut self, d: Data, qh: &QueueHandle<Self>) {
        match d {
            Data::Offer(seq, mimes) if self.share => {
                self.pending = Some((seq, mimes));
                self.publish(qh)
            }
            Data::Read(seq, mime, Pipe(Some(fd))) if self.share && self.seq == seq => {
                if let Some(sel) = &self.selection {
                    sel.receive(mime, fd.as_fd())
                }
            }
            Data::Accept(id, yes) if id == self.motion => self.accept(yes),
            _ => {}
        }
    }
    fn accept(&mut self, yes: bool) {
        if let Some((offer, serial)) = &self.drag {
            self.accepted = yes;
            offer.accept(*serial, yes.then(|| URI.to_owned()));
            if offer.version() >= 3 {
                let action = if yes {
                    DndAction::Copy
                } else {
                    DndAction::empty()
                };
                offer.set_actions(action, action);
            }
        }
    }
    /// Kaynak `finish` alınca göndermeyi bırakabilir (GTK boş boru kapatır); bu yüzden
    /// içerik önce bu uçta okunur, sonra bitti denir.
    fn receive_drop(&mut self, offer: WlDataOffer) {
        self.finish_drop();
        let pipes = std::io::pipe().and_then(|from| Ok((from, std::io::pipe()?)));
        let ((mut source, source_write), (sink_read, mut sink)) = match pipes {
            Ok(pipes) => pipes,
            Err(e) => {
                tracing::warn!(%e, "bırakma borusu açılamadı");
                offer.destroy();
                return self.emit(Data::Leave);
            }
        };
        let Some(commands) = self.commands.clone() else {
            return offer.destroy();
        };
        offer.receive(URI.to_owned(), source_write.as_fd());
        self.dropped = Some(offer);
        self.emit(Data::Drop(OwnedFd::from(sink_read).into()));
        let spawned = thread::Builder::new()
            .name("nvgui-birakma".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let read = (&mut source).take(LIMIT as u64 + 1).read_to_end(&mut bytes);
                if commands.send(Command::Read).is_err() {
                    return;
                }
                // Yarım ya da aşırı büyük liste hiç verilmez.
                if read.is_ok() && bytes.len() <= LIMIT && sink.write_all(&bytes).is_err() {
                    tracing::debug!("bırakılan liste okunmadı");
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(%e, "bırakma okunamadı");
        }
    }
    fn finish_drop(&mut self) {
        if let Some(offer) = self.dropped.take() {
            if offer.version() >= 3 {
                offer.finish();
            }
            offer.destroy();
        }
    }
    fn motion(&mut self, x: f64, y: f64) {
        if self.drag.is_some() {
            self.motion = self.motion.wrapping_add(1);
            self.emit(Data::Drag(
                self.motion,
                Point {
                    x: x as f32,
                    y: y as f32,
                },
            ));
        }
    }
}

wayland_client::delegate_noop!(State: ignore WlDataDeviceManager);
impl Dispatch<WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        r: &WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = e
        {
            match interface.as_str() {
                "wl_seat" if s.seat.is_none() => s.seat = Some(r.bind(name, version.min(7), q, ())),
                "wl_data_device_manager" if s.manager.is_none() => {
                    s.manager = Some(r.bind(name, version.min(3), q, ()))
                }
                _ => return,
            }
            if let (Some(m), Some(seat)) = (&s.manager, &s.seat) {
                s.device = Some(m.get_data_device(seat, q, ()))
            }
        }
    }
}
impl Dispatch<WlSeat, ()> for State {
    fn event(
        s: &mut Self,
        seat: &WlSeat,
        e: wl_seat::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if s.share
            && let wl_seat::Event::Capabilities {
                capabilities: WEnum::Value(c),
            } = e
        {
            if c.contains(wl_seat::Capability::Keyboard) && s.keyboard.is_none() {
                s.keyboard = Some(seat.get_keyboard(q, ()))
            }
            if c.contains(wl_seat::Capability::Pointer) && s.pointer.is_none() {
                s.pointer = Some(seat.get_pointer(q, ()))
            }
        }
    }
}
impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        s: &mut Self,
        _: &WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        match e {
            wl_keyboard::Event::Enter { serial, .. } | wl_keyboard::Event::Key { serial, .. } => {
                s.serial = Some(serial);
                s.publish(q)
            }
            wl_keyboard::Event::Leave { .. } => s.serial = None,
            _ => {}
        }
    }
}
impl Dispatch<WlPointer, ()> for State {
    fn event(
        s: &mut Self,
        _: &WlPointer,
        e: wl_pointer::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button { serial, .. } = e {
            s.serial = Some(serial);
            s.publish(q)
        }
    }
}
impl Dispatch<WlDataSource, u64> for State {
    fn event(
        s: &mut Self,
        src: &WlDataSource,
        e: wl_data_source::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if s.source.as_ref() != Some(src) {
            return;
        }
        match e {
            wl_data_source::Event::Send { mime_type, fd } if supported(&mime_type) => {
                s.emit(Data::Read(*id, mime_type, fd.into()))
            }
            wl_data_source::Event::Cancelled => {
                src.destroy();
                s.source = None
            }
            _ => {}
        }
    }
}
impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        s: &mut Self,
        o: &WlDataOffer,
        e: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = e
            && (supported(&mime_type) || mime_type == marker())
        {
            let m = s.offers.entry(o.id().protocol_id()).or_default();
            if !m.contains(&mime_type) {
                m.push(mime_type)
            }
        }
    }
}
impl Dispatch<WlDataDevice, ()> for State {
    wayland_client::event_created_child!(State,WlDataDevice,[0=>(WlDataOffer,())]);
    fn event(
        s: &mut Self,
        _: &WlDataDevice,
        e: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_data_device::Event::*;
        match e {
            Selection { id } => {
                let m = id
                    .as_ref()
                    .and_then(|o| s.offers.remove(&o.id().protocol_id()))
                    .unwrap_or_default();
                if !s.share || m.contains(&marker()) {
                    if let Some(o) = id {
                        o.destroy()
                    }
                    return;
                }
                if let Some(old) = std::mem::replace(&mut s.selection, id) {
                    old.destroy()
                }
                s.seq = s.seq.wrapping_add(1);
                s.emit(Data::Offer(s.seq, m));
            }
            Enter {
                serial,
                x,
                y,
                id: Some(o),
                ..
            } => {
                let file = s
                    .offers
                    .remove(&o.id().protocol_id())
                    .is_some_and(|m| m.iter().any(|t| t == URI));
                if !file {
                    o.accept(serial, None);
                    o.destroy();
                    return;
                }
                s.drag = Some((o, serial));
                s.accept(true);
                s.motion(x, y);
            }
            Motion { x, y, .. } => s.motion(x, y),
            Leave => {
                if let Some((o, _)) = s.drag.take() {
                    o.destroy();
                    s.emit(Data::Leave)
                }
            }
            Drop => {
                if let Some((o, _)) = s.drag.take() {
                    if s.accepted {
                        s.receive_drop(o);
                    } else {
                        s.emit(Data::Leave);
                        o.destroy();
                    }
                }
            }
            _ => {}
        }
    }
}
