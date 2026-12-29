use crate::{
    audio::{Audio, Clock},
    media::{Decoder, Info, Options, Picture, Probe},
    protocol::{self, Command, Request},
};
use anyhow::{Result, ensure};
use nvgui_core::{
    frame::{AlphaMode, PixelFormat},
    geometry::Size,
};
use nvgui_ipc::client::{CanvasClient, ClientError, Event};
use serde_json::{Value, json};
use std::{
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

const MS: Duration = Duration::from_millis(1);
fn send(client: &mut CanvasClient, id: u64, seq: u64, kind: &str, value: Value) -> Result<()> {
    client.send_message(&protocol::encode(id, seq, kind, value)?)?;
    Ok(())
}

struct Screen {
    size: Size,
    configured: Option<Size>,
    visible: bool,
    dirty: bool,
    last: Option<Picture>,
}
impl Screen {
    fn show(&mut self, p: Picture) {
        self.last = Some(p);
        self.dirty = true;
    }
    fn present(&mut self, client: &mut CanvasClient) -> Result<()> {
        if !self.visible || !self.dirty {
            return Ok(());
        }
        let Some(pic) = &self.last else {
            self.dirty = false;
            return Ok(());
        };
        let Size { width, height } = self.size;
        if self.configured != Some(self.size) {
            client.configure(width, height, PixelFormat::Bgrx8, AlphaMode::Opaque, 2)?;
            self.configured = Some(self.size);
        }
        if let Some(mut slot) = client.acquire(Some(MS * 3))? {
            let dest = slot.pixels_mut();
            if pic.size == self.size {
                dest.copy_from_slice(&pic.pixels);
            } else {
                // Sürükleme boyunca son kareyi ortala, çözücüyü yalnızca boyut kararlıysa yenile.
                dest.fill(0);
                let (w, h) = (width as usize, height as usize);
                let (sw, sh) = (pic.size.width as usize, pic.size.height as usize);
                let scale = (w as f64 / sw as f64).min(h as f64 / sh as f64);
                let dw = ((sw as f64 * scale) as usize).clamp(1, w);
                let dh = ((sh as f64 * scale) as usize).clamp(1, h);
                for y in 0..dh {
                    let row = (y + (h - dh) / 2) * w + (w - dw) / 2;
                    for x in 0..dw {
                        let i = 4 * ((y * sh / dh) * sw + x * sw / dw);
                        dest[4 * (row + x)..4 * (row + x + 1)]
                            .copy_from_slice(&pic.pixels[i..i + 4]);
                    }
                }
            }
            slot.present(Vec::new())?;
            self.dirty = false;
        }
        Ok(())
    }
}

struct Movie {
    path: String,
    id: u64,
    seq: u64,
    clock: Clock,
    probe: Option<Probe>,
    info: Info,
    decoder: Option<Decoder>,
    options: Options,
    next: Option<Picture>,
    audio: Option<Audio>,
    aid: u16,
    gain: f64,
    restart: Option<Instant>,
    resize: Option<Instant>,
    first: bool,
    running: bool,
    ended: bool,
    back: Option<f64>,
    previous: Option<Picture>,
    last_pts: f64,
    drops: u64,
    report: Instant,
    opened: Instant,
}
#[derive(Default)]
struct Sound {
    sink: usize,
    warned: bool,
}

impl Movie {
    fn open(r: Request, size: Size, hw: bool) -> Result<Self> {
        let Command::Open {
            path,
            pos,
            speed,
            gain,
            pause,
        } = r.cmd
        else {
            anyhow::bail!("açma komutu eksik")
        };
        ensure!(
            protocol::remote(&path) || std::fs::metadata(&path)?.is_file(),
            "normal dosya gerekli"
        );
        let options = Options {
            hw,
            ..Default::default()
        };
        let opened = Instant::now();
        let probe = Probe::start(&path)?;
        let decoder = Decoder::start(&path, pos, size, options)?;
        Ok(Self {
            path,
            id: r.id,
            seq: r.seq,
            clock: Clock::new(pos, speed, pause),
            probe: Some(probe),
            info: Info::default(),
            decoder: Some(decoder),
            options,
            next: None,
            audio: None,
            aid: 1,
            gain,
            restart: None,
            resize: None,
            first: true,
            running: false,
            ended: false,
            back: None,
            previous: None,
            last_pts: pos,
            drops: 0,
            report: opened,
            opened,
        })
    }
    fn emit(&self, c: &mut CanvasClient, kind: &str, value: Value) -> Result<()> {
        send(c, self.id, self.seq, kind, value)
    }
    fn position(&mut self, c: &mut CanvasClient) -> Result<()> {
        self.report = Instant::now() + MS * 150;
        self.emit(
            c,
            "clock",
            json!({"pos":self.clock.pos,"drops":self.drops,"pause":self.clock.paused}),
        )
    }
    fn schedule(&mut self, pos: f64, delay: Duration) {
        self.audio = None;
        self.running = false;
        self.back = None;
        self.previous = None;
        self.clock.reset(pos);
        self.ended = false;
        self.restart = Some(Instant::now() + delay);
    }
    fn decode(&mut self, size: Size, pos: f64) -> Result<()> {
        self.decoder = None;
        self.next = None;
        self.first = true;
        if self.probe.is_some() || self.info.video {
            let start = if self.info.cover { 0. } else { pos };
            self.decoder = Some(Decoder::start(&self.path, start, size, self.options)?);
        } else {
            self.first = false;
        }
        Ok(())
    }
    fn command(&mut self, r: Request, c: &mut CanvasClient) -> Result<()> {
        if r.id != self.id || r.seq <= self.seq {
            return Ok(());
        }
        self.seq = r.seq;
        let now = self.clock.pos;
        match r.cmd {
            Command::Open { .. } => return Ok(()),
            Command::Pause(p) => {
                self.clock.paused = p;
                self.audio = None;
                self.running = false;
                self.clock.reset(now);
            }
            Command::Seek { pos, relative } => {
                let limit = if self.info.duration > 0. {
                    (self.info.duration - 0.04).max(0.)
                } else {
                    protocol::MAX_TIME
                };
                self.schedule(
                    (pos + if relative { now } else { 0. }).clamp(0., limit),
                    MS * 55,
                );
            }
            Command::Step(dir) => {
                self.clock.paused = true;
                self.audio = None;
                self.running = false;
                if self.restart.is_none() {
                    if dir < 0 {
                        self.schedule((self.last_pts - 0.5).max(0.), Duration::ZERO);
                        self.back = Some(self.last_pts);
                    } else {
                        self.first = true;
                        self.ended = false;
                    }
                }
            }
            Command::Speed(speed) => {
                self.clock.speed = speed;
                self.audio = None;
                self.running = false;
                self.clock.reset(now);
            }
            Command::Gain(gain) => {
                self.gain = gain;
                if let Some(audio) = &self.audio {
                    audio.volume(gain);
                }
            }
            Command::Audio(n) => {
                if n > self.info.audio {
                    return Ok(());
                }
                self.aid = n;
                self.audio = None;
                self.running = false;
                self.clock.reset(now);
            }
            Command::Subtitle(n) => {
                if n as usize > self.info.bitmap.len() {
                    return Ok(());
                }
                self.options.sub = n
                    .checked_sub(1)
                    .map(|idx| (idx as usize, self.info.bitmap[idx as usize]));
                self.schedule(now, MS * 35);
            }
        }
        if self.back.is_none() {
            self.position(c)?;
        }
        Ok(())
    }
    fn start_sound(&mut self, sound: &mut Sound, c: &mut CanvasClient) -> Result<()> {
        self.clock.reset(self.clock.pos);
        self.running = true;
        if self.aid == 0 || self.info.audio == 0 || sound.warned {
            return Ok(());
        }
        match Audio::start(
            &self.path,
            self.clock.pos,
            self.clock.speed,
            self.aid,
            self.gain,
            &mut sound.sink,
        ) {
            Ok(a) => self.audio = Some(a),
            Err(e) => {
                eprintln!("Ses açılamadı: {e}");
                sound.warned = true;
                self.emit(c, "warning", json!("Ses çıkışı yok, sessiz oynatılıyor"))?;
            }
        }
        Ok(())
    }
    fn tick(
        &mut self,
        screen: &mut Screen,
        c: &mut CanvasClient,
        sound: &mut Sound,
    ) -> Result<Option<Duration>> {
        let size = screen.size;
        if let Some(probe) = &self.probe {
            match probe.rx.try_recv() {
                Ok(result) => {
                    self.probe = None;
                    self.info = result?;
                    self.emit(c, "info", self.info.message())?;
                    if self.info.hdr {
                        self.options.hdr = true;
                        self.schedule(self.clock.pos, Duration::ZERO);
                    }
                    if !self.info.video {
                        self.decoder = None;
                        self.first = false;
                        screen.show(Picture {
                            pts: 0.,
                            size,
                            pixels: vec![0; size.width as usize * size.height as usize * 4],
                        });
                    }
                }
                Err(TryRecvError::Disconnected) => anyhow::bail!("ffprobe durdu"),
                Err(TryRecvError::Empty) => ensure!(
                    self.opened.elapsed() < Duration::from_secs(15),
                    "ffprobe zaman aşımı"
                ),
            }
        }
        if let Some(t) = self.restart {
            if Instant::now() < t {
                return Ok(Some(t.saturating_duration_since(Instant::now())));
            }
            self.restart = None;
            self.resize = None;
            self.decode(size, self.clock.pos)?;
        }
        let mut wait = None;
        if let Some(t) = self.resize {
            if Instant::now() >= t {
                self.resize = None;
                if self.info.video && self.probe.is_none() {
                    let pos = if self.ended || self.clock.paused {
                        self.last_pts
                    } else {
                        self.clock.pos
                    };
                    self.decode(size, pos)?;
                }
            } else {
                wait = Some(t.saturating_duration_since(Instant::now()));
            }
        }
        if self.running {
            let elapsed = match &mut self.audio {
                Some(a) => match a.time() {
                    Ok(Some(n)) => Some(n),
                    Ok(None) => {
                        self.audio = None;
                        self.clock.reset(self.clock.pos);
                        None
                    }
                    Err(e) => {
                        eprintln!("Ses çıkışı: {e}");
                        self.audio = None;
                        sound.sink += 1;
                        self.start_sound(sound, c)?;
                        Some(0.)
                    }
                },
                None => None,
            };
            self.clock.tick(elapsed);
        }
        if self.first || (!self.clock.paused && !self.ended) {
            for _ in 0..8 {
                let Some(dec) = &mut self.decoder else { break };
                if self.next.is_none() {
                    match dec.rx.try_recv() {
                        Ok(frame) => self.next = Some(frame?),
                        Err(TryRecvError::Empty) => {
                            ensure!(
                                !self.first || dec.started.elapsed() < Duration::from_secs(15),
                                "ilk kare zaman aşımı"
                            );
                            wait = Some(MS * 3);
                            break;
                        }
                        Err(TryRecvError::Disconnected) => {
                            if self.probe.is_some() {
                                return Ok(Some(MS * 3));
                            }
                            let failed = dec.jobs.failed()?;
                            self.decoder = None;
                            if self.first || failed {
                                if self.options.hw {
                                    self.options.hw = false;
                                } else if self.options.hdr {
                                    self.options.hdr = false;
                                } else if self.options.sub.take().is_some() {
                                    self.emit(c, "warning", json!("Altyazı açılamadı"))?;
                                } else if self.first && self.clock.pos > 0. && !failed {
                                    self.first = false;
                                    break;
                                } else {
                                    anyhow::bail!("görüntü çözülemedi");
                                }
                                self.decode(size, self.clock.pos)?;
                                return Ok(Some(MS * 3));
                            }
                            break;
                        }
                    }
                }
                let Some(mut picture) = self.next.take() else {
                    break;
                };
                if let Some(target) = self.back {
                    if picture.pts < target - 0.00001 {
                        self.previous = Some(picture);
                        wait = Some(MS);
                        continue;
                    }
                    self.back = None;
                    if let Some(prev) = self.previous.take() {
                        self.next = Some(picture);
                        picture = prev;
                    }
                }
                let delay = self.clock.delay(picture.pts);
                if !self.first && delay > 0.001 {
                    self.next = Some(picture);
                    wait = Some(Duration::from_secs_f64(delay.min(0.05)));
                    break;
                }
                if !self.first && delay < -0.040 && !self.info.cover {
                    self.drops += 1;
                    continue;
                }
                self.last_pts = picture.pts;
                if self.first && self.clock.paused && !self.info.cover && !self.ended {
                    self.clock.reset(picture.pts);
                }
                screen.show(picture);
                if self.first {
                    self.first = false;
                    screen.present(c)?;
                    self.position(c)?;
                    if self.clock.paused || self.ended {
                        break;
                    }
                }
            }
        }
        if self.probe.is_some() || self.first {
            return Ok(Some(wait.unwrap_or(MS * 3).min(MS * 3)));
        }
        if self.clock.paused || self.ended {
            return Ok(wait);
        }
        if !self.running {
            self.start_sound(sound, c)?;
        }
        if self.decoder.is_none()
            && self.audio.is_none()
            && self.clock.pos >= self.info.duration.max(self.last_pts)
        {
            self.running = false;
            self.ended = true;
            self.clock.paused = true;
            self.position(c)?;
            self.emit(c, "ended", json!(true))?;
            return Ok(wait);
        }
        if Instant::now() >= self.report {
            self.position(c)?;
        }
        Ok(Some(wait.unwrap_or(MS * 25).min(MS * 50)))
    }
}

fn live(hw: bool) -> Result<()> {
    let mut c = CanvasClient::connect_from_env()?;
    let mut screen = Screen {
        size: Size {
            width: 960,
            height: 540,
        },
        visible: true,
        configured: None,
        dirty: false,
        last: None,
    };
    let mut movie: Option<Movie> = None;
    let mut sound = Sound::default();
    let mut id = 0;
    send(&mut c, 0, 0, "ready", json!(std::process::id()))?;
    loop {
        let mut wait = None;
        if let Some(m) = &mut movie {
            match m.tick(&mut screen, &mut c, &mut sound) {
                Ok(delay) => wait = delay,
                Err(err) => {
                    eprintln!("Video: {err:#}");
                    m.emit(&mut c, "error", json!("medya okunamadı"))?;
                    movie = None;
                }
            }
        }
        screen.present(&mut c)?;
        if screen.visible && screen.dirty {
            wait = Some(MS * 3);
        }
        match c.poll_event(wait)? {
            Some(Event::Closed) => return Ok(()),
            Some(Event::Visible(v)) => {
                screen.visible = v;
                screen.dirty = v;
            }
            Some(
                Event::Resized { size, .. }
                | Event::Viewport(nvgui_ipc::canvas::Viewport { size, .. }),
            ) => {
                let sz = Size {
                    width: size.width.clamp(2, 4096),
                    height: size.height.clamp(2, 4096),
                };
                if screen.size != sz {
                    screen.size = sz;
                    screen.dirty = true;
                    if let Some(m) = &mut movie {
                        m.resize = Some(Instant::now() + MS * 150);
                    }
                }
            }
            Some(Event::Message(bytes)) => {
                let r = match protocol::decode(&bytes) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("Geçersiz video iletisi: {e}");
                        continue;
                    }
                };
                if matches!(r.cmd, Command::Open { .. }) && r.id > id {
                    id = r.id;
                    let seq = r.seq;
                    movie = None;
                    match Movie::open(r, screen.size, hw) {
                        Ok(m) => movie = Some(m),
                        Err(e) => {
                            eprintln!("Video açılamadı: {e}");
                            send(&mut c, id, seq, "error", json!("dosya açılamadı"))?;
                        }
                    }
                } else if let Some(m) = &mut movie {
                    m.command(r, &mut c)?;
                }
            }
            _ => {}
        }
    }
}
pub fn run(hw: bool) -> Result<()> {
    match live(hw) {
        Err(e) if matches!(e.downcast_ref::<ClientError>(), Some(ClientError::Closed)) => Ok(()),
        result => result,
    }
}
