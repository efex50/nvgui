//! Pano ve bırakma içeriğinin `present` bağlantısından geçişi. İki uç arasında ssh
//! olabildiği için FD taşınmaz: boru bir uçta okunur, parçalar karşıda boruya yazılır.
//! Onaylanmamış parça sayısı sınırlıdır; büyük içerik tuş ve karelerin önünde yığılmaz.

use nvgui_core::clipboard::{Data, LIMIT, Pipe};
use nvgui_core::geometry::Point;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::Duration;

pub const CHUNK: usize = 32 << 10;
/// Aynı anda yolda olabilecek onaysız parça.
pub const WINDOW: usize = 8;
/// İlerleme olmadan beklenen en uzun süre.
const IDLE: Duration = Duration::from_secs(5);
const MAX_TRANSFERS: usize = 8;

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

#[derive(Clone)]
struct Outbox {
    tx: Sender<Wire>,
    wake: Wake,
}

impl Outbox {
    fn push(&self, wire: Wire) {
        if self.tx.send(wire).is_ok() {
            (self.wake)();
        }
    }
}

/// Bir bağlantının aktarım durumu. Düşünce süren aktarımlar sonlanır.
pub struct Tunnel {
    outbox: Outbox,
    queued: Receiver<Wire>,
    /// Borudan okuyup parça yollayanlar; onay bekler.
    sending: HashMap<u64, Sender<()>>,
    /// Gelen parçaları boruya yazanlar.
    receiving: HashMap<u64, SyncSender<(Vec<u8>, bool)>>,
    next: u64,
}

impl Tunnel {
    /// İki ucun numaraları çakışmasın diye sunucu tek, pencere çift sayı kullanır.
    pub fn new(server: bool, wake: Wake) -> Self {
        let (tx, queued) = channel();
        Self {
            outbox: Outbox { tx, wake },
            queued,
            sending: HashMap::new(),
            receiving: HashMap::new(),
            next: u64::from(server),
        }
    }

    /// Kabloya yazılacak sıradaki ileti.
    pub fn pop(&self) -> Option<Wire> {
        self.queued.try_recv().ok()
    }

    fn id(&mut self) -> u64 {
        self.next += 2;
        self.next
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
                self.outbox.push(Wire::Drop { req });
                self.start_sending(req, fd);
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
                let (read, write) = self.pipe(req)?;
                self.start_sending(req, Arc::new(read));
                return Some(Data::Read(seq, mime, write.into()));
            }
            Wire::Drop { req } => {
                let (read, write) = self.pipe(req)?;
                if self.start_receiving(req, Arc::new(write)) {
                    return Some(Data::Drop(read.into()));
                }
            }
            Wire::Chunk { req, bytes, last } => {
                let full = self
                    .receiving
                    .get(&req)
                    .is_some_and(|tx| tx.try_send((bytes, last)).is_err());
                if full {
                    // Yazıcı bitti ya da karşı uç onay beklemeden yolluyor.
                    self.receiving.remove(&req);
                    self.outbox.push(Wire::Abort(req));
                } else if last {
                    self.receiving.remove(&req);
                }
            }
            Wire::Ack(req) => {
                if self
                    .sending
                    .get(&req)
                    .is_some_and(|tx| tx.send(()).is_err())
                {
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
        if self.receiving.len() >= MAX_TRANSFERS {
            // Bitmiş yazıcıların girdisi son parçayla silinir; dolmuşsa hepsi takılıdır.
            tracing::warn!("aktarım sınırı aşıldı");
            self.outbox.push(Wire::Abort(req));
            return false;
        }
        let (tx, rx) = sync_channel(WINDOW + 1);
        let outbox = self.outbox.clone();
        let ok = spawn(move || {
            if let Err(e) = write_chunks(&fd, &rx, req, &outbox) {
                tracing::warn!(%e, "pano aktarımı kesildi");
                outbox.push(Wire::Abort(req));
            }
        });
        if ok {
            self.receiving.insert(req, tx);
        }
        ok
    }

    fn start_sending(&mut self, req: u64, fd: Arc<OwnedFd>) {
        // Son onay yazıcı bittikten sonra gelmeyebilir; eski girdiler burada ayıklanır.
        while self.sending.len() >= MAX_TRANSFERS {
            let Some(&oldest) = self.sending.keys().min_by_key(|k| **k >> 1) else {
                break;
            };
            self.sending.remove(&oldest);
        }
        let (tx, rx) = channel();
        let outbox = self.outbox.clone();
        if spawn(move || {
            if let Err(e) = read_chunks(&fd, &rx, req, &outbox) {
                tracing::warn!(%e, "pano aktarımı kesildi");
                outbox.push(Wire::Abort(req));
            }
        }) {
            self.sending.insert(req, tx);
        } else {
            self.outbox.push(Wire::Abort(req));
        }
    }
}

fn spawn(f: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name("nvgui-tunel".into())
        .spawn(f)
        .map_err(|e| tracing::warn!(%e, "pano işçisi başlatılamadı"))
        .is_ok()
}

fn wait(fd: &impl AsFd, flag: PollFlags) -> io::Result<()> {
    let ts = Timespec {
        tv_sec: IDLE.as_secs() as _,
        tv_nsec: 0,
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
fn read_chunks(fd: &Arc<OwnedFd>, acks: &Receiver<()>, req: u64, out: &Outbox) -> io::Result<()> {
    let mut file = open(fd)?;
    let mut buf = vec![0; CHUNK];
    let (mut credit, mut total) = (WINDOW, 0usize);
    loop {
        wait(&file, PollFlags::IN)?;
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
            credit += 1;
        }
        if credit == 0 {
            acks.recv_timeout(IDLE)
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?;
            credit += 1;
        }
        credit -= 1;
        out.push(Wire::Chunk {
            req,
            bytes: buf[..n].to_vec(),
            last: n == 0,
        });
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
) -> io::Result<()> {
    let mut file = open(fd)?;
    let mut total = 0usize;
    // Kanal kapanırsa aktarım bırakılmıştır.
    while let Ok((bytes, last)) = chunks.recv_timeout(IDLE) {
        total += bytes.len();
        if total > LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            wait(&file, PollFlags::OUT)?;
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
}
