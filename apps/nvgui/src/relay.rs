//! `--relay`: uzak pencerenin sunucu ucu. Oturuma pencere gibi bağlanır, kareleri fark
//! olarak standart çıktıya (ssh) yazar, girdiyi standart girdiden okur.

use std::collections::VecDeque;
use std::io::{self, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio;
use anyhow::{Context, Result, anyhow};
use nvgui_core::frame::PixelLayout;
use nvgui_core::geometry::Size;
use nvgui_ipc::present::{
    PRESENT_VERSION, PresentClient, ToPresenter, ToServer, decode_to_server, encode_to_presenter,
    is_write_timeout,
};
use nvgui_ipc::shm::ShmRegion;
use nvgui_ipc::stream::{
    FrameEncoder, Record, STREAM_VERSION, changed_rects, read_record, write_record,
};

/// 20 ms'lik parça sayısı.
const AUDIO_BACKLOG: usize = 10;

/// Çıkış kodları `connect.rs` içindeki kabuk betiğiyle ortaktır.
pub const EXIT_START_FAILED: u8 = 5;
pub const EXIT_VERSION: u8 = 9;
pub const EXIT_LOST: u8 = 20;

/// İkili akıştan önceki son satır.
pub const MARKER: &str = "nvgui-relay";

/// Uygulamaların çizim ritmi; ağ hızlı olsa da ekrandan hızlı çizilmez.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub fn version() -> String {
    format!("{STREAM_VERSION}.{PRESENT_VERSION}")
}

enum Event {
    Server(ToPresenter, Vec<ShmRegion>),
    ServerLost,
    Ack(u64),
    Audio(Vec<u8>),
}

struct InFlight {
    seq: u64,
    bytes: usize,
    sent: Instant,
    /// Gönderildiği andaki toplam onaylı bayt.
    delivered: u64,
}

/// Bağlantının taşıyabildiğinden çok kare yollanırsa tuş yanıtı kuyrukta bekler. Pencere,
/// ölçülen hız ve gidiş dönüş süresine göre ayarlanır.
struct Pacer {
    inflight: VecDeque<InFlight>,
    bytes: usize,
    delivered: u64,
    min_rtt: Duration,
    rates: VecDeque<f64>,
}

impl Pacer {
    const INITIAL: usize = 256 << 10;
    const MIN: usize = 64 << 10;
    const MAX: usize = 16 << 20;

    fn new() -> Self {
        Self {
            inflight: VecDeque::new(),
            bytes: 0,
            delivered: 0,
            min_rtt: Duration::MAX,
            rates: VecDeque::new(),
        }
    }

    fn window(&self) -> usize {
        if self.rates.len() < 4 {
            return Self::INITIAL;
        }
        let rate = self.rates.iter().copied().fold(0.0, f64::max);
        let secs = self.min_rtt.as_secs_f64() * 1.5 + 0.03;
        ((rate * secs) as usize).clamp(Self::MIN, Self::MAX)
    }

    fn ready(&self) -> bool {
        self.inflight.is_empty() || (self.bytes < self.window() && self.inflight.len() < 32)
    }

    fn sent(&mut self, seq: u64, bytes: usize, now: Instant) {
        self.bytes += bytes;
        self.inflight.push_back(InFlight {
            seq,
            bytes,
            sent: now,
            delivered: self.delivered,
        });
    }

    fn acked(&mut self, seq: u64, now: Instant) {
        while let Some(f) = self.inflight.pop_front_if(|f| f.seq <= seq) {
            self.bytes -= f.bytes;
            self.delivered += f.bytes as u64;
            let rtt = now.duration_since(f.sent);
            self.min_rtt = self.min_rtt.min(rtt);
            self.rates
                .push_back((self.delivered - f.delivered) as f64 / rtt.as_secs_f64().max(0.001));
            if self.rates.len() > 32 {
                self.rates.pop_front();
            }
        }
    }
}

/// `audio`: sesi aktarılacak oturumun adı.
pub fn run(present: &Path, audio: Option<&String>) -> Result<ExitCode> {
    let client = PresentClient::connect(present).context("oturuma bağlanılamadı")?;
    let mut out = io::stdout().lock();
    writeln!(out, "{MARKER}")?;
    out.flush()?;
    // İşaretten sonra betik başka yol denememeli; her hata tek koda iner.
    Ok(stream(client, out, audio).unwrap_or_else(|err| {
        eprintln!("nvgui: pencere akışı kesildi: {err:#}");
        ExitCode::from(EXIT_LOST)
    }))
}

fn stream(client: PresentClient, out: impl Write, audio: Option<&String>) -> Result<ExitCode> {
    let (tx, rx) = mpsc::channel();
    let backlog = Arc::new(AtomicUsize::new(0));
    if let Some(name) = audio {
        let (tx, backlog) = (tx.clone(), Arc::clone(&backlog));
        audio::capture(name.clone(), move |pcm| {
            // Hat tıkalıysa ses birikip gecikeceğine atlanır.
            if backlog.load(Ordering::Relaxed) < AUDIO_BACKLOG {
                backlog.fetch_add(1, Ordering::Relaxed);
                return tx.send(Event::Audio(pcm)).is_ok();
            }
            true
        });
    }
    let reader = client.try_clone()?;
    let server_tx = tx.clone();
    std::thread::Builder::new()
        .name("nvgui-relay-rx".into())
        .spawn(move || {
            loop {
                let (event, last) = match reader.recv() {
                    Ok((msg, regions)) => {
                        let last = matches!(msg, ToPresenter::Closed | ToPresenter::Refused { .. });
                        (Event::Server(msg, regions), last)
                    }
                    Err(_) => (Event::ServerLost, true),
                };
                if server_tx.send(event).is_err() || last {
                    return;
                }
            }
        })?;
    // Girdi ve kare onayları aynı sokete iki thread'den yazılır.
    let writer = Arc::new(Mutex::new(client));
    let input_writer = Arc::clone(&writer);
    std::thread::Builder::new()
        .name("nvgui-relay-stdin".into())
        .spawn(move || {
            let mut input = BufReader::new(io::stdin().lock());
            let mut timed_out = false;
            while let Ok(record) = read_record(&mut input) {
                match record {
                    Record::Ack(seq) => {
                        let _ = tx.send(Event::Ack(seq));
                    }
                    Record::Message(bytes) => match decode_to_server(&bytes) {
                        Ok(msg) => {
                            if send_input(&input_writer, &msg) {
                                timed_out = true;
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                    Record::Frame(_) | Record::Audio(_) => break,
                }
            }
            if timed_out {
                std::process::exit(i32::from(EXIT_LOST));
            }
            // Bağlantı gitti. Ana thread dolu bir boruya yazmada takılı olabilir.
            if let Ok(client) = input_writer.try_lock() {
                let _ = client.send(&ToServer::Detach);
            }
            std::process::exit(0);
        })?;

    let mut relay = Relay {
        writer: &writer,
        out,
        encoder: FrameEncoder::new()?,
        pacer: Pacer::new(),
        buffers: None,
        pixels: Vec::new(),
        sent: Vec::new(),
        seq: 0,
        unsent: false,
        done_at: None,
        last_done: None,
    };
    loop {
        let event = match relay.done_at {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(ev) => Some(ev),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(ev) => Some(ev),
                Err(_) => break,
            },
        };
        match event {
            Some(Event::Server(msg, regions)) => {
                let last = matches!(msg, ToPresenter::Closed | ToPresenter::Refused { .. });
                relay.server_message(msg, regions)?;
                if last {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            Some(Event::ServerLost) => break,
            Some(Event::Audio(pcm)) => {
                backlog.fetch_sub(1, Ordering::Relaxed);
                write_record(&mut relay.out, &Record::Audio(pcm))?;
            }
            Some(Event::Ack(seq)) => relay.pacer.acked(seq, Instant::now()),
            None => {}
        }
        relay.advance()?;
    }
    Ok(ExitCode::from(EXIT_LOST))
}

fn send(client: &Mutex<PresentClient>, msg: &ToServer) -> Result<()> {
    client
        .lock()
        .map_err(|_| anyhow!("yazıcı kilidi bozuk"))?
        .send(msg)?;
    Ok(())
}

/// `true`: sunucu yanıt vermiyor (zaman aşımı veya bozuk kilit); akış kesilmeli.
fn send_input(client: &Mutex<PresentClient>, msg: &ToServer) -> bool {
    let Ok(guard) = client.lock() else {
        return true;
    };
    guard.send(msg).is_err_and(|err| is_write_timeout(&err))
}

struct Relay<'a, W: Write> {
    writer: &'a Mutex<PresentClient>,
    out: W,
    encoder: FrameEncoder,
    pacer: Pacer,
    buffers: Option<(PixelLayout, Vec<ShmRegion>)>,
    /// Oturumun son karesi ve istemcide bulunan kare.
    pixels: Vec<u8>,
    sent: Vec<u8>,
    seq: u64,
    unsent: bool,
    done_at: Option<Instant>,
    last_done: Option<Instant>,
}

impl<W: Write> Relay<'_, W> {
    fn server_message(&mut self, msg: ToPresenter, regions: Vec<ShmRegion>) -> Result<()> {
        match msg {
            ToPresenter::Buffers { layout, .. } => {
                self.buffers = Some((layout, regions));
                // Eski düzene ait bekleyen pikseller yeni boyutla kodlanmasın.
                self.unsent = false;
                // Aynı bayt uzunluklu boyut değişiminde eski satır düzeniyle fark alınmasın.
                self.sent.clear();
            }
            ToPresenter::Frame { lease, .. } => {
                let (_, regions) = self.buffers.as_ref().context("tampon bildirilmedi")?;
                let region = regions
                    .get(lease.slot as usize)
                    .context("geçersiz tampon numarası")?;
                self.pixels.resize(region.len(), 0);
                region.copy_to(&mut self.pixels)?;
                send(self.writer, &ToServer::Release(lease))?;
                self.unsent = true;
            }
            other => write_record(
                &mut self.out,
                &Record::Message(encode_to_presenter(&other)?),
            )?,
        }
        Ok(())
    }

    /// Yer varsa kareyi yollar; oturum sonraki kareyi ancak `FrameDone` ile çizer, böylece
    /// yavaş bağlantıda ara kareler hiç üretilmez.
    fn advance(&mut self) -> Result<()> {
        if self.unsent && self.pacer.ready() {
            self.unsent = false;
            self.send_frame()?;
            let now = Instant::now();
            self.done_at = Some(
                self.last_done
                    .map_or(now, |t| (t + FRAME_INTERVAL).max(now)),
            );
        }
        if self.done_at.is_some_and(|at| at <= Instant::now()) {
            self.done_at = None;
            self.last_done = Some(Instant::now());
            send(self.writer, &ToServer::FrameDone)?;
        }
        Ok(())
    }

    fn send_frame(&mut self) -> Result<()> {
        let Some((layout, _)) = &self.buffers else {
            return Ok(());
        };
        let size = Size {
            width: layout.width,
            height: layout.height,
        };
        let rects = changed_rects(&self.sent, &self.pixels, size);
        if rects.is_empty() {
            return Ok(());
        }
        self.seq += 1;
        let packet = self.encoder.encode(self.seq, size, &self.pixels, rects)?;
        self.pacer
            .sent(self.seq, packet.data.len() + 64, Instant::now());
        write_record(&mut self.out, &Record::Frame(packet))?;
        std::mem::swap(&mut self.sent, &mut self.pixels);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacer_follows_the_link() {
        let t0 = Instant::now();
        let mut p = Pacer::new();
        let ms = Duration::from_millis;
        // 40 ms gidiş dönüş, küçük kareler: hiç bekletmez.
        for i in 0..20u64 {
            assert!(p.ready());
            p.sent(i, 2000, t0 + ms(i * 16));
            if i >= 3 {
                p.acked(i - 3, t0 + ms(i * 16));
            }
        }
        // Yavaş hat (100 KB/sn) dev karelerde en az birini yolda tutar, fazlasını bekletir.
        let mut p = Pacer::new();
        for i in 0..6u64 {
            p.sent(i, 100_000, t0 + ms(i * 1000));
            p.acked(i, t0 + ms((i + 1) * 1000));
        }
        assert!(p.ready());
        p.sent(6, 1_000_000, t0 + ms(6000));
        assert!(!p.ready());
        p.acked(6, t0 + ms(16_000));
        assert!(p.ready());
    }

    #[test]
    fn buffers_change_drops_stale_unsent_frame() {
        use nvgui_core::frame::{AlphaMode, PixelFormat};
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("nvgui-relay-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let writer = Mutex::new(PresentClient::connect(&path).unwrap());
        let (server_stream, _) = listener.accept().unwrap();

        let old_layout = PixelLayout {
            width: 1,
            height: 1,
            stride: 4,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        };
        let new_layout = PixelLayout {
            width: 4,
            height: 4,
            stride: 16,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        };
        let old_region = ShmRegion::create_writable(c"nvgui-test", 4).unwrap();
        let new_region = ShmRegion::create_writable(c"nvgui-test", 64).unwrap();
        let mut relay = Relay {
            writer: &writer,
            out: Vec::<u8>::new(),
            encoder: FrameEncoder::new().unwrap(),
            pacer: Pacer::new(),
            buffers: Some((old_layout, vec![old_region])),
            pixels: vec![9; 4],
            sent: Vec::new(),
            seq: 0,
            unsent: true,
            done_at: None,
            last_done: None,
        };

        relay
            .server_message(
                ToPresenter::Buffers {
                    layout: new_layout,
                    slots: 1,
                },
                vec![new_region],
            )
            .unwrap();
        assert!(!relay.unsent);
        relay.advance().unwrap();
        assert!(relay.out.is_empty());
        assert!(relay.done_at.is_none());

        drop(relay);
        drop(writer);
        drop(server_stream);
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn buffers_change_clears_sent_for_same_byte_len_resize() {
        use nvgui_core::frame::{AlphaMode, PixelFormat};
        use nvgui_ipc::present::OutputLease;
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("nvgui-relay-sent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let writer = Mutex::new(PresentClient::connect(&path).unwrap());
        let (server_stream, _) = listener.accept().unwrap();

        let old_layout = PixelLayout {
            width: 4,
            height: 2,
            stride: 16,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        };
        let new_layout = PixelLayout {
            width: 2,
            height: 4,
            stride: 8,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        };
        let old_region = ShmRegion::create_writable(c"nvgui-test", 32).unwrap();
        let mut new_region = ShmRegion::create_writable(c"nvgui-test", 32).unwrap();
        let pixels = vec![7u8; 32];
        new_region.as_mut_slice().unwrap().copy_from_slice(&pixels);
        let mut relay = Relay {
            writer: &writer,
            out: Vec::<u8>::new(),
            encoder: FrameEncoder::new().unwrap(),
            pacer: Pacer::new(),
            buffers: Some((old_layout, vec![old_region])),
            pixels: Vec::new(),
            sent: pixels.clone(),
            seq: 0,
            unsent: false,
            done_at: None,
            last_done: None,
        };

        relay
            .server_message(
                ToPresenter::Buffers {
                    layout: new_layout,
                    slots: 1,
                },
                vec![new_region],
            )
            .unwrap();
        assert!(relay.sent.is_empty());

        let new_size = Size {
            width: new_layout.width,
            height: new_layout.height,
        };
        let rects = changed_rects(&relay.sent, &pixels, new_size);
        assert_eq!(rects.len(), 1);
        assert_eq!(
            (rects[0].x, rects[0].y, rects[0].width, rects[0].height),
            (0, 0, 2, 4)
        );

        let lease = OutputLease {
            connection: 1,
            slot: 0,
            seq: 1,
        };
        let frame = ToPresenter::Frame {
            lease,
            damage: Vec::new(),
        };
        relay.server_message(frame, Vec::new()).unwrap();
        relay.advance().unwrap();
        assert_eq!(relay.seq, 1);
        assert!(!relay.out.is_empty());
        let mut bytes = relay.out.as_slice();
        assert!(matches!(read_record(&mut bytes).unwrap(), Record::Frame(_)));
        assert_eq!(relay.sent, pixels);

        drop(relay);
        drop(writer);
        drop(server_stream);
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
