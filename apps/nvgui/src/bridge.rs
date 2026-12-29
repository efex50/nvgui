//! Uzak pencerenin bu bilgisayardaki ucu. `nvgui-present` yerel bir sokete bağlanır; köprü
//! iletileri ssh'e, gelen kare farklarını pencerenin belleğine taşır. Pencere bağlantıdan
//! bağımsızdır: hemen açılır, kopmada kapanmaz.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_core::input::PlatformEvent;
use nvgui_ipc::present::{
    OutputLease, PRESENT_VERSION, PresentEvent, PresentServer, PresenterConn, ToPresenter,
    ToServer, decode_to_presenter, encode_to_server,
};
use nvgui_ipc::shm::ShmRegion;
use nvgui_ipc::stream::{
    FrameDecoder, FramePacket, Record, output_layout, read_record, write_record,
};
use nvgui_ipc::transfer::Wire;

use crate::audio::Player;
use crate::launch::sibling;
use crate::relay::MARKER;

const SLOTS: u32 = 2;
const MAX_DAMAGE_RECTS: usize = 4096;
const MAX_REMOTE_BYTES: usize = 128 << 20;
const MAX_SCRIPT_LINES: usize = 512;
const MAX_QUEUED_RECORDS: usize = 16;
const MAX_QUEUED_BYTES: usize = 64 << 20;

#[derive(Default)]
struct BudgetState {
    count: usize,
    bytes: usize,
    closed: bool,
}

struct RecordBudget {
    state: Mutex<BudgetState>,
    ready: Condvar,
}

struct BudgetPermit {
    budget: Arc<RecordBudget>,
    bytes: usize,
}

impl RecordBudget {
    fn new() -> Self {
        Self {
            state: Mutex::new(BudgetState::default()),
            ready: Condvar::new(),
        }
    }

    /// Kuyruk boşsa sınırı aşan tek kayıt kabul edilir; aksi halde yer açılana dek bekler.
    fn acquire(self: &Arc<Self>, bytes: usize) -> Option<BudgetPermit> {
        let Ok(mut state) = self.state.lock() else {
            return None;
        };
        while !state.closed
            && state.count > 0
            && (state.count >= MAX_QUEUED_RECORDS
                || state.bytes.saturating_add(bytes) > MAX_QUEUED_BYTES)
        {
            let Ok(next) = self.ready.wait(state) else {
                return None;
            };
            state = next;
        }
        if state.closed {
            return None;
        }
        state.count += 1;
        state.bytes = state.bytes.saturating_add(bytes);
        Some(BudgetPermit {
            budget: Arc::clone(self),
            bytes,
        })
    }

    fn release(&self, bytes: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.count = state.count.saturating_sub(1);
            state.bytes = state.bytes.saturating_sub(bytes);
            self.ready.notify_all();
        }
    }

    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.ready.notify_all();
        }
    }
}

impl Drop for BudgetPermit {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
    }
}

struct CloseBudget(Arc<RecordBudget>);

impl Drop for CloseBudget {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn record_bytes(record: &Record) -> usize {
    match record {
        Record::Message(b) | Record::Audio(b) => b.len(),
        Record::Frame(f) => f
            .data
            .len()
            .saturating_add(f.rects.len().saturating_mul(16)),
        Record::Ack(_) => 8,
    }
}

enum Event {
    Present(PresentEvent),
    WindowExit(u64),
    /// Akıştan önceki metin satırı; numara hangi bağlantıya ait olduğunu söyler.
    Line(u64, String),
    Record(u64, Record, BudgetPermit),
    Eof(u64),
    ProtocolError(u64, String),
}

/// Bir bağlantı denemesinin sonucu.
pub enum Outcome {
    /// Pencere kapandı ya da oturum bitti.
    Finished(bool),
    /// Akış başlamadan betik bitti; satırlar sonucu anlatır.
    Script(Vec<String>, ExitStatus),
    /// Akış başladıktan sonra koptu.
    Lost(ExitStatus),
    /// Sunucudan `timeout` içinde hiç ses çıkmadı.
    Silent,
}

/// Uzakta masaüstü panosu varsayılan kapalıdır ve sunucuya güvenilmez: izin yoksa pano
/// iletileri iki yönde de burada düşer. Bırakılan dosyanın yolu izinle de sunucuya gitmez.
struct Gate {
    share: bool,
    /// Bırakma aktarımları; parçaları sunucuya verilmez.
    dropped: HashSet<u64>,
}

/// (karşıya giden, gönderene dönen yanıt)
type Verdict = (Option<Wire>, Option<Wire>);

impl Gate {
    fn new(share: bool) -> Self {
        Self {
            share,
            dropped: HashSet::new(),
        }
    }

    fn up(&mut self, wire: Wire) -> Verdict {
        match wire {
            Wire::Drag(id, _) => (None, Some(Wire::Accept(id, true))),
            Wire::Drop { req } => {
                self.dropped.insert(req);
                (Some(Wire::RemoteDrop), Some(Wire::Abort(req)))
            }
            Wire::Leave | Wire::RemoteDrop | Wire::Accept(..) => (None, None),
            Wire::Chunk { req, .. } if self.dropped.contains(&req) => (None, None),
            other if self.share => (Some(other), None),
            Wire::Read { req, .. } => (None, Some(Wire::Abort(req))),
            _ => (None, None),
        }
    }

    fn down(&mut self, wire: Wire) -> Verdict {
        match wire {
            Wire::Offer(..)
            | Wire::Read { .. }
            | Wire::Chunk { .. }
            | Wire::Ack(_)
            | Wire::Abort(_)
                if self.share =>
            {
                (Some(wire), None)
            }
            Wire::Read { req, .. } => (None, Some(Wire::Abort(req))),
            _ => (None, None),
        }
    }
}

struct Slot {
    region: ShmRegion,
    lease_seq: Option<u64>,
}

struct Window {
    id: u64,
    conn: PresenterConn,
    size: Size,
    scale: f64,
    keymap: Option<String>,
    group: Option<u32>,
    focused: bool,
    slots: Vec<Slot>,
    slots_size: Size,
    next_seq: u64,
}

pub struct Bridge {
    rx: Receiver<Event>,
    tx: Sender<Event>,
    socket: PathBuf,
    /// Düşünce soket kapanır.
    _server: PresentServer,
    window_child: Option<Child>,
    window_gen: u64,
    closing: bool,
    pending: Option<(u64, PresenterConn)>,
    window: Option<Window>,
    remote: Option<ChildStdin>,
    generation: u64,
    title: String,
    pixels: Vec<u8>,
    size: Size,
    /// Pencereye henüz verilmemiş alanlar.
    damage: Vec<PixelRect>,
    exit: Option<bool>,
    gate: Gate,
    /// Pencerenin son pano bildirimi; yeniden bağlanınca tekrarlanır.
    offer: Option<Wire>,
    /// Akış yeniden başlayınca bir kez yazılır.
    pub on_reconnect: Option<String>,
    pub audio_allowed: bool,
    player: Option<Player>,
}

impl Bridge {
    pub fn new(socket: PathBuf, share_clipboard: bool) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let sink = tx.clone();
        let server = PresentServer::bind(
            &socket,
            Arc::new(move |ev| {
                let _ = sink.send(Event::Present(ev));
            }),
        )
        .context("pencere soketi açılamadı")?;
        Ok(Self {
            rx,
            tx,
            socket,
            _server: server,
            window_child: None,
            window_gen: 0,
            closing: false,
            pending: None,
            window: None,
            remote: None,
            generation: 0,
            title: "nvgui".to_owned(),
            pixels: Vec::new(),
            size: Size {
                width: 0,
                height: 0,
            },
            damage: Vec::new(),
            exit: None,
            gate: Gate::new(share_clipboard),
            offer: None,
            on_reconnect: None,
            audio_allowed: false,
            player: None,
        })
    }

    pub fn open_window(&mut self) -> Result<()> {
        if self.window_child.is_some() || self.exit.is_some() {
            return Ok(());
        }
        let mut child = sibling("nvgui-present")
            .args(self.gate.share.then_some("--clipboard"))
            .arg(&self.socket)
            .stdout(Stdio::piped())
            .spawn()
            .context("nvgui penceresi açılamadı")?;
        self.window_gen += 1;
        let wgen = self.window_gen;
        let stdout = child.stdout.take();
        self.window_child = Some(child);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            if let Some(mut out) = stdout {
                let _ = std::io::copy(&mut out, &mut std::io::sink());
            }
            let _ = tx.send(Event::WindowExit(wgen));
        });
        Ok(())
    }

    /// Pencereyi kapatır ve sürecin bitmesini bekler.
    pub fn close_window(&mut self) {
        self.close_window_within(Duration::from_secs(2));
    }

    fn close_window_within(&mut self, timeout: Duration) {
        if self.window_child.is_none() && self.window.is_none() && self.pending.is_none() {
            self.exit = None;
            return;
        }
        self.closing = true;
        if let Some(w) = &self.window {
            let _ = w.conn.send(&ToPresenter::Closed, &[]);
        }
        if let Some((_, conn)) = &self.pending {
            let _ = conn.send(&ToPresenter::Closed, &[]);
        }
        let deadline = Instant::now() + timeout;
        while self.exit.is_none() && Instant::now() < deadline {
            self.wait(Some(deadline));
        }
        if self.exit.is_none()
            && let Some(mut child) = self.window_child.take()
            && child.try_wait().ok().flatten().is_none()
        {
            stop(&mut child);
        }
        self.window = None;
        self.pending = None;
        self.window_child = None;
        self.exit = None;
        self.closing = false;
    }

    /// Bekleme sırasında pencere yaşar. `false`: pencere kapandı.
    pub fn idle(&mut self, time: Duration) -> bool {
        let deadline = Instant::now() + time;
        while self.exit.is_none() && Instant::now() < deadline {
            self.wait(Some(deadline));
        }
        self.exit.is_none()
    }

    pub fn set_status(&mut self, status: &str) {
        if let Some(w) = &self.window {
            let text = format!("{} — {status}", self.title);
            let _ = w.conn.send(&ToPresenter::Title(text), &[]);
        }
    }

    /// `command`: ssh. `silence`: ilk satır için süre; paylaşılan ölü bağlantı böyle anlaşılır.
    pub fn connect(&mut self, command: &mut Command, silence: Option<Duration>) -> Result<Outcome> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("ssh çalıştırılamadı")?;
        self.generation += 1;
        let generation = self.generation;
        let stdout = child.stdout.take().context("ssh çıktısı alınamadı")?;
        let mut stdin = child.stdin.take();
        let tx = self.tx.clone();
        let budget = Arc::new(RecordBudget::new());
        let _close_budget = CloseBudget(Arc::clone(&budget));
        let audio_allowed = self.audio_allowed;
        std::thread::spawn(move || read_remote(stdout, generation, audio_allowed, &budget, &tx));

        let mut lines = Vec::new();
        let mut decoder = FrameDecoder::new()?;
        let mut deadline = silence.map(|s| Instant::now() + s);
        let result = loop {
            if let Some(ok) = self.exit {
                break Outcome::Finished(ok);
            }
            match self.wait(deadline) {
                Some(Event::Line(g, line)) if g == generation => {
                    deadline = None;
                    if line == MARKER {
                        self.remote = stdin.take();
                        self.open_window()?;
                        self.attach_remote();
                        if let Some(text) = self.on_reconnect.take() {
                            eprintln!("{text}");
                        }
                    } else if line == "nvgui-window" {
                        self.open_window()?;
                    } else {
                        lines.push(line);
                    }
                }
                Some(Event::Record(g, record, _permit)) if g == generation => {
                    if let Err(err) = self.remote_record(record, &mut decoder) {
                        stop(&mut child);
                        self.remote = None;
                        return Err(err);
                    }
                }
                Some(Event::Eof(g)) if g == generation => {
                    let started = self.remote.take().is_some();
                    let status = child.wait()?;
                    if let Some(ok) = self.exit {
                        break Outcome::Finished(ok);
                    }
                    return Ok(if started {
                        Outcome::Lost(status)
                    } else {
                        Outcome::Script(lines, status)
                    });
                }
                Some(Event::ProtocolError(g, msg)) if g == generation => {
                    stop(&mut child);
                    self.remote = None;
                    return Err(anyhow!(msg));
                }
                None if deadline.is_some_and(|d| Instant::now() >= d) => {
                    stop(&mut child);
                    return Ok(Outcome::Silent);
                }
                _ => {}
            }
        };
        // Boru kapanınca sunucudaki uç kendisi ayrılır; ssh'e kısa süre tanınır.
        self.remote = None;
        drop(stdin);
        let deadline = Instant::now() + Duration::from_millis(500);
        while child.try_wait()?.is_none() {
            if Instant::now() > deadline {
                stop(&mut child);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(result)
    }

    /// Pencere olaylarını işler; ssh'e ait olayı çağırana verir.
    fn wait(&mut self, deadline: Option<Instant>) -> Option<Event> {
        let event = match deadline {
            Some(at) => match self
                .rx
                .recv_timeout(at.saturating_duration_since(Instant::now()))
            {
                Ok(ev) => ev,
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
            },
            None => self.rx.recv().ok()?,
        };
        match event {
            Event::Present(PresentEvent::Connected(id, conn)) => {
                if self.closing {
                    let _ = conn.send(&ToPresenter::Closed, &[]);
                } else {
                    self.pending = Some((id, conn));
                }
            }
            Event::Present(PresentEvent::Message(id, msg)) => self.window_message(id, msg),
            Event::Present(PresentEvent::Disconnected(id)) => {
                self.pending.take_if(|(pid, _)| *pid == id);
                if self.window.as_ref().is_some_and(|w| w.id == id) {
                    self.window = None;
                }
            }
            Event::WindowExit(wgen) => {
                if wgen == self.window_gen {
                    let status = self.window_child.take().and_then(|mut c| c.wait().ok());
                    self.exit = Some(status.is_some_and(|s| s.success()));
                }
            }
            remote => return Some(remote),
        }
        None
    }

    fn window_message(&mut self, id: u64, msg: ToServer) {
        if let ToServer::Attach { size, scale, .. } = msg {
            let Some((_, conn)) = self.pending.take_if(|(pid, _)| *pid == id) else {
                return;
            };
            if self.closing {
                let _ = conn.send(&ToPresenter::Closed, &[]);
                return;
            }
            let _ = conn.send(
                &ToPresenter::Attached {
                    version: PRESENT_VERSION,
                    connection: id,
                },
                &[],
            );
            self.window = Some(Window {
                id,
                conn,
                size,
                scale,
                keymap: None,
                group: None,
                focused: false,
                slots: Vec::new(),
                slots_size: Size {
                    width: 0,
                    height: 0,
                },
                next_seq: 1,
            });
            if self.remote.is_some() {
                self.attach_remote();
            } else {
                self.set_status("bağlanıyor…");
            }
            return;
        }
        let Some(w) = self.window.as_mut().filter(|w| w.id == id) else {
            return;
        };
        // Yeniden bağlanınca sunucuya baştan söylenecekler saklanır.
        match &msg {
            ToServer::Data(wire) => {
                let (forward, reply) = self.gate.up(wire.clone());
                if let Some(reply) = reply {
                    let _ = w.conn.send(&ToPresenter::Data(reply), &[]);
                }
                if let Some(wire) = forward {
                    if matches!(wire, Wire::Offer(..)) {
                        self.offer = Some(wire.clone());
                    }
                    self.send_remote(&ToServer::Data(wire));
                }
                return;
            }
            ToServer::Release(lease) => {
                if let Some(slot) = w.slots.get_mut(lease.slot as usize)
                    && slot.lease_seq == Some(lease.seq)
                {
                    slot.lease_seq = None;
                }
                self.present();
                return;
            }
            ToServer::FrameDone => return,
            ToServer::Input(PlatformEvent::Resize { size, scale }) => {
                w.size = *size;
                w.scale = *scale;
            }
            ToServer::Input(PlatformEvent::Focus(on)) => w.focused = *on,
            ToServer::Keymap(text) => w.keymap = Some(text.clone()),
            ToServer::LayoutGroup(group) => w.group = Some(*group),
            _ => {}
        }
        self.send_remote(&msg);
    }

    /// Pencere ile sunucudan hangisi sonra gelirse oturuma o anda bağlanılır.
    fn attach_remote(&mut self) {
        let Some(w) = &self.window else {
            return;
        };
        let mut msgs = vec![ToServer::Attach {
            version: PRESENT_VERSION,
            size: w.size,
            scale: w.scale,
        }];
        msgs.extend(w.keymap.clone().map(ToServer::Keymap));
        msgs.extend(w.group.map(ToServer::LayoutGroup));
        msgs.extend(self.offer.clone().map(ToServer::Data));
        if w.focused {
            msgs.push(ToServer::Input(PlatformEvent::Focus(true)));
        }
        for msg in &msgs {
            self.send_remote(msg);
        }
    }

    /// Yazma hatası yok sayılır: kopmayı okuyucu bildirir.
    fn send_remote(&mut self, msg: &ToServer) {
        if let Some(remote) = &mut self.remote
            && let Ok(bytes) = encode_to_server(msg)
        {
            let _ = write_record(remote, &Record::Message(bytes));
        }
    }

    fn remote_record(&mut self, record: Record, decoder: &mut FrameDecoder) -> Result<()> {
        match record {
            Record::Frame(packet) => self.remote_frame(packet, decoder),
            Record::Message(bytes) => {
                let msg = decode_to_presenter(&bytes)?;
                if let ToPresenter::Data(wire) = msg {
                    let (forward, reply) = self.gate.down(wire);
                    if let Some(reply) = reply {
                        self.send_remote(&ToServer::Data(reply));
                    }
                    if let (Some(wire), Some(w)) = (forward, &self.window) {
                        let _ = w.conn.send(&ToPresenter::Data(wire), &[]);
                    }
                    return Ok(());
                }
                match &msg {
                    // Bellek ve bağlantı numarası bu uca aittir.
                    ToPresenter::Attached { .. }
                    | ToPresenter::Buffers { .. }
                    | ToPresenter::Frame { .. } => return Ok(()),
                    ToPresenter::Title(title) => title.clone_into(&mut self.title),
                    _ => {}
                }
                if let Some(w) = &self.window {
                    let _ = w.conn.send(&msg, &[]);
                }
                Ok(())
            }
            Record::Audio(pcm) => {
                if self.audio_allowed {
                    self.player.get_or_insert_with(Player::start).push(pcm);
                }
                Ok(())
            }
            Record::Ack(_) => Err(anyhow!("sunucudan beklenmeyen kayıt")),
        }
    }

    fn remote_frame(&mut self, packet: FramePacket, decoder: &mut FrameDecoder) -> Result<()> {
        let len = nvgui_ipc::shm::validate_layout(&output_layout(packet.size))?;
        if len > MAX_REMOTE_BYTES {
            return Err(anyhow!("uzak kare boyutu sınırı aşıyor: {len}"));
        }
        decoder.decode(&packet, &mut self.pixels)?;
        if self.pixels.capacity() > len.saturating_mul(2) {
            self.pixels.shrink_to(len);
        }
        if let Some(remote) = &mut self.remote {
            let _ = write_record(remote, &Record::Ack(packet.seq));
        }
        if self.size != packet.size {
            self.size = packet.size;
            self.damage.clear();
        }
        push_damage(&mut self.damage, self.size, packet.rects);
        self.present();
        Ok(())
    }

    fn present(&mut self) {
        if self.damage.is_empty() {
            return;
        }
        let Some(w) = &mut self.window else {
            return;
        };
        if let Err(err) = w.show(self.size, &self.pixels, &mut self.damage) {
            // Pencere gittiyse çıkışı ayrıca bildirilir.
            tracing::debug!(error = %err, "pencereye kare verilemedi");
        }
    }
}

impl Window {
    fn show(&mut self, size: Size, pixels: &[u8], damage: &mut Vec<PixelRect>) -> Result<()> {
        if self.slots_size != size || self.slots.is_empty() {
            self.slots = (0..SLOTS)
                .map(|_| {
                    Ok(Slot {
                        region: ShmRegion::create_writable(c"nvgui-remote", pixels.len())?,
                        lease_seq: None,
                    })
                })
                .collect::<Result<_>>()?;
            self.slots_size = size;
            let fds: Vec<_> = self.slots.iter().map(|s| s.region.as_fd()).collect();
            let layout = output_layout(size);
            self.conn.send(
                &ToPresenter::Buffers {
                    layout,
                    slots: SLOTS,
                },
                &fds,
            )?;
            *damage = full_rect(size);
        }
        let Some(index) = self.slots.iter().position(|s| s.lease_seq.is_none()) else {
            return Ok(());
        };
        let slot = &mut self.slots[index];
        slot.region.as_mut_slice()?.copy_from_slice(pixels);
        let seq = self.next_seq;
        let lease = OutputLease {
            connection: self.id,
            slot: index as u32,
            seq,
        };
        let taken = std::mem::take(damage);
        if let Err(err) = self.conn.send(
            &ToPresenter::Frame {
                lease,
                damage: taken,
            },
            &[],
        ) {
            *damage = full_rect(size);
            return Err(err.into());
        }
        self.slots[index].lease_seq = Some(seq);
        self.next_seq += 1;
        Ok(())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.close_window();
    }
}

fn full_rect(size: Size) -> Vec<PixelRect> {
    if size.width > 0 && size.height > 0 {
        vec![PixelRect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        }]
    } else {
        Vec::new()
    }
}

fn push_damage(damage: &mut Vec<PixelRect>, size: Size, rects: Vec<PixelRect>) {
    // Hasar listesi sınırsız büyüyüp gönderimi kilitlemesin.
    if damage.len().saturating_add(rects.len()) > MAX_DAMAGE_RECTS {
        *damage = full_rect(size);
    } else {
        damage.extend(rects);
    }
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn read_remote(
    stdout: impl std::io::Read,
    generation: u64,
    audio_allowed: bool,
    budget: &Arc<RecordBudget>,
    tx: &Sender<Event>,
) {
    let mut input = BufReader::with_capacity(256 << 10, stdout);
    let mut count = 0usize;
    loop {
        let mut line = String::new();
        // Sunucu sonsuz satır yollayarak bellek dolduramasın.
        let n = std::io::Read::take(&mut input, 64 << 10).read_line(&mut line);
        if !n.is_ok_and(|n| n > 0) || !line.ends_with('\n') {
            let _ = tx.send(Event::Eof(generation));
            return;
        }
        line.pop();
        let started = line == MARKER;
        count += 1;
        if !started && count > MAX_SCRIPT_LINES {
            drop(input);
            let _ = tx.send(Event::ProtocolError(
                generation,
                "sunucu çok fazla ön satır gönderdi".into(),
            ));
            return;
        }
        if tx.send(Event::Line(generation, line)).is_err() {
            return;
        }
        if started {
            break;
        }
    }
    while let Ok(record) = read_record(&mut input) {
        if !audio_allowed && matches!(record, Record::Audio(_)) {
            continue;
        }
        let Some(permit) = budget.acquire(record_bytes(&record)) else {
            return;
        };
        if tx.send(Event::Record(generation, record, permit)).is_err() {
            return;
        }
    }
    let _ = tx.send(Event::Eof(generation));
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::geometry::Point;

    fn content() -> [Wire; 5] {
        [
            Wire::Offer(1, vec!["text/plain".into()]),
            Wire::Read {
                req: 2,
                seq: 1,
                mime: "text/plain".into(),
            },
            Wire::Chunk {
                req: 2,
                bytes: b"gizli".to_vec(),
                last: true,
            },
            Wire::Ack(2),
            Wire::Abort(2),
        ]
    }

    #[test]
    fn clipboard_is_closed_unless_allowed() {
        let mut gate = Gate::new(false);
        for wire in content() {
            assert_eq!(gate.up(wire.clone()).0, None, "yukarı: {wire:?}");
            assert_eq!(gate.down(wire.clone()).0, None, "aşağı: {wire:?}");
        }
        // Bekleyen uç takılı kalmasın.
        let read = content()[1].clone();
        assert_eq!(gate.up(read.clone()).1, Some(Wire::Abort(2)));
        assert_eq!(gate.down(read).1, Some(Wire::Abort(2)));

        let mut gate = Gate::new(true);
        for wire in content() {
            assert_eq!(gate.up(wire.clone()), (Some(wire.clone()), None));
            assert_eq!(gate.down(wire.clone()), (Some(wire), None));
        }
    }

    #[test]
    fn dropped_paths_never_reach_the_server() {
        for share in [false, true] {
            let mut gate = Gate::new(share);
            let p = Point { x: 1.0, y: 2.0 };
            assert_eq!(
                gate.up(Wire::Drag(3, p)),
                (None, Some(Wire::Accept(3, true)))
            );
            assert_eq!(
                gate.up(Wire::Drop { req: 4 }),
                (Some(Wire::RemoteDrop), Some(Wire::Abort(4)))
            );
            let chunk = Wire::Chunk {
                req: 4,
                bytes: b"file:///home/x/sir.txt".to_vec(),
                last: false,
            };
            assert_eq!(gate.up(chunk), (None, None));
            assert_eq!(gate.down(Wire::Drop { req: 5 }), (None, None));
        }
    }

    #[test]
    fn damage_collapses_past_limit_and_failed_send_keeps_slot_free() {
        let size = Size {
            width: 4,
            height: 4,
        };
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let mut damage = Vec::new();
        push_damage(&mut damage, size, vec![rect; 3000]);
        assert_eq!(damage.len(), 3000);
        push_damage(&mut damage, size, vec![rect; 2000]);
        assert_eq!(damage, full_rect(size));

        let name = format!("nvgui-bridge-damage-{}.sock", std::process::id());
        let socket = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&socket);
        let (tx, rx) = mpsc::channel();
        let server = PresentServer::bind(
            &socket,
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .expect("soket açılamadı");
        let _client = std::os::unix::net::UnixStream::connect(&socket).expect("bağlanamadı");
        let ev = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("bağlantı olayı gelmedi");
        let PresentEvent::Connected(id, conn) = ev else {
            panic!("bağlantı olayı bekleniyordu");
        };
        let pixels = vec![0u8; 4 * 4 * 4];
        let slots = (0..SLOTS)
            .map(|_| {
                let region = ShmRegion::create_writable(c"nvgui-remote", pixels.len())
                    .expect("shm açılamadı");
                Slot {
                    region,
                    lease_seq: None,
                }
            })
            .collect();
        let mut w = Window {
            id,
            conn,
            size,
            scale: 1.0,
            keymap: None,
            group: None,
            focused: false,
            slots,
            slots_size: size,
            next_seq: 1,
        };
        let mut damage = vec![rect; MAX_DAMAGE_RECTS + 1];
        assert!(w.show(size, &pixels, &mut damage).is_err());
        assert_eq!(w.slots[0].lease_seq, None);
        assert_eq!(w.next_seq, 1);
        assert_eq!(damage, full_rect(size));
        drop(w);
        drop(_client);
        drop(server);
        let _ = std::fs::remove_file(&socket);
    }

    #[test]
    fn remote_frame_rejects_oversized_frame_before_decode() {
        let name = format!("nvgui-bridge-big-{}.sock", std::process::id());
        let socket = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&socket);
        let mut bridge = Bridge::new(socket.clone(), false).expect("köprü açılamadı");
        let mut decoder = FrameDecoder::new().expect("çözücü açılamadı");
        let packet = FramePacket {
            seq: 1,
            size: Size {
                width: 16384,
                height: 8192,
            },
            rects: Vec::new(),
            data: Vec::new(),
        };
        assert!(bridge.remote_frame(packet, &mut decoder).is_err());
        assert!(bridge.pixels.is_empty());
        drop(bridge);
        let _ = std::fs::remove_file(&socket);
    }

    #[test]
    fn read_remote_rejects_too_many_lines_before_marker() {
        let data = "satır\n".repeat(600);
        let budget = Arc::new(RecordBudget::new());
        let (tx, rx) = mpsc::channel();
        read_remote(std::io::Cursor::new(data), 7, false, &budget, &tx);
        let mut lines = 0usize;
        let mut got_error = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Event::Line(g, _) => {
                    assert_eq!(g, 7);
                    lines += 1;
                }
                Event::ProtocolError(g, _) => {
                    assert_eq!(g, 7);
                    got_error = true;
                    break;
                }
                Event::Eof(_) => panic!("ProtocolError bekleniyordu, Eof geldi"),
                _ => panic!("beklenmeyen olay"),
            }
        }
        assert_eq!(lines, MAX_SCRIPT_LINES);
        assert!(got_error);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn read_remote_drops_audio_when_disabled() {
        let mut bytes = format!("{MARKER}\n").into_bytes();
        write_record(&mut bytes, &Record::Audio(vec![1, 2, 3, 4])).expect("ses yazılamadı");
        write_record(&mut bytes, &Record::Message(vec![9, 8])).expect("ileti yazılamadı");
        let budget = Arc::new(RecordBudget::new());
        let (tx, rx) = mpsc::channel();
        read_remote(std::io::Cursor::new(bytes), 3, false, &budget, &tx);

        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Event::Line(3, line)) => assert_eq!(line, MARKER),
            _ => panic!("işaret satırı bekleniyordu"),
        }
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Event::Record(3, Record::Message(data), _permit)) => assert_eq!(data, vec![9, 8]),
            _ => panic!("ses atlanıp ileti gelmeliydi"),
        }
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(Event::Eof(3))
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn record_budget_blocks_at_limit_and_unblocks_on_drop_and_close() {
        let budget = Arc::new(RecordBudget::new());
        let mut permits = Vec::new();
        for _ in 0..MAX_QUEUED_RECORDS {
            permits.push(budget.acquire(1).expect("izin alınmalı"));
        }
        let b1 = Arc::clone(&budget);
        let (tx1, rx1) = mpsc::channel();
        let t1 = std::thread::spawn(move || {
            let _ = tx1.send(b1.acquire(1).is_some());
        });
        assert!(
            rx1.recv_timeout(Duration::from_millis(80)).is_err(),
            "kayıt sınırında beklemeli"
        );
        drop(permits.pop());
        assert_eq!(rx1.recv_timeout(Duration::from_secs(1)), Ok(true));
        assert!(t1.join().is_ok());

        permits.clear();
        let full = budget
            .acquire(MAX_QUEUED_BYTES)
            .expect("tam bütçe alınmalı");
        let b2 = Arc::clone(&budget);
        let (tx2, rx2) = mpsc::channel();
        let t2 = std::thread::spawn(move || {
            let _ = tx2.send(b2.acquire(1).is_some());
        });
        assert!(
            rx2.recv_timeout(Duration::from_millis(80)).is_err(),
            "bayt sınırında beklemeli"
        );
        budget.close();
        assert_eq!(rx2.recv_timeout(Duration::from_secs(1)), Ok(false));
        assert!(t2.join().is_ok());
        drop(full);
    }

    #[test]
    fn close_window_notifies_unattached_client_and_kills_stuck_child() {
        let name = format!("nvgui-bridge-close-{}.sock", std::process::id());
        let socket = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&socket);
        let mut bridge = Bridge::new(socket.clone(), false).expect("köprü açılamadı");
        let client =
            nvgui_ipc::present::PresentClient::connect(&socket).expect("istemci bağlanamadı");
        let deadline = Instant::now() + Duration::from_secs(2);
        while bridge.pending.is_none() && Instant::now() < deadline {
            bridge.wait(Some(deadline));
        }
        assert!(bridge.pending.is_some());

        let child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep açılamadı");
        bridge.window_child = Some(child);

        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let _ = tx.send(client.recv());
        });

        bridge.close_window_within(Duration::from_millis(120));
        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Closed zaman aşımına uğradı")
            .expect("istemci ileti almadan kapandı");
        assert!(matches!(received.0, ToPresenter::Closed));
        assert!(
            bridge.window.is_none()
                && bridge.pending.is_none()
                && bridge.window_child.is_none()
                && !bridge.closing
        );
        assert!(reader.join().is_ok());
        let _ = std::fs::remove_file(&socket);
    }
}
