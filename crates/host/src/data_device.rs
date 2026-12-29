//! winit bağlantısında bağımsız Wayland kuyruğu.
use calloop::{
    EventLoop, Interest, Mode, PostAction,
    channel::{self, Event},
    generic::Generic,
};
use calloop_wayland_source::WaylandSource;
use nvgui_core::{
    clipboard::{Data, LIMIT, Pipe, URI, supported},
    geometry::Point,
};
use std::{
    collections::VecDeque,
    io::{self, PipeReader, PipeWriter, Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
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

const MAX_DROPS: usize = 4;
const MAX_OFFERS: usize = 16;
const DROP_IDLE: Duration = Duration::from_secs(5);
const DROP_TOTAL: Duration = Duration::from_secs(30);
const DROP_READ_CHUNK: usize = 16 * 1024;
const DROP_WRITE_CHUNK: usize = 4096;

enum Command {
    Data(Data),
    /// Bırakılan içerik okundu; kimlik eşleşirse kaynağa bitti denebilir.
    Read(u64),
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
                            Event::Msg(Command::Read(id)) => s.finish_drop(Some(id)),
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
                for offer in state.offers.drain_offers() {
                    offer.destroy();
                }
                if let Some(sel) = state.selection {
                    sel.destroy();
                }
                if let Some((offer, _)) = state.drag {
                    offer.destroy();
                }
                if let Some((_, offer)) = state.dropped {
                    offer.destroy();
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

struct DropGuard(Arc<AtomicUsize>);

impl DropGuard {
    fn try_acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let prev = active.fetch_add(1, Ordering::AcqRel);
        if prev >= max {
            active.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Self(Arc::clone(active)))
    }
}

impl Drop for DropGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Bekleyen `WlDataOffer` nesneleri ve MIME listeleri; üst sınır dolunca en eski atılır.
struct OfferStore<T> {
    items: VecDeque<(u32, T, Vec<String>)>,
}

impl<T> Default for OfferStore<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
        }
    }
}

impl<T> OfferStore<T> {
    fn insert(&mut self, id: u32, offer: T) -> Option<T> {
        let evicted = (self.items.len() >= MAX_OFFERS)
            .then(|| self.items.pop_front().map(|(_, old, _)| old))
            .flatten();
        self.items.push_back((id, offer, Vec::new()));
        evicted
    }
    fn add_mime(&mut self, id: u32, mime: String) {
        if let Some((_, _, mimes)) = self.items.iter_mut().find(|(k, _, _)| *k == id)
            && !mimes.contains(&mime)
        {
            mimes.push(mime);
        }
    }
    fn remove(&mut self, id: u32) -> Option<Vec<String>> {
        let pos = self.items.iter().position(|(k, _, _)| *k == id)?;
        self.items.remove(pos).map(|(_, _, mimes)| mimes)
    }
    fn drain_offers(&mut self) -> impl Iterator<Item = T> + '_ {
        self.items.drain(..).map(|(_, offer, _)| offer)
    }
}

fn take_matching<T>(slot: &mut Option<(u64, T)>, expected: Option<u64>) -> Option<T> {
    if expected.is_none() || slot.as_ref().is_some_and(|(id, _)| Some(*id) == expected) {
        slot.take().map(|(_, item)| item)
    } else {
        None
    }
}

fn calloop_io_err(e: calloop::Error) -> io::Error {
    match e {
        calloop::Error::IoError(err) => err,
        other => io::Error::other(other.to_string()),
    }
}

fn wait_ready(el: &mut EventLoop<'_, bool>, idle: Duration, deadline: Instant) -> io::Result<()> {
    let Some(remaining) = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
    else {
        return Err(io::ErrorKind::TimedOut.into());
    };
    let mut ready = false;
    el.dispatch(Some(idle.min(remaining)), &mut ready)
        .map_err(calloop_io_err)?;
    if ready {
        Ok(())
    } else {
        Err(io::ErrorKind::TimedOut.into())
    }
}

fn read_drop_pipe(
    source: &PipeReader,
    limit: usize,
    idle: Duration,
    total: Duration,
) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + total;
    let mut el = EventLoop::<bool>::try_new().map_err(calloop_io_err)?;
    el.handle()
        .insert_source(
            Generic::new(source.as_fd(), Interest::READ, Mode::Level),
            |_, _, ready| {
                *ready = true;
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| calloop_io_err(e.error))?;
    let mut reader = source;
    let mut out = Vec::new();
    let mut buf = [0u8; DROP_READ_CHUNK];
    loop {
        wait_ready(&mut el, idle, deadline)?;
        let room = limit.saturating_add(1).saturating_sub(out.len());
        let max = buf.len().min(room);
        match reader.read(&mut buf[..max]) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        "bırakılan içerik sınırı aşıyor",
                    ));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
}

fn write_drop_pipe(
    sink: &PipeWriter,
    mut rest: &[u8],
    idle: Duration,
    total: Duration,
) -> io::Result<()> {
    if rest.is_empty() {
        return Ok(());
    }
    let deadline = Instant::now() + total;
    let mut el = EventLoop::<bool>::try_new().map_err(calloop_io_err)?;
    el.handle()
        .insert_source(
            Generic::new(sink.as_fd(), Interest::WRITE, Mode::Level),
            |_, _, ready| {
                *ready = true;
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| calloop_io_err(e.error))?;
    let mut writer = sink;
    while !rest.is_empty() {
        wait_ready(&mut el, idle, deadline)?;
        let chunk = &rest[..rest.len().min(DROP_WRITE_CHUNK)];
        match writer.write(chunk) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[derive(Default)]
struct State {
    stop: bool,
    share: bool,
    emit: Option<Box<dyn Fn(Data) + Send>>,
    commands: Option<channel::Sender<Command>>,
    drop_id: u64,
    active_drops: Arc<AtomicUsize>,
    /// Bırakılan ama henüz okunmakta olan teklif ve kimliği.
    dropped: Option<(u64, WlDataOffer)>,
    manager: Option<WlDataDeviceManager>,
    seat: Option<WlSeat>,
    device: Option<WlDataDevice>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    serial: Option<u32>,
    pending: Option<(u64, Vec<String>)>,
    source: Option<WlDataSource>,
    offers: OfferStore<WlDataOffer>,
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
    /// Masaüstü seçimi bizim değilse ve paylaşım açıksa bekleyen teklifi siler.
    fn clear_pending_for_selection(&mut self, mimes: &[String]) -> bool {
        let own = marker();
        if !self.share || mimes.contains(&own) {
            return false;
        }
        self.pending = None;
        true
    }
    /// Kaynak `finish` alınca göndermeyi bırakabilir (GTK boş boru kapatır); bu yüzden
    /// içerik önce bu uçta okunur, sonra bitti denir.
    fn receive_drop(&mut self, offer: WlDataOffer) {
        self.finish_drop(None);
        let Some(guard) = DropGuard::try_acquire(&self.active_drops, MAX_DROPS) else {
            tracing::warn!("bırakma sınırı dolu ({MAX_DROPS}), bırakma yok sayıldı");
            offer.destroy();
            return self.emit(Data::Leave);
        };
        let pipes = std::io::pipe().and_then(|from| Ok((from, std::io::pipe()?)));
        let ((source, source_write), (sink_read, sink)) = match pipes {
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
        self.drop_id = self.drop_id.wrapping_add(1);
        let id = self.drop_id;
        self.dropped = Some((id, offer));
        self.emit(Data::Drop(OwnedFd::from(sink_read).into()));
        let spawned = thread::Builder::new()
            .name("nvgui-birakma".into())
            .spawn(move || {
                let _guard = guard;
                let read = read_drop_pipe(&source, LIMIT, DROP_IDLE, DROP_TOTAL);
                drop(source);
                if let Err(e) = &read {
                    tracing::debug!(%e, "bırakılan içerik okunamadı");
                }
                if commands.send(Command::Read(id)).is_err() {
                    return;
                }
                // Yarım ya da aşırı büyük liste hiç verilmez.
                if let Ok(bytes) = read
                    && let Err(e) = write_drop_pipe(&sink, &bytes, DROP_IDLE, DROP_TOTAL)
                {
                    tracing::debug!(%e, "bırakılan liste okunmadı");
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(%e, "bırakma okunamadı");
            self.finish_drop(Some(id));
        }
    }
    fn finish_drop(&mut self, expected: Option<u64>) {
        if let Some(offer) = take_matching(&mut self.dropped, expected) {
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
            s.offers.add_mime(o.id().protocol_id(), mime_type);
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
            DataOffer { id } => {
                let pid = id.id().protocol_id();
                if let Some(old) = s.offers.insert(pid, id) {
                    old.destroy();
                }
            }
            Selection { id } => {
                let m = id
                    .as_ref()
                    .and_then(|o| s.offers.remove(o.id().protocol_id()))
                    .unwrap_or_default();
                if !s.clear_pending_for_selection(&m) {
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
                    .remove(o.id().protocol_id())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_race_ignores_stale_read_id() {
        let mut dropped = Some((2u64, "ikinci"));
        assert_eq!(take_matching(&mut dropped, Some(1)), None);
        assert_eq!(dropped, Some((2, "ikinci")));
        assert_eq!(take_matching(&mut dropped, Some(2)), Some("ikinci"));
        assert_eq!(dropped, None);

        let mut forced = Some((3u64, "ucuncu"));
        assert_eq!(take_matching(&mut forced, None), Some("ucuncu"));
        assert_eq!(forced, None);
    }

    #[test]
    fn drop_read_times_out_when_source_stays_open() {
        let (source, _writer) = std::io::pipe().unwrap();
        let start = Instant::now();
        let err = read_drop_pipe(
            &source,
            1024,
            Duration::from_millis(50),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn drop_write_times_out_when_sink_is_full() {
        let (_reader, sink) = std::io::pipe().unwrap();
        let payload = vec![0x5au8; 2 * 1024 * 1024];
        let start = Instant::now();
        let err = write_drop_pipe(
            &sink,
            &payload,
            Duration::from_millis(50),
            Duration::from_millis(500),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn drop_pipe_transfers_large_payload_and_rejects_over_limit() {
        let io_timeout = Duration::from_secs(1);
        let total = Duration::from_secs(2);

        let (empty_r, empty_w) = std::io::pipe().unwrap();
        drop(empty_w);
        assert!(
            read_drop_pipe(&empty_r, 16, io_timeout, total)
                .unwrap()
                .is_empty()
        );

        let expected: Vec<u8> = (0..(128 * 1024 + 137)).map(|i| (i % 251) as u8).collect();
        let sent = expected.clone();
        let (reader, writer) = std::io::pipe().unwrap();
        let t = thread::spawn(move || {
            let res = write_drop_pipe(&writer, &sent, io_timeout, total);
            drop(writer);
            res
        });
        let got = read_drop_pipe(&reader, expected.len(), io_timeout, total).unwrap();
        drop(reader);
        assert!(t.join().unwrap().is_ok());
        assert_eq!(got, expected);

        const SMALL_LIMIT: usize = 70 * 1024;
        let over = vec![b'x'; SMALL_LIMIT + 1];
        let (reader, writer) = std::io::pipe().unwrap();
        let t = thread::spawn(move || {
            let _ = write_drop_pipe(&writer, &over, io_timeout, total);
        });
        let err = read_drop_pipe(&reader, SMALL_LIMIT, io_timeout, total).unwrap_err();
        drop(reader);
        t.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn drop_guard_enforces_limit_and_releases() {
        let active = Arc::new(AtomicUsize::new(0));
        let mut guards = Vec::new();
        for _ in 0..MAX_DROPS {
            guards.push(DropGuard::try_acquire(&active, MAX_DROPS).unwrap());
        }
        assert_eq!(active.load(Ordering::Acquire), MAX_DROPS);
        assert!(DropGuard::try_acquire(&active, MAX_DROPS).is_none());
        assert_eq!(active.load(Ordering::Acquire), MAX_DROPS);

        drop(guards.pop());
        assert_eq!(active.load(Ordering::Acquire), MAX_DROPS - 1);
        let replacement = DropGuard::try_acquire(&active, MAX_DROPS).unwrap();
        assert_eq!(active.load(Ordering::Acquire), MAX_DROPS);

        drop(replacement);
        drop(guards);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[test]
    fn selection_clears_pending_only_for_foreign_shared_selection() {
        let mut state = State {
            share: true,
            pending: Some((7, vec!["text/plain".into()])),
            ..Default::default()
        };

        assert!(!state.clear_pending_for_selection(&["text/plain".into(), marker()]));
        assert!(state.pending.is_some());

        state.share = false;
        assert!(!state.clear_pending_for_selection(&["text/plain".into()]));
        assert!(state.pending.is_some());

        state.share = true;
        assert!(state.clear_pending_for_selection(&["text/plain".into()]));
        assert!(state.pending.is_none());
    }

    #[test]
    fn offer_store_ignores_late_mimes_bounds_capacity_and_removes() {
        let mut store: OfferStore<u32> = OfferStore::default();
        store.add_mime(42, "text/plain".into());
        assert_eq!(store.remove(42), None);
        assert!(store.items.is_empty());

        let mut evicted = Vec::new();
        for i in 0..(MAX_OFFERS + 10) as u32 {
            if let Some(old) = store.insert(i, i) {
                evicted.push(old);
            }
        }
        assert_eq!(store.items.len(), MAX_OFFERS);
        assert_eq!(evicted, (0..10u32).collect::<Vec<_>>());

        let id = MAX_OFFERS as u32;
        store.add_mime(id, URI.into());
        store.add_mime(id, URI.into());
        assert_eq!(store.remove(id), Some(vec![URI.into()]));
        assert_eq!(store.remove(id), None);

        store.add_mime(id, "text/plain".into());
        assert_eq!(store.items.len(), MAX_OFFERS - 1);

        let drained: Vec<u32> = store.drain_offers().collect();
        assert_eq!(drained.len(), MAX_OFFERS - 1);
        assert!(store.items.is_empty());
    }
}
