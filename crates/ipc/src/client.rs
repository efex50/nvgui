//! Canvas üretici SDK'sı (`CanvasClient`).
//!
//! `NVGUI_CANVAS_SOCKET` üzerinden oturuma bağlanır, mühürlü `memfd` tamponlarını
//! doğrular ve `acquire` / `present` döngüsünü yönetir. `acquire` veya `configure`
//! sırasında gelen olaylar kaybolmaz, kuyrukta saklanır.

use crate::PROTOCOL_VERSION;
use crate::canvas::{self, Lease, ToProducer, ToServer, Viewport};
use crate::shm::{self, MAX_SLOTS, ShmError, ShmRegion};
use crate::wire::{self, FrameReader, WireError};
use nvgui_core::input::KeyEvent;
use nvgui_core::{
    frame::{AlphaMode, PixelFormat, PixelLayout},
    geometry::{PixelRect, Size},
    id::SurfaceRef,
};
use std::collections::VecDeque;
use std::env;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};
use thiserror::Error;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("NVGUI_CANVAS_SOCKET ortam değişkeni tanımlı değil")]
    MissingSocketEnv,
    #[error("soket bağlantı hatası: {0}")]
    Io(#[from] io::Error),
    #[error("kablo hatası: {0}")]
    Wire(#[from] WireError),
    #[error("paylaşılan bellek hatası: {0}")]
    Shm(#[from] ShmError),
    #[error("desteklenmeyen protokol sürümü: {0}")]
    VersionMismatch(u32),
    #[error("beklenen Welcome yerine başka mesaj geldi")]
    UnexpectedHandshake,
    #[error("geçersiz slot sayısı: {0} (1..={MAX_SLOTS})")]
    InvalidSlots(u32),
    #[error("configure çağrılmadan acquire yapılamaz")]
    NotConfigured,
    #[error("sunucu geçersiz Buffers yanıtı gönderdi: {0}")]
    InvalidBuffers(String),
    #[error("sunucu bağlantıyı kapattı")]
    Closed,
    #[error("beklenen yanıt zaman aşımına uğradı")]
    Timeout,
    #[error("mesaj çok büyük: {len} bayt (en fazla {max})")]
    MessageTooLarge { len: usize, max: usize },
}

/// Oturumdan üreticiye gelen olay.
#[derive(Debug, Clone)]
pub enum Event {
    Resized { size: Size, scale: f64 },
    Visible(bool),
    Message(Vec<u8>),
    Viewport(Viewport),
    Click { u: f32, v: f32, button: u32 },
    Key(KeyEvent),
    Closed,
}

/// Canvas üretici istemcisi.
pub struct CanvasClient {
    stream: UnixStream,
    reader: FrameReader,
    surface: SurfaceRef,
    layout: Option<PixelLayout>,
    buffers: Vec<ShmRegion>,
    free_leases: VecDeque<Lease>,
    events: VecDeque<Event>,
    closed: bool,
    eof_delivered: bool,
}

impl CanvasClient {
    /// `NVGUI_CANVAS_SOCKET` ortam değişkenindeki sokete bağlanır.
    pub fn connect_from_env() -> Result<Self, ClientError> {
        let path = env::var_os("NVGUI_CANVAS_SOCKET").ok_or(ClientError::MissingSocketEnv)?;
        Self::connect(Path::new(&path))
    }

    /// Verilen Unix soket yoluna bağlanır ve `Hello`/`Welcome` el sıkışmasını tamamlar.
    pub fn connect(path: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path)?;
        let mut reader = FrameReader::new();
        let hello = wire::encode_to_server(&ToServer::Hello {
            version: PROTOCOL_VERSION,
        })?;
        wire::send_frame(&stream, &hello, &[])?;

        let raw = reader
            .recv_with_timeout(&stream, Some(HANDSHAKE_TIMEOUT))?
            .ok_or(ClientError::Timeout)?;
        let payload = wire::expect_no_fds(raw)?;
        let msg = wire::decode_to_producer(&payload)?;
        let surface = match msg {
            ToProducer::Welcome { version, surface } => {
                if version != PROTOCOL_VERSION {
                    return Err(ClientError::VersionMismatch(version));
                }
                surface
            }
            ToProducer::Closed => return Err(ClientError::Closed),
            _ => return Err(ClientError::UnexpectedHandshake),
        };

        Ok(Self {
            stream,
            reader,
            surface,
            layout: None,
            buffers: Vec::new(),
            free_leases: VecDeque::new(),
            events: VecDeque::new(),
            closed: false,
            eof_delivered: false,
        })
    }

    pub fn surface(&self) -> SurfaceRef {
        self.surface
    }

    /// Tampon düzenini ve slot sayısını yapılandırır; sunucudan mühürlü `memfd`'leri alıp doğrular.
    pub fn configure(
        &mut self,
        layout_width: u32,
        layout_height: u32,
        format: PixelFormat,
        alpha: AlphaMode,
        slots: u32,
    ) -> Result<(), ClientError> {
        if self.closed {
            return Err(ClientError::Closed);
        }
        if slots == 0 || slots > MAX_SLOTS {
            return Err(ClientError::InvalidSlots(slots));
        }
        let stride = layout_width.checked_mul(4).ok_or(ShmError::SizeOverflow)?;
        let layout = PixelLayout {
            width: layout_width,
            height: layout_height,
            stride,
            format,
            alpha,
        };
        let expected_bytes = shm::validate_layout(&layout)?;

        let bytes = wire::encode_to_server(&ToServer::Configure { layout, slots })?;
        wire::send_frame(&self.stream, &bytes, &[])?;

        let deadline = Instant::now() + CONFIGURE_TIMEOUT;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(ClientError::Timeout);
            }
            let raw = match self
                .reader
                .recv_with_timeout(&self.stream, Some(deadline - now))
            {
                Ok(Some(frame)) => frame,
                Ok(None) => return Err(ClientError::Timeout),
                Err(WireError::Eof) => {
                    self.mark_closed();
                    return Err(ClientError::Closed);
                }
                Err(e) => return Err(ClientError::Wire(e)),
            };
            let msg = wire::decode_to_producer(&raw.payload)?;
            match msg {
                ToProducer::Buffers {
                    layout: srv_layout,
                    slots: srv_slots,
                } => {
                    if srv_slots != slots {
                        return Err(ClientError::InvalidBuffers(format!(
                            "slot sayısı uyuşmazlığı: {srv_slots} != {slots}"
                        )));
                    }
                    if srv_layout != layout {
                        return Err(ClientError::InvalidBuffers(
                            "sunucu layout'u istenenle uyuşmuyor".into(),
                        ));
                    }
                    let fds = wire::take_exact_fds(raw, srv_slots as usize)?;
                    let mut regions = Vec::with_capacity(fds.len());
                    for fd in fds {
                        regions.push(ShmRegion::from_fd(fd, expected_bytes, true)?);
                    }
                    self.layout = Some(srv_layout);
                    self.buffers = regions;
                    // Önceki yapılandırmaya ait eski lease'ler geçersizdir.
                    self.free_leases.clear();
                    return Ok(());
                }
                other => {
                    let _ = wire::expect_no_fds(raw)?;
                    if let Some(ev) = self.handle_non_buffer_msg(other, false) {
                        self.events.push_back(ev);
                        if self.closed {
                            return Err(ClientError::Closed);
                        }
                    }
                }
            }
        }
    }

    /// Kullanılabilir bir tampon slotu bekler. Bu sırada gelen tüm olaylar kuyruklanır.
    pub fn acquire(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Option<FrameMut<'_>>, ClientError> {
        if self.buffers.is_empty() {
            return Err(ClientError::NotConfigured);
        }
        if let Some(lease) = self.free_leases.pop_front() {
            return Ok(Some(FrameMut {
                client: self,
                lease,
                presented: false,
            }));
        }
        if self.closed {
            return Err(ClientError::Closed);
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            let rem = match deadline {
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        Some(Duration::ZERO)
                    } else {
                        Some(dl - now)
                    }
                }
                None => None,
            };
            let raw = match self.reader.recv_with_timeout(&self.stream, rem) {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(None),
                Err(WireError::Eof) => {
                    self.mark_closed();
                    return Err(ClientError::Closed);
                }
                Err(e) => return Err(ClientError::Wire(e)),
            };
            let payload = wire::expect_no_fds(raw)?;
            let msg = wire::decode_to_producer(&payload)?;
            if let Some(ev) = self.handle_non_buffer_msg(msg, true) {
                self.events.push_back(ev);
                if self.closed {
                    return Err(ClientError::Closed);
                }
            }
            if let Some(lease) = self.free_leases.pop_front() {
                return Ok(Some(FrameMut {
                    client: self,
                    lease,
                    presented: false,
                }));
            }
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return Ok(None);
            }
        }
    }

    /// Kuyruktaki veya soketten gelen sonraki olayı döndürür.
    pub fn poll_event(&mut self, timeout: Option<Duration>) -> Result<Option<Event>, ClientError> {
        if let Some(ev) = self.events.pop_front() {
            if matches!(ev, Event::Closed) {
                self.eof_delivered = true;
            }
            return Ok(Some(ev));
        }
        if self.closed {
            if !self.eof_delivered {
                self.eof_delivered = true;
                return Ok(Some(Event::Closed));
            }
            return Ok(None);
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            let rem = match deadline {
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        Some(Duration::ZERO)
                    } else {
                        Some(dl - now)
                    }
                }
                None => None,
            };
            let raw = match self.reader.recv_with_timeout(&self.stream, rem) {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(None),
                Err(WireError::Eof) => {
                    self.mark_closed();
                    self.eof_delivered = true;
                    return Ok(Some(Event::Closed));
                }
                Err(e) => return Err(ClientError::Wire(e)),
            };
            let payload = wire::expect_no_fds(raw)?;
            let msg = wire::decode_to_producer(&payload)?;
            if let Some(ev) = self.handle_non_buffer_msg(msg, true) {
                if matches!(ev, Event::Closed) {
                    self.eof_delivered = true;
                }
                return Ok(Some(ev));
            }
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return Ok(None);
            }
        }
    }

    /// Lua eklentisine ham mesaj gönderir.
    pub fn send_message(&mut self, data: &[u8]) -> Result<(), ClientError> {
        if data.len() > canvas::MAX_MESSAGE_BYTES {
            return Err(ClientError::MessageTooLarge {
                len: data.len(),
                max: canvas::MAX_MESSAGE_BYTES,
            });
        }
        let bytes = wire::encode_client_message(data)?;
        wire::send_frame(&self.stream, &bytes, &[])?;
        Ok(())
    }

    /// İçerik boyutunu oturuma bildirir.
    pub fn content_size(&mut self, size: Size) -> Result<(), ClientError> {
        let bytes = wire::encode_to_server(&ToServer::ContentSize(size))?;
        wire::send_frame(&self.stream, &bytes, &[])?;
        Ok(())
    }

    fn handle_non_buffer_msg(&mut self, msg: ToProducer, accept_release: bool) -> Option<Event> {
        match msg {
            ToProducer::Release { lease } => {
                if accept_release
                    && lease.owner == self.surface
                    && (lease.slot as usize) < self.buffers.len()
                    && !self.free_leases.iter().any(|l| l.slot == lease.slot)
                {
                    self.free_leases.push_back(lease);
                }
                None
            }
            ToProducer::Resized { size, scale } => Some(Event::Resized { size, scale }),
            ToProducer::Visible(v) => Some(Event::Visible(v)),
            ToProducer::Message(data) => Some(Event::Message(data)),
            ToProducer::Viewport(vp) => Some(Event::Viewport(vp)),
            ToProducer::Click { u, v, button } => Some(Event::Click { u, v, button }),
            ToProducer::Key(key) => Some(Event::Key(key)),
            ToProducer::Closed => {
                self.mark_closed();
                Some(Event::Closed)
            }
            ToProducer::Welcome { .. } | ToProducer::Buffers { .. } => None,
            // Yalnızca sürüm 2 üreticilerine gönderilir; bu istemci sürüm 1'dir.
            ToProducer::Pointer(_) | ToProducer::Scroll(_) | ToProducer::Focus(_) => None,
        }
    }

    fn mark_closed(&mut self) {
        self.closed = true;
    }

    fn present_lease(&mut self, lease: Lease, damage: Vec<PixelRect>) -> Result<(), ClientError> {
        let bytes = wire::encode_to_server(&ToServer::Present { lease, damage })?;
        wire::send_frame(&self.stream, &bytes, &[])?;
        Ok(())
    }
}

/// Üreticinin geçici lease ile sahip olduğu yazılabilir kare tamponu.
/// `present` çağrılmadan düşürülürse slot kaybolmaz, yerel boş kuyruğa iade edilir.
pub struct FrameMut<'a> {
    client: &'a mut CanvasClient,
    lease: Lease,
    presented: bool,
}

impl FrameMut<'_> {
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        let idx = self.lease.slot as usize;
        // `acquire` yalnızca `0..buffers.len()` aralığındaki yazılabilir slotları verir.
        self.client.buffers[idx]
            .as_mut_slice()
            .expect("üretici memfd eşlemesi yazılabilir")
    }

    pub fn stride(&self) -> u32 {
        self.client.layout.expect("configure yapılmış").stride
    }

    pub fn width(&self) -> u32 {
        self.client.layout.expect("configure yapılmış").width
    }

    pub fn height(&self) -> u32 {
        self.client.layout.expect("configure yapılmış").height
    }

    pub fn layout(&self) -> PixelLayout {
        self.client.layout.expect("configure yapılmış")
    }

    pub fn present(mut self, damage: Vec<PixelRect>) -> Result<(), ClientError> {
        self.presented = true;
        self.client.present_lease(self.lease, damage)
    }
}

impl Drop for FrameMut<'_> {
    fn drop(&mut self) {
        if !self.presented {
            self.client.free_leases.push_front(self.lease);
        }
    }
}
