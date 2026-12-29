//! Pano ve bırakma içeriğinin `present` bağlantısından geçişi. İki uç arasında ssh
//! olabildiği için FD taşınmaz: boru bir uçta okunur, parçalar karşıda boruya yazılır.
//! Onaylanmamış parça sayısı sınırlıdır; büyük içerik tuş ve karelerin önünde yığılmaz.

use nvgui_core::clipboard::{Data, LIMIT, Pipe};
use nvgui_core::geometry::Point;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel,
};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const CHUNK: usize = 32 << 10;
/// Aynı anda yolda olabilecek onaysız parça.
pub const WINDOW: usize = 8;
/// İlerleme olmadan beklenen en uzun süre.
const IDLE: Duration = Duration::from_secs(5);
const MAX_TRANSFERS: usize = 8;
/// Giden parça kuyruğunun üst sınırı; kontrol iletileri bundan ayrıdır.
const CHUNK_QUEUE: usize = WINDOW * 2;

/// Kablodaki pano iletisi. `req` bir içerik aktarımını adlandırır.
#[derive(Debug, Clone, PartialEq)]
pub enum Wire {
    Offer(u64, Vec<String>),
    Read {
        req: u64,
        seq: u64,
        mime: String,
    },
    Drop {
        req: u64,
    },
    Chunk {
        req: u64,
        bytes: Vec<u8>,
        last: bool,
    },
    Ack(u64),
    Abort(u64),
    Drag(u64, Point),
    Accept(u64, bool),
    Leave,
    RemoteDrop,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// (parça, son mu)
type ChunkSender = SyncSender<(Vec<u8>, bool)>;

struct Slot<T> {
    tx: T,
    done: Arc<AtomicBool>,
}

impl<T> Slot<T> {
    fn new(tx: T, active: Arc<AtomicUsize>) -> (Self, DoneGuard) {
        let done = Arc::new(AtomicBool::new(false));
        active.fetch_add(1, Ordering::AcqRel);
        let guard = DoneGuard {
            done: Arc::clone(&done),
            active,
        };
        (Self { tx, done }, guard)
    }

    fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
}

struct DoneGuard {
    done: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
        self.done.store(true, Ordering::Release);
    }
}

struct ChunkBuf {
    items: VecDeque<Wire>,
    closed: bool,
}

#[derive(Clone)]
struct ChunkQueue(Arc<(Mutex<ChunkBuf>, Condvar)>);

impl ChunkQueue {
    fn new() -> Self {
        Self(Arc::new((
            Mutex::new(ChunkBuf {
                items: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        )))
    }

    fn push(&self, wire: Wire, idle: Duration) -> io::Result<()> {
        let (lock, cv) = &*self.0;
        let deadline = Instant::now() + idle;
        let mut buf = lock.lock().unwrap_or_else(|e| e.into_inner());
        while buf.items.len() >= CHUNK_QUEUE && !buf.closed {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let (next, res) = cv
                .wait_timeout(buf, left)
                .unwrap_or_else(|e| e.into_inner());
            buf = next;
            if res.timed_out() && buf.items.len() >= CHUNK_QUEUE && !buf.closed {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        if buf.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        buf.items.push_back(wire);
        Ok(())
    }

    fn pop(&self) -> Option<Wire> {
        let (lock, cv) = &*self.0;
        let mut buf = lock.lock().unwrap_or_else(|e| e.into_inner());
        let wire = buf.items.pop_front()?;
        cv.notify_one();
        Some(wire)
    }

    fn close(&self) {
        let (lock, cv) = &*self.0;
        lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        cv.notify_all();
    }
}

#[derive(Clone)]
struct Outbox {
    ctrl: Sender<Wire>,
    chunks: ChunkQueue,
    wake: Wake,
}

impl Outbox {
    fn push(&self, wire: Wire) {
        if self.ctrl.send(wire).is_ok() {
            (self.wake)();
        }
    }

    fn push_chunk(&self, wire: Wire, idle: Duration) -> io::Result<()> {
        self.chunks.push(wire, idle)?;
        (self.wake)();
        Ok(())
    }
}

/// Bir bağlantının aktarım durumu. Düşünce süren aktarımlar sonlanır.
pub struct Tunnel {
    server: bool,
    idle: Duration,
    outbox: Outbox,
    ctrl: Receiver<Wire>,
    /// Borudan okuyup parça yollayanlar; onay bekler.
    sending: HashMap<u64, Slot<SyncSender<()>>>,
    /// Gelen parçaları boruya yazanlar.
    receiving: HashMap<u64, Slot<ChunkSender>>,
    /// Haritadan silinse bile henüz bitmemiş canlı işçi sayıları.
    active_senders: Arc<AtomicUsize>,
    active_receivers: Arc<AtomicUsize>,
    next: u64,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.outbox.chunks.close();
    }
}

impl Tunnel {
    /// İki ucun numaraları çakışmasın diye sunucu tek, pencere çift sayı kullanır.
    pub fn new(server: bool, wake: Wake) -> Self {
        let (ctrl_tx, ctrl) = channel();
        Self {
            server,
            idle: IDLE,
            outbox: Outbox {
                ctrl: ctrl_tx,
                chunks: ChunkQueue::new(),
                wake,
            },
            ctrl,
            sending: HashMap::new(),
            receiving: HashMap::new(),
            active_senders: Arc::new(AtomicUsize::new(0)),
            active_receivers: Arc::new(AtomicUsize::new(0)),
            next: u64::from(server),
        }
    }

    #[cfg(test)]
    fn with_idle(server: bool, wake: Wake, idle: Duration) -> Self {
        let mut t = Self::new(server, wake);
        t.idle = idle;
        t
    }

    /// Kabloya yazılacak sıradaki ileti; kontrol iletileri parçalardan önce çıkar.
    pub fn pop(&self) -> Option<Wire> {
        if let Ok(wire) = self.ctrl.try_recv() {
            return Some(wire);
        }
        self.outbox.chunks.pop()
    }

    fn id(&mut self) -> u64 {
        self.next += 2;
        self.next
    }

    fn peer_id(&self, req: u64) -> bool {
        req != 0 && (req & 1) != u64::from(self.server)
    }

    /// Bu uçtan karşıya.
    pub fn send(&mut self, data: Data) {
        match data {
            Data::Offer(seq, mimes) => self.outbox.push(Wire::Offer(seq, mimes)),
            Data::Read(seq, mime, Pipe(Some(fd))) => {
                let req = self.id();
                if self.start_receiving(req, fd) {
                    self.outbox.push(Wire::Read { req, seq, mime });
                }
            }
            Data::Drop(Pipe(Some(fd))) => {
                let req = self.id();
                if self.start_sending(req, fd) {
                    self.outbox.push(Wire::Drop { req });
                }
            }
            Data::Drag(id, p) => self.outbox.push(Wire::Drag(id, p)),
            Data::Accept(id, yes) => self.outbox.push(Wire::Accept(id, yes)),
            Data::Leave => self.outbox.push(Wire::Leave),
            Data::RemoteDrop => self.outbox.push(Wire::RemoteDrop),
            Data::Read(..) | Data::Drop(_) => tracing::debug!("borusuz aktarım yok sayıldı"),
        }
    }

    /// Karşıdan gelen; yerel uca verilecek bir şey varsa döner.
    pub fn receive(&mut self, wire: Wire) -> Option<Data> {
        match wire {
            Wire::Offer(seq, mimes) => return Some(Data::Offer(seq, mimes)),
            Wire::Read { req, seq, mime } => {
                if !self.peer_id(req) {
                    self.outbox.push(Wire::Abort(req));
                    return None;
                }
                self.sending.retain(|_, s| !s.is_done());
                if self.sending.contains_key(&req) {
                    tracing::warn!(req, "çakışan aktarım isteği yok sayıldı");
                    return None;
                }
                if self.sending.len() >= MAX_TRANSFERS
                    || self.active_senders.load(Ordering::Acquire) >= MAX_TRANSFERS
                {
                    tracing::warn!("aktarım sınırı aşıldı");
                    self.outbox.push(Wire::Abort(req));
                    return None;
                }
                let (read, write) = self.pipe(req)?;
                if self.start_sending(req, Arc::new(read)) {
                    return Some(Data::Read(seq, mime, write.into()));
                }
            }
            Wire::Drop { req } => {
                if !self.peer_id(req) {
                    self.outbox.push(Wire::Abort(req));
                    return None;
                }
                self.receiving.retain(|_, s| !s.is_done());
                if self.receiving.contains_key(&req) {
                    tracing::warn!(req, "çakışan aktarım isteği yok sayıldı");
                    return None;
                }
                if self.receiving.len() >= MAX_TRANSFERS
                    || self.active_receivers.load(Ordering::Acquire) >= MAX_TRANSFERS
                {
                    tracing::warn!("aktarım sınırı aşıldı");
                    self.outbox.push(Wire::Abort(req));
                    return None;
                }
                let (read, write) = self.pipe(req)?;
                if self.start_receiving(req, Arc::new(write)) {
                    return Some(Data::Drop(read.into()));
                }
            }
            Wire::Chunk { req, bytes, last } => {
                let full = self
                    .receiving
                    .get(&req)
                    .is_some_and(|s| s.tx.try_send((bytes, last)).is_err());
                if full {
                    // Yazıcı bitti ya da karşı uç onay beklemeden yolluyor.
                    self.receiving.remove(&req);
                    self.outbox.push(Wire::Abort(req));
                } else if last {
                    self.receiving.remove(&req);
                }
            }
            Wire::Ack(req) => {
                let disconnected = self.sending.get(&req).is_some_and(|s| {
                    matches!(s.tx.try_send(()), Err(TrySendError::Disconnected(_)))
                });
                if disconnected {
                    self.sending.remove(&req);
                }
            }
            Wire::Abort(req) => {
                self.sending.remove(&req);
                self.receiving.remove(&req);
            }
            Wire::Drag(id, p) => return Some(Data::Drag(id, p)),
            Wire::Accept(id, yes) => return Some(Data::Accept(id, yes)),
            Wire::Leave => return Some(Data::Leave),
            Wire::RemoteDrop => return Some(Data::RemoteDrop),
        }
        None
    }

    fn pipe(&mut self, req: u64) -> Option<(OwnedFd, OwnedFd)> {
        match io::pipe() {
            Ok((r, w)) => Some((r.into(), w.into())),
            Err(e) => {
                tracing::warn!(%e, "pano borusu açılamadı");
                self.outbox.push(Wire::Abort(req));
                None
            }
        }
    }

    fn start_receiving(&mut self, req: u64, fd: Arc<OwnedFd>) -> bool {
        self.receiving.retain(|_, s| !s.is_done());
        if self.receiving.len() >= MAX_TRANSFERS
            || self.active_receivers.load(Ordering::Acquire) >= MAX_TRANSFERS
        {
            tracing::warn!("aktarım sınırı aşıldı");
            self.outbox.push(Wire::Abort(req));
            return false;
        }
        let (tx, rx) = sync_channel(WINDOW + 1);
        let (slot, guard) = Slot::new(tx, Arc::clone(&self.active_receivers));
        let outbox = self.outbox.clone();
        let idle = self.idle;
        let ok = spawn(move || {
            let _guard = guard;
            if let Err(e) = write_chunks(&fd, &rx, req, &outbox, idle) {
                tracing::warn!(%e, "pano aktarımı kesildi");
                outbox.push(Wire::Abort(req));
            }
        });
        if ok {
            self.receiving.insert(req, slot);
        } else {
            self.outbox.push(Wire::Abort(req));
        }
        ok
    }

    fn start_sending(&mut self, req: u64, fd: Arc<OwnedFd>) -> bool {
        self.sending.retain(|_, s| !s.is_done());
        if self.sending.len() >= MAX_TRANSFERS
            || self.active_senders.load(Ordering::Acquire) >= MAX_TRANSFERS
        {
            tracing::warn!("aktarım sınırı aşıldı");
            self.outbox.push(Wire::Abort(req));
            return false;
        }
        let (tx, rx) = sync_channel(WINDOW);
        let (slot, guard) = Slot::new(tx, Arc::clone(&self.active_senders));
        let outbox = self.outbox.clone();
        let idle = self.idle;
        let ok = spawn(move || {
            let _guard = guard;
            if let Err(e) = read_chunks(&fd, &rx, req, &outbox, idle) {
                tracing::warn!(%e, "pano aktarımı kesildi");
                outbox.push(Wire::Abort(req));
            }
        });
        if ok {
            self.sending.insert(req, slot);
        } else {
            self.outbox.push(Wire::Abort(req));
        }
        ok
    }
}

fn spawn(f: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name("nvgui-tunel".into())
        .spawn(f)
        .map_err(|e| tracing::warn!(%e, "pano işçisi başlatılamadı"))
        .is_ok()
}

fn wait(fd: &impl AsFd, flag: PollFlags, idle: Duration) -> io::Result<()> {
    let ts = Timespec {
        tv_sec: idle.as_secs() as _,
        tv_nsec: idle.subsec_nanos() as _,
    };
    if poll(&mut [PollFd::new(fd, flag)], Some(&ts))? == 0 {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

fn open(fd: &OwnedFd) -> io::Result<File> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(File::from(fd.try_clone()?))
}

/// `fd`'yi karşıya akıtır. Borunun yazma ucu bizde kalmamalı, yoksa EOF gelmez.
fn read_chunks(
    fd: &Arc<OwnedFd>,
    acks: &Receiver<()>,
    req: u64,
    out: &Outbox,
    idle: Duration,
) -> io::Result<()> {
    let mut file = open(fd)?;
    let mut buf = vec![0; CHUNK];
    let (mut credit, mut total) = (WINDOW, 0usize);
    loop {
        wait(&file, PollFlags::IN, idle)?;
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        };
        total += n;
        if total > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        while acks.try_recv().is_ok() {
            credit = (credit + 1).min(WINDOW);
        }
        if credit == 0 {
            match acks.recv_timeout(idle) {
                Ok(()) => credit = 1,
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                // Kanal kapanırsa aktarım yerel ya da karşı uçça bırakılmıştır.
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        credit -= 1;
        out.push_chunk(
            Wire::Chunk {
                req,
                bytes: buf[..n].to_vec(),
                last: n == 0,
            },
            idle,
        )?;
        if n == 0 {
            return Ok(());
        }
    }
}

fn write_chunks(
    fd: &Arc<OwnedFd>,
    chunks: &Receiver<(Vec<u8>, bool)>,
    req: u64,
    out: &Outbox,
    idle: Duration,
) -> io::Result<()> {
    let mut file = open(fd)?;
    let mut total = 0usize;
    loop {
        let (bytes, last) = match chunks.recv_timeout(idle) {
            Ok(item) => item,
            Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
            // Kanal kapanırsa aktarım yerel ya da karşı uçça bırakılmıştır.
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        total += bytes.len();
        if total > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            wait(&file, PollFlags::OUT, idle)?;
            match file.write(rest) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        if last {
            return Ok(());
        }
        out.push(Wire::Ack(req));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Tunnel, Tunnel) {
        (
            Tunnel::new(true, Arc::new(|| {})),
            Tunnel::new(false, Arc::new(|| {})),
        )
    }

    /// İletileri iki uç arasında taşır; karşıya verilen yerel olayları döndürür.
    fn run(a: &mut Tunnel, b: &mut Tunnel, mut done: impl FnMut() -> bool) -> (Vec<Data>, usize) {
        let end = Instant::now() + Duration::from_secs(20);
        let (mut got, mut most) = (Vec::new(), 0);
        while !done() {
            assert!(Instant::now() < end, "aktarım bitmedi");
            let mut burst = 0;
            let mut to_b = Vec::new();
            while let Some(w) = a.pop() {
                burst += usize::from(matches!(w, Wire::Chunk { .. }));
                to_b.push(w);
            }
            most = most.max(burst);
            for w in to_b {
                got.extend(b.receive(w));
            }
            while let Some(w) = b.pop() {
                got.extend(a.receive(w));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        (got, most)
    }

    #[test]
    fn large_content_travels_in_bounded_chunks() {
        let (mut server, mut window) = pair();
        let content: Vec<u8> = (0..5_000_000u32).map(|i| (i % 251) as u8).collect();
        // Sunucu pencereden içerik ister.
        let (mut read, write) = io::pipe().unwrap();
        server.send(Data::Read(
            7,
            "image/png".into(),
            OwnedFd::from(write).into(),
        ));
        let req = server.pop().unwrap();
        let Some(Data::Read(7, _, Pipe(Some(source)))) = window.receive(req) else {
            panic!("istek bekleniyordu");
        };
        let bytes = content.clone();
        let feeder = std::thread::spawn(move || {
            File::from(source.try_clone().unwrap())
                .write_all(&bytes)
                .unwrap();
        });
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            read.read_to_end(&mut out).unwrap();
            out
        });
        let (_, most) = run(&mut window, &mut server, || reader.is_finished());
        feeder.join().unwrap();
        assert!(reader.join().unwrap() == content);
        assert!(most <= WINDOW, "{most} parça bir anda");
    }

    #[test]
    fn drop_content_and_abandoned_transfers_end() {
        let (mut server, mut window) = pair();
        let (read, mut write) = io::pipe().unwrap();
        write.write_all(b"file:///tmp/a\r\n").unwrap();
        drop(write);
        window.send(Data::Drop(OwnedFd::from(read).into()));
        let first = window.pop().unwrap();
        let Some(Data::Drop(Pipe(Some(target)))) = server.receive(first) else {
            panic!("bırakma bekleniyordu");
        };
        let reader = std::thread::spawn(move || {
            let mut out = String::new();
            File::from(target.try_clone().unwrap())
                .read_to_string(&mut out)
                .unwrap();
            out
        });
        run(&mut window, &mut server, || reader.is_finished());
        assert_eq!(reader.join().unwrap(), "file:///tmp/a\r\n");

        // Bağlantı gidince okuyan sonsuza dek beklemez.
        let (mut read, write) = io::pipe().unwrap();
        server.send(Data::Read(
            1,
            "text/plain".into(),
            OwnedFd::from(write).into(),
        ));
        drop(server);
        let mut out = Vec::new();
        read.read_to_end(&mut out).unwrap();
        assert!(out.is_empty());
    }

    fn wait_wire(t: &Tunnel, timeout: Duration, mut pred: impl FnMut(&Wire) -> bool) -> Wire {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if let Some(w) = t.pop() {
                if pred(&w) {
                    return w;
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        panic!("beklenen ileti gelmedi");
    }

    fn wait_done<T>(map: &HashMap<u64, Slot<T>>, timeout: Duration) {
        let end = Instant::now() + timeout;
        while map.values().any(|s| !s.is_done()) {
            assert!(Instant::now() < end, "işçiler zamanında bitmedi");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn ack_flood_stays_within_window_and_ctrl_precedes_chunks() {
        let mut window = Tunnel::with_idle(false, Arc::new(|| {}), Duration::from_millis(150));
        let Some(Data::Read(1, _, Pipe(Some(source)))) = window.receive(Wire::Read {
            req: 1,
            seq: 1,
            mime: "text/plain".into(),
        }) else {
            panic!("okuma isteği bekleniyordu");
        };
        for _ in 0..500 {
            window.receive(Wire::Ack(1));
        }
        assert!(window.sending.contains_key(&1));

        let payload = vec![7u8; WINDOW * 3 * CHUNK];
        let feeder = std::thread::spawn(move || {
            let _ = File::from(source.try_clone().unwrap()).write_all(&payload);
        });
        let end = Instant::now() + Duration::from_secs(2);
        let (mut chunks, mut aborted) = (0usize, false);
        while !aborted {
            assert!(Instant::now() < end, "gönderim zaman aşımına uğramadı");
            if let Some(w) = window.pop() {
                match w {
                    Wire::Chunk { .. } => chunks += 1,
                    Wire::Abort(1) => aborted = true,
                    _ => {}
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        feeder.join().unwrap();
        assert!(chunks > 0 && chunks <= WINDOW, "{chunks} parça gönderildi");

        // Parça kuyruğu sınırlıdır; doluyken kontrol iletileri önce çıkar.
        let t = Tunnel::with_idle(false, Arc::new(|| {}), Duration::from_millis(30));
        for _ in 0..CHUNK_QUEUE {
            t.outbox
                .push_chunk(
                    Wire::Chunk {
                        req: 1,
                        bytes: vec![0],
                        last: false,
                    },
                    Duration::from_millis(30),
                )
                .unwrap();
        }
        let err = t
            .outbox
            .push_chunk(
                Wire::Chunk {
                    req: 1,
                    bytes: Vec::new(),
                    last: true,
                },
                Duration::from_millis(30),
            )
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        t.outbox.push(Wire::Offer(9, vec!["text/plain".into()]));
        t.outbox.push(Wire::Abort(7));
        assert_eq!(t.pop(), Some(Wire::Offer(9, vec!["text/plain".into()])));
        assert_eq!(t.pop(), Some(Wire::Abort(7)));
        for _ in 0..CHUNK_QUEUE {
            assert!(matches!(t.pop(), Some(Wire::Chunk { .. })));
        }
        assert!(t.pop().is_none());
    }

    #[test]
    fn invalid_peer_ids_duplicates_and_transfer_limit() {
        let mut server = Tunnel::with_idle(true, Arc::new(|| {}), Duration::from_millis(500));
        for bad in [0, 1, 3] {
            let res = server.receive(Wire::Read {
                req: bad,
                seq: 1,
                mime: "text/plain".into(),
            });
            assert!(res.is_none());
            assert_eq!(server.pop(), Some(Wire::Abort(bad)));
            assert!(server.receive(Wire::Drop { req: bad }).is_none());
            assert_eq!(server.pop(), Some(Wire::Abort(bad)));
        }
        assert!(server.sending.is_empty());
        assert!(server.receiving.is_empty());

        // Çakışan req aktif alımı ve gönderimi ezmemeli.
        let Some(Data::Drop(Pipe(Some(drop_read)))) = server.receive(Wire::Drop { req: 4 }) else {
            panic!("bırakma bekleniyordu");
        };
        let drop_done = Arc::clone(&server.receiving[&4].done);
        assert!(server.receive(Wire::Drop { req: 4 }).is_none());
        assert!(server.pop().is_none());
        assert!(Arc::ptr_eq(&server.receiving[&4].done, &drop_done));
        server.receive(Wire::Abort(4));
        drop(drop_read);

        let mut pipes = Vec::new();
        let Some(Data::Read(2, _, Pipe(Some(first)))) = server.receive(Wire::Read {
            req: 2,
            seq: 2,
            mime: "text/plain".into(),
        }) else {
            panic!("okuma bekleniyordu");
        };
        pipes.push(first);
        let first_done = Arc::clone(&server.sending[&2].done);
        let dup = server.receive(Wire::Read {
            req: 2,
            seq: 99,
            mime: "text/plain".into(),
        });
        assert!(dup.is_none());
        assert!(server.pop().is_none());
        assert!(Arc::ptr_eq(&server.sending[&2].done, &first_done));

        for i in 2..=MAX_TRANSFERS {
            let req = (i as u64) * 2;
            let Some(Data::Read(_, _, Pipe(Some(fd)))) = server.receive(Wire::Read {
                req,
                seq: req,
                mime: "text/plain".into(),
            }) else {
                panic!("{req} okuması bekleniyordu");
            };
            pipes.push(fd);
        }
        assert_eq!(server.sending.len(), MAX_TRANSFERS);

        // Sınır doluyken ek Wire::Read ve Data::Drop reddedilir, aktif kayıt korunur.
        let extra = server.receive(Wire::Read {
            req: 100,
            seq: 100,
            mime: "text/plain".into(),
        });
        assert!(extra.is_none());
        assert_eq!(server.pop(), Some(Wire::Abort(100)));
        assert_eq!(server.sending.len(), MAX_TRANSFERS);
        assert!(!server.sending.contains_key(&100));
        assert!(Arc::ptr_eq(&server.sending[&2].done, &first_done));

        let (r, _w) = io::pipe().unwrap();
        server.send(Data::Drop(OwnedFd::from(r).into()));
        assert!(matches!(server.pop(), Some(Wire::Abort(_))));
        assert!(server.pop().is_none());
        assert_eq!(server.sending.len(), MAX_TRANSFERS);

        // Borular kapanınca bitmiş işçiler temizlenir ve yeni istek kabul edilir.
        pipes.clear();
        wait_done(&server.sending, Duration::from_secs(2));
        while server.pop().is_some() {}
        let data = server.receive(Wire::Read {
            req: 100,
            seq: 100,
            mime: "text/plain".into(),
        });
        assert!(matches!(data, Some(Data::Read(100, _, Pipe(Some(_))))));
        assert_eq!(server.sending.len(), 1);
        assert!(server.sending.contains_key(&100));
    }

    #[test]
    fn abort_does_not_bypass_sender_thread_limit() {
        let mut server = Tunnel::with_idle(true, Arc::new(|| {}), Duration::from_millis(500));
        let mut pipes = Vec::new();
        for i in 1..=MAX_TRANSFERS {
            let req = (i as u64) * 2;
            let Some(Data::Read(_, _, Pipe(Some(fd)))) = server.receive(Wire::Read {
                req,
                seq: req,
                mime: "text/plain".into(),
            }) else {
                panic!("{req} okuması bekleniyordu");
            };
            pipes.push(fd);
            server.receive(Wire::Abort(req));
        }
        assert!(server.sending.is_empty());
        assert_eq!(server.active_senders.load(Ordering::Acquire), MAX_TRANSFERS);

        // Borular hâlâ açıkken yeni Wire::Read reddedilir ve işçi sayısı artmaz.
        let extra = server.receive(Wire::Read {
            req: 100,
            seq: 100,
            mime: "text/plain".into(),
        });
        assert!(extra.is_none());
        assert_eq!(server.pop(), Some(Wire::Abort(100)));
        assert_eq!(server.active_senders.load(Ordering::Acquire), MAX_TRANSFERS);

        // Borular kapanınca işçiler sonlanır ve yeni istek kabul edilir.
        pipes.clear();
        let end = Instant::now() + Duration::from_secs(1);
        while server.active_senders.load(Ordering::Acquire) > 0 {
            assert!(Instant::now() < end, "gönderici işçiler zamanında bitmedi");
            std::thread::sleep(Duration::from_millis(1));
        }
        while server.pop().is_some() {}
        let data = server.receive(Wire::Read {
            req: 100,
            seq: 100,
            mime: "text/plain".into(),
        });
        assert!(matches!(data, Some(Data::Read(100, _, Pipe(Some(_))))));
        assert_eq!(server.active_senders.load(Ordering::Acquire), 1);
    }

    #[test]
    fn receiving_recovers_after_timeouts_and_broken_pipes() {
        let mut server = Tunnel::with_idle(true, Arc::new(|| {}), Duration::from_millis(50));
        for i in 0..(MAX_TRANSFERS + 2) {
            let (read, write) = io::pipe().unwrap();
            let timeout_case = i < (MAX_TRANSFERS + 2) / 2;
            if !timeout_case {
                drop(read);
            }
            server.send(Data::Read(
                i as u64,
                "text/plain".into(),
                OwnedFd::from(write).into(),
            ));
            let Some(Wire::Read { req, .. }) = server.pop() else {
                panic!("{i}. aktarım için okuma isteği bekleniyordu");
            };
            if !timeout_case {
                server.receive(Wire::Chunk {
                    req,
                    bytes: b"x".to_vec(),
                    last: false,
                });
            }
            let abort = wait_wire(
                &server,
                Duration::from_secs(1),
                |w| matches!(w, Wire::Abort(id) if *id == req),
            );
            assert_eq!(abort, Wire::Abort(req));
            wait_done(&server.receiving, Duration::from_secs(1));
        }

        // 11. normal aktarım başarıyla tamamlanır.
        let mut window = Tunnel::with_idle(false, Arc::new(|| {}), Duration::from_millis(500));
        let (mut read, write) = io::pipe().unwrap();
        server.send(Data::Read(
            99,
            "text/plain".into(),
            OwnedFd::from(write).into(),
        ));
        let req = server.pop().expect("11. okuma isteği bekleniyordu");
        let Some(Data::Read(99, _, Pipe(Some(source)))) = window.receive(req) else {
            panic!("istek bekleniyordu");
        };
        let feeder = std::thread::spawn(move || {
            File::from(source.try_clone().unwrap())
                .write_all(b"merhaba")
                .unwrap();
        });
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            read.read_to_end(&mut out).unwrap();
            out
        });
        run(&mut window, &mut server, || reader.is_finished());
        feeder.join().unwrap();
        assert_eq!(reader.join().unwrap(), b"merhaba");
    }
}
