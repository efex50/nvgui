//! `SOCK_STREAM` Unix soketi üzerinde çerçeveleme (`u32` LE uzunluk + msgpack gövde)
//! ve `SCM_RIGHTS` FD aktarımı.
//!
//! FD'ler çerçevenin ilk baytına (`sendmsg`) iliştirilir; kısmi okuma/yazmada
//! aynı mesajla eşleşir. Tüm gelen FD'ler `MSG_CMSG_CLOEXEC` ile alınır ve beklenmeyen
//! veya fazla FD'ler derhal kapatılır.

use crate::canvas::{self, Lease, Pointer, PointerKind, Scroll, ToProducer, ToServer, Viewport};
use nvgui_core::input::{KeyEvent, Modifiers};
use nvgui_core::{
    frame::{AlphaMode, PixelFormat, PixelLayout},
    geometry::{PixelRect, Size},
    id::{SurfaceId, SurfaceRef},
};
use rmpv::{Integer, Utf8StringRef, ValueRef};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::io::{Errno, IoSlice, IoSliceMut};
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use std::io::Cursor;
use std::mem::MaybeUninit;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use thiserror::Error;

/// `MAX_MESSAGE_BYTES` + başlık/msgpack üst sınırı.
pub const MAX_FRAME_BYTES: usize = canvas::MAX_MESSAGE_BYTES + 1024;
/// Tek bir çerçevede `cmsg` tamponuna alınabilecek en fazla FD sayısı.
/// Bundan fazlası `MSG_CTRUNC` veya `TooManyFds` olarak reddedilip kapatılır.
pub const MAX_FDS_PER_FRAME: usize = 8;
/// Kötü niyetli msgpack iç içe derinlik sınırı.
const MAX_DECODE_DEPTH: usize = 16;
/// Tek `Present` içindeki en fazla damage dikdörtgeni.
const MAX_DAMAGE_RECTS: usize = 4096;
/// Gövde okumasında ilk/artış tampon dilimi (büyük sahte uzunlukta ani OOM önler).
const BODY_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum WireError {
    #[error("soket G/Ç hatası: {0}")]
    Io(#[from] Errno),
    #[error("bağlantı kapandı")]
    Eof,
    #[error("sıfır bayt yazıldı")]
    WriteZero,
    #[error("boş çerçeve")]
    EmptyFrame,
    #[error("çerçeve çok büyük: {len} bayt (en fazla {max})")]
    FrameTooLarge { len: usize, max: usize },
    #[error("mesaj çok büyük: {len} bayt (en fazla {max})")]
    MessageTooLarge { len: usize, max: usize },
    #[error("kontrol mesajı kesildi (MSG_CTRUNC)")]
    TruncatedControl,
    #[error("tek çerçevede çok fazla FD: {count} (en fazla {max})")]
    TooManyFds { count: usize, max: usize },
    #[error("beklenmeyen FD sayısı: beklenen {expected}, gelen {actual}")]
    FdCountMismatch { expected: usize, actual: usize },
    #[error("msgpack kodlama hatası: {0}")]
    Encode(String),
    #[error("msgpack çözümleme hatası: {0}")]
    Decode(String),
}

/// Soketten okunan ham çerçeve ve beraberindeki FD'ler.
#[derive(Debug)]
pub struct RawFrame {
    pub payload: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}

/// Beklenen FD sayısını doğrular; uyuşmazlıkta gelen tüm FD'ler drop ile kapatılır.
pub fn take_exact_fds(frame: RawFrame, expected: usize) -> Result<Vec<OwnedFd>, WireError> {
    if frame.fds.len() != expected {
        return Err(WireError::FdCountMismatch {
            expected,
            actual: frame.fds.len(),
        });
    }
    Ok(frame.fds)
}

/// Çerçeveyle hiç FD gelmediğini doğrular; beklenmeyen FD'ler drop ile kapatılır.
pub fn expect_no_fds(frame: RawFrame) -> Result<Vec<u8>, WireError> {
    if !frame.fds.is_empty() {
        return Err(WireError::FdCountMismatch {
            expected: 0,
            actual: frame.fds.len(),
        });
    }
    Ok(frame.payload)
}

/// `payload` ve `fds`'i `u32 LE` uzunluk önekiyle tek bir mantıksal çerçeve olarak yazar.
/// Kısmi yazmada FD'ler yalnızca ilk başarılı gönderimde (`sent == 0`) iliştirilir.
pub fn send_frame<Fd: AsFd>(
    fd: Fd,
    payload: &[u8],
    fds: &[BorrowedFd<'_>],
) -> Result<(), WireError> {
    if payload.is_empty() {
        return Err(WireError::EmptyFrame);
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge {
            len: payload.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    if fds.len() > MAX_FDS_PER_FRAME {
        return Err(WireError::TooManyFds {
            count: fds.len(),
            max: MAX_FDS_PER_FRAME,
        });
    }
    let len_bytes = (payload.len() as u32).to_le_bytes();
    let total = 4 + payload.len();
    let mut sent = 0usize;
    let mut fds_sent = fds.is_empty();

    while sent < total {
        let written = if sent < 4 {
            let iov = [IoSlice::new(&len_bytes[sent..]), IoSlice::new(payload)];
            sendmsg_step(fd.as_fd(), &iov, if fds_sent { &[] } else { fds })
        } else {
            let iov = [IoSlice::new(&payload[sent - 4..])];
            sendmsg_step(fd.as_fd(), &iov, &[])
        };
        match written {
            Ok(0) => return Err(WireError::WriteZero),
            Ok(n) => {
                sent += n;
                fds_sent = true;
            }
            Err(Errno::INTR) => continue,
            Err(e) => return Err(WireError::Io(e)),
        }
    }
    Ok(())
}

fn sendmsg_step(
    fd: BorrowedFd<'_>,
    iov: &[IoSlice<'_>],
    fds: &[BorrowedFd<'_>],
) -> Result<usize, Errno> {
    if fds.is_empty() {
        let mut empty = SendAncillaryBuffer::default();
        return sendmsg(fd, iov, &mut empty, SendFlags::NOSIGNAL);
    }
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_FRAME))];
    let mut cmsg = SendAncillaryBuffer::new(&mut space);
    if !cmsg.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(Errno::NOMEM);
    }
    sendmsg(fd, iov, &mut cmsg, SendFlags::NOSIGNAL)
}

/// Bloklayan tek çerçeve okuması.
pub fn recv_frame<Fd: AsFd>(fd: Fd) -> Result<RawFrame, WireError> {
    let mut reader = FrameReader::new();
    loop {
        match reader.recv_step(fd.as_fd(), RecvFlags::CMSG_CLOEXEC)? {
            Some(frame) => return Ok(frame),
            None => continue,
        }
    }
}

/// Kısmi okuma ve zaman aşımı arasında bayt veya FD kaybetmeyen çerçeve okuyucu.
#[derive(Debug, Default)]
pub struct FrameReader {
    header: [u8; 4],
    header_pos: usize,
    body: Vec<u8>,
    body_target: usize,
    body_pos: usize,
    fds: Vec<OwnedFd>,
    last_timeout: Option<Duration>,
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    fn reset(&mut self) {
        self.header = [0u8; 4];
        self.header_pos = 0;
        self.body.clear();
        self.body_target = 0;
        self.body_pos = 0;
        // Kalan FD'ler drop edilerek kapatılır.
        self.fds.clear();
    }

    /// Belirtilen zaman aşımıyla bir çerçeve okumaya çalışır; süre dolarsa `Ok(None)` döner
    /// ve kısmi durum korunur.
    pub fn recv_with_timeout(
        &mut self,
        stream: &UnixStream,
        timeout: Option<Duration>,
    ) -> Result<Option<RawFrame>, WireError> {
        // Linux'ta SO_RCVTIMEO = 0 sonsuz bekleme anlamına gelir; sıfır sürede DONTWAIT kullan.
        if timeout == Some(Duration::ZERO) {
            return self.recv_step(
                stream.as_fd(),
                RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT,
            );
        }
        let deadline = timeout.map(|d| Instant::now() + d);
        if timeout.is_none() && self.last_timeout.is_some() {
            set_socket_timeout(stream, Timeout::Recv, None)?;
            self.last_timeout = None;
        }
        loop {
            if let Some(dl) = deadline {
                let now = Instant::now();
                if now >= dl {
                    return self.recv_step(
                        stream.as_fd(),
                        RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT,
                    );
                }
                let rem = (dl - now).max(Duration::from_micros(1));
                set_socket_timeout(stream, Timeout::Recv, Some(rem))?;
                self.last_timeout = Some(rem);
            }
            match self.recv_step(stream.as_fd(), RecvFlags::CMSG_CLOEXEC) {
                Ok(Some(frame)) => return Ok(Some(frame)),
                Ok(None) => {
                    if deadline.is_some() {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn recv_step(
        &mut self,
        fd: BorrowedFd<'_>,
        flags: RecvFlags,
    ) -> Result<Option<RawFrame>, WireError> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_FRAME))];

        while self.header_pos < 4 {
            let mut cmsg = RecvAncillaryBuffer::new(&mut space);
            let mut iov = [IoSliceMut::new(&mut self.header[self.header_pos..])];
            let res = match recvmsg(fd, &mut iov, &mut cmsg, flags | RecvFlags::CMSG_CLOEXEC) {
                Ok(r) => r,
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => return Ok(None),
                Err(e) => {
                    self.reset();
                    return Err(WireError::Io(e));
                }
            };
            let mut batch_fds = drain_fds(&mut cmsg);
            if res.flags.contains(ReturnFlags::CTRUNC) {
                drop(batch_fds);
                self.reset();
                return Err(WireError::TruncatedControl);
            }
            if res.bytes == 0 {
                drop(batch_fds);
                self.reset();
                return Err(WireError::Eof);
            }
            if self.fds.len() + batch_fds.len() > MAX_FDS_PER_FRAME {
                let count = self.fds.len() + batch_fds.len();
                drop(batch_fds);
                self.reset();
                return Err(WireError::TooManyFds {
                    count,
                    max: MAX_FDS_PER_FRAME,
                });
            }
            self.fds.append(&mut batch_fds);
            self.header_pos += res.bytes;

            if self.header_pos == 4 {
                let len = u32::from_le_bytes(self.header) as usize;
                if len == 0 {
                    self.reset();
                    return Err(WireError::EmptyFrame);
                }
                if len > MAX_FRAME_BYTES {
                    self.reset();
                    return Err(WireError::FrameTooLarge {
                        len,
                        max: MAX_FRAME_BYTES,
                    });
                }
                self.body_target = len;
                self.body_pos = 0;
                self.body.clear();
            }
        }

        while self.body_pos < self.body_target {
            let remaining = self.body_target - self.body_pos;
            let want = self.body_pos + remaining.min(BODY_CHUNK_BYTES);
            if self.body.len() < want {
                self.body.resize(want, 0);
            }
            let mut cmsg = RecvAncillaryBuffer::new(&mut space);
            let mut iov = [IoSliceMut::new(&mut self.body[self.body_pos..want])];
            let res = match recvmsg(fd, &mut iov, &mut cmsg, flags | RecvFlags::CMSG_CLOEXEC) {
                Ok(r) => r,
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => return Ok(None),
                Err(e) => {
                    self.reset();
                    return Err(WireError::Io(e));
                }
            };
            let mut batch_fds = drain_fds(&mut cmsg);
            if res.flags.contains(ReturnFlags::CTRUNC) {
                drop(batch_fds);
                self.reset();
                return Err(WireError::TruncatedControl);
            }
            if res.bytes == 0 {
                drop(batch_fds);
                self.reset();
                return Err(WireError::Eof);
            }
            if self.fds.len() + batch_fds.len() > MAX_FDS_PER_FRAME {
                let count = self.fds.len() + batch_fds.len();
                drop(batch_fds);
                self.reset();
                return Err(WireError::TooManyFds {
                    count,
                    max: MAX_FDS_PER_FRAME,
                });
            }
            self.fds.append(&mut batch_fds);
            self.body_pos += res.bytes;
        }

        self.body.truncate(self.body_target);
        let payload = std::mem::take(&mut self.body);
        let fds = std::mem::take(&mut self.fds);
        self.header = [0u8; 4];
        self.header_pos = 0;
        self.body_target = 0;
        self.body_pos = 0;
        Ok(Some(RawFrame { payload, fds }))
    }
}

fn drain_fds(cmsg: &mut RecvAncillaryBuffer<'_>) -> Vec<OwnedFd> {
    let mut out = Vec::new();
    for msg in cmsg.drain() {
        if let RecvAncillaryMessage::ScmRights(iter) = msg {
            for fd in iter {
                out.push(fd);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Msgpack kodlama ve çözümleme
// ---------------------------------------------------------------------------

pub(crate) fn v_str(s: &str) -> ValueRef<'_> {
    ValueRef::String(Utf8StringRef::from(s))
}

pub(crate) fn v_u32(v: u32) -> ValueRef<'static> {
    ValueRef::Integer(Integer::from(u64::from(v)))
}

pub(crate) fn v_u64(v: u64) -> ValueRef<'static> {
    ValueRef::Integer(Integer::from(v))
}

pub(crate) fn encode_value_ref(val: &ValueRef<'_>) -> Result<Vec<u8>, WireError> {
    let mut buf = Vec::new();
    rmpv::encode::write_value_ref(&mut buf, val).map_err(|e| WireError::Encode(e.to_string()))?;
    if buf.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge {
            len: buf.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    Ok(buf)
}

fn encode_format(fmt: PixelFormat) -> &'static str {
    match fmt {
        PixelFormat::Rgba8 => "rgba8",
        PixelFormat::Bgra8 => "bgra8",
        PixelFormat::Rgbx8 => "rgbx8",
        PixelFormat::Bgrx8 => "bgrx8",
    }
}

fn encode_alpha(alpha: AlphaMode) -> &'static str {
    match alpha {
        AlphaMode::Opaque => "opaque",
        AlphaMode::Straight => "straight",
        AlphaMode::Premultiplied => "premultiplied",
    }
}

fn v_surface(s: SurfaceRef) -> ValueRef<'static> {
    ValueRef::Array(vec![v_u64(s.id.0), v_u64(s.generation)])
}

pub(crate) fn v_size(s: Size) -> ValueRef<'static> {
    ValueRef::Array(vec![v_u32(s.width), v_u32(s.height)])
}

pub(crate) fn v_layout(l: &PixelLayout) -> ValueRef<'static> {
    ValueRef::Array(vec![
        v_u32(l.width),
        v_u32(l.height),
        v_u32(l.stride),
        v_str(encode_format(l.format)),
        v_str(encode_alpha(l.alpha)),
    ])
}

fn v_lease(l: Lease) -> ValueRef<'static> {
    ValueRef::Array(vec![v_surface(l.owner), v_u32(l.slot), v_u64(l.seq)])
}

pub(crate) fn v_damage(damage: &[PixelRect]) -> Result<ValueRef<'static>, WireError> {
    if damage.len() > MAX_DAMAGE_RECTS {
        return Err(WireError::Encode(format!(
            "çok fazla damage dikdörtgeni: {}",
            damage.len()
        )));
    }
    let items = damage
        .iter()
        .map(|r| {
            ValueRef::Array(vec![
                v_u32(r.x),
                v_u32(r.y),
                v_u32(r.width),
                v_u32(r.height),
            ])
        })
        .collect();
    Ok(ValueRef::Array(items))
}

/// Tuş olayının dört alanı: evdev, keysym, metin, bayraklar.
pub(crate) fn v_key(key: &KeyEvent) -> [ValueRef<'_>; 4] {
    let m = key.modifiers;
    let flags = u32::from(key.pressed)
        | u32::from(key.repeat) << 1
        | u32::from(m.shift) << 2
        | u32::from(m.ctrl) << 3
        | u32::from(m.alt) << 4
        | u32::from(m.logo) << 5;
    [
        v_u32(key.evdev),
        v_str(&key.keysym),
        key.text.as_deref().map_or(ValueRef::Nil, v_str),
        v_u32(flags),
    ]
}

pub(crate) fn decode_key(arr: &[ValueRef<'_>]) -> Result<KeyEvent, WireError> {
    let [evdev, keysym, text, flags] = arr else {
        return Err(WireError::Decode("tuş 4 alan olmalı".into()));
    };
    let flags = expect_u32(flags)?;
    let on = |bit: u32| flags & (1 << bit) != 0;
    Ok(KeyEvent {
        evdev: expect_u32(evdev)?,
        keysym: expect_str(keysym)?.to_owned(),
        text: match text {
            ValueRef::Nil => None,
            other => Some(expect_str(other)?.to_owned()),
        },
        modifiers: Modifiers {
            shift: on(2),
            ctrl: on(3),
            alt: on(4),
            logo: on(5),
        },
        pressed: on(0),
        repeat: on(1),
    })
}

pub(crate) fn v_mods(m: Modifiers) -> ValueRef<'static> {
    v_u32(
        u32::from(m.shift)
            | u32::from(m.ctrl) << 1
            | u32::from(m.alt) << 2
            | u32::from(m.logo) << 3,
    )
}

pub(crate) fn decode_mods(val: &ValueRef<'_>) -> Result<Modifiers, WireError> {
    let f = expect_u32(val)?;
    Ok(Modifiers {
        shift: f & 1 != 0,
        ctrl: f & 2 != 0,
        alt: f & 4 != 0,
        logo: f & 8 != 0,
    })
}

fn pointer_kind_name(kind: PointerKind) -> &'static str {
    match kind {
        PointerKind::Motion => "motion",
        PointerKind::Press => "press",
        PointerKind::Release => "release",
        PointerKind::Leave => "leave",
    }
}

fn decode_pointer_kind(s: &str) -> Result<PointerKind, WireError> {
    match s {
        "motion" => Ok(PointerKind::Motion),
        "press" => Ok(PointerKind::Press),
        "release" => Ok(PointerKind::Release),
        "leave" => Ok(PointerKind::Leave),
        _ => Err(WireError::Decode(format!("bilinmeyen işaretçi türü: {s}"))),
    }
}

pub fn encode_to_server(msg: &ToServer) -> Result<Vec<u8>, WireError> {
    let val = match msg {
        ToServer::Hello { version } => ValueRef::Array(vec![v_str("hello"), v_u32(*version)]),
        ToServer::Configure { layout, slots } => {
            ValueRef::Array(vec![v_str("configure"), v_layout(layout), v_u32(*slots)])
        }
        ToServer::Present { lease, damage } => {
            ValueRef::Array(vec![v_str("present"), v_lease(*lease), v_damage(damage)?])
        }
        ToServer::Message(data) => return encode_client_message(data),
        ToServer::ContentSize(size) => ValueRef::Array(vec![
            v_str("content_size"),
            v_u32(size.width),
            v_u32(size.height),
        ]),
    };
    encode_value_ref(&val)
}

/// Üreticiden oturuma giden `Message` yükünü ek kopya olmadan kodlar.
pub fn encode_client_message(data: &[u8]) -> Result<Vec<u8>, WireError> {
    if data.len() > canvas::MAX_MESSAGE_BYTES {
        return Err(WireError::MessageTooLarge {
            len: data.len(),
            max: canvas::MAX_MESSAGE_BYTES,
        });
    }
    let val = ValueRef::Array(vec![v_str("message"), ValueRef::Binary(data)]);
    encode_value_ref(&val)
}

/// Oturumdan üreticiye giden `Message` yükünü ek kopya olmadan kodlar.
pub fn encode_producer_message(data: &[u8]) -> Result<Vec<u8>, WireError> {
    encode_client_message(data)
}

pub fn encode_to_producer(msg: &ToProducer) -> Result<Vec<u8>, WireError> {
    let val = match msg {
        ToProducer::Welcome { version, surface } => {
            ValueRef::Array(vec![v_str("welcome"), v_u32(*version), v_surface(*surface)])
        }
        ToProducer::Buffers { layout, slots } => {
            ValueRef::Array(vec![v_str("buffers"), v_layout(layout), v_u32(*slots)])
        }
        ToProducer::Release { lease } => ValueRef::Array(vec![v_str("release"), v_lease(*lease)]),
        ToProducer::Resized { size, scale } => {
            ValueRef::Array(vec![v_str("resized"), v_size(*size), ValueRef::F64(*scale)])
        }
        ToProducer::Visible(v) => ValueRef::Array(vec![v_str("visible"), ValueRef::Boolean(*v)]),
        ToProducer::Message(data) => return encode_producer_message(data),
        ToProducer::Viewport(vp) => ValueRef::Array(vec![
            v_str("viewport"),
            ValueRef::F32(vp.scroll_x),
            ValueRef::F32(vp.scroll_y),
            ValueRef::F32(vp.zoom),
            v_size(vp.size),
        ]),
        ToProducer::Click { u, v, button } => ValueRef::Array(vec![
            v_str("click"),
            ValueRef::F32(*u),
            ValueRef::F32(*v),
            v_u32(*button),
        ]),
        ToProducer::Key(key) => {
            let mut items = vec![v_str("key")];
            items.extend(v_key(key));
            ValueRef::Array(items)
        }
        ToProducer::Pointer(p) => ValueRef::Array(vec![
            v_str("pointer"),
            v_str(pointer_kind_name(p.kind)),
            ValueRef::F32(p.x),
            ValueRef::F32(p.y),
            v_u32(p.button),
            v_mods(p.mods),
        ]),
        ToProducer::Scroll(s) => ValueRef::Array(vec![
            v_str("scroll"),
            ValueRef::F32(s.x),
            ValueRef::F32(s.y),
            ValueRef::F32(s.dx),
            ValueRef::F32(s.dy),
            v_mods(s.mods),
        ]),
        ToProducer::Focus(f) => ValueRef::Array(vec![v_str("focus"), ValueRef::Boolean(*f)]),
        ToProducer::Closed => ValueRef::Array(vec![v_str("closed")]),
    };
    encode_value_ref(&val)
}

pub(crate) fn read_root(bytes: &[u8]) -> Result<ValueRef<'_>, WireError> {
    if bytes.is_empty() {
        return Err(WireError::EmptyFrame);
    }
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge {
            len: bytes.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    let mut cursor = Cursor::new(bytes);
    let val = rmpv::decode::read_value_ref_with_max_depth(&mut cursor, MAX_DECODE_DEPTH)
        .map_err(|e| WireError::Decode(e.to_string()))?;
    if cursor.position() as usize != bytes.len() {
        return Err(WireError::Decode(
            "çerçeve sonunda beklenmeyen baytlar".into(),
        ));
    }
    Ok(val)
}

pub(crate) fn expect_array<'a>(
    val: &'a ValueRef<'a>,
    expected_len: usize,
) -> Result<&'a [ValueRef<'a>], WireError> {
    let arr = val
        .as_array()
        .ok_or_else(|| WireError::Decode("dizi bekleniyordu".into()))?;
    if arr.len() != expected_len {
        return Err(WireError::Decode(format!(
            "beklenen dizi uzunluğu {expected_len}, gerçek {}",
            arr.len()
        )));
    }
    Ok(arr)
}

pub(crate) fn expect_str<'a>(val: &'a ValueRef<'a>) -> Result<&'a str, WireError> {
    match val {
        ValueRef::String(s) => s
            .as_str()
            .ok_or_else(|| WireError::Decode("geçersiz UTF-8 string".into())),
        _ => Err(WireError::Decode("UTF-8 string bekleniyordu".into())),
    }
}

pub(crate) fn expect_u64(val: &ValueRef<'_>) -> Result<u64, WireError> {
    val.as_u64()
        .ok_or_else(|| WireError::Decode("u64 bekleniyordu".into()))
}

pub(crate) fn expect_u32(val: &ValueRef<'_>) -> Result<u32, WireError> {
    u32::try_from(expect_u64(val)?).map_err(|_| WireError::Decode("u32 taşması".into()))
}

pub(crate) fn expect_bool(val: &ValueRef<'_>) -> Result<bool, WireError> {
    match val {
        ValueRef::Boolean(b) => Ok(*b),
        _ => Err(WireError::Decode("bool bekleniyordu".into())),
    }
}

pub(crate) fn expect_f32(val: &ValueRef<'_>) -> Result<f32, WireError> {
    match val {
        ValueRef::F32(v) => Ok(*v),
        _ => Err(WireError::Decode("f32 bekleniyordu".into())),
    }
}

pub(crate) fn expect_f64(val: &ValueRef<'_>) -> Result<f64, WireError> {
    match val {
        ValueRef::F64(v) => Ok(*v),
        ValueRef::F32(v) => Ok(f64::from(*v)),
        _ => Err(WireError::Decode("f64 bekleniyordu".into())),
    }
}

fn expect_bin<'a>(val: &'a ValueRef<'a>) -> Result<&'a [u8], WireError> {
    match val {
        ValueRef::Binary(b) => {
            if b.len() > canvas::MAX_MESSAGE_BYTES {
                return Err(WireError::MessageTooLarge {
                    len: b.len(),
                    max: canvas::MAX_MESSAGE_BYTES,
                });
            }
            Ok(b)
        }
        _ => Err(WireError::Decode("binary bekleniyordu".into())),
    }
}

fn decode_format(s: &str) -> Result<PixelFormat, WireError> {
    match s {
        "rgba8" => Ok(PixelFormat::Rgba8),
        "bgra8" => Ok(PixelFormat::Bgra8),
        "rgbx8" => Ok(PixelFormat::Rgbx8),
        "bgrx8" => Ok(PixelFormat::Bgrx8),
        _ => Err(WireError::Decode(format!("bilinmeyen PixelFormat: {s}"))),
    }
}

fn decode_alpha(s: &str) -> Result<AlphaMode, WireError> {
    match s {
        "opaque" => Ok(AlphaMode::Opaque),
        "straight" => Ok(AlphaMode::Straight),
        "premultiplied" => Ok(AlphaMode::Premultiplied),
        _ => Err(WireError::Decode(format!("bilinmeyen AlphaMode: {s}"))),
    }
}

fn decode_surface(val: &ValueRef<'_>) -> Result<SurfaceRef, WireError> {
    let a = expect_array(val, 2)?;
    Ok(SurfaceRef {
        id: SurfaceId(expect_u64(&a[0])?),
        generation: expect_u64(&a[1])?,
    })
}

pub(crate) fn decode_size(val: &ValueRef<'_>) -> Result<Size, WireError> {
    let a = expect_array(val, 2)?;
    Ok(Size {
        width: expect_u32(&a[0])?,
        height: expect_u32(&a[1])?,
    })
}

pub(crate) fn decode_layout(val: &ValueRef<'_>) -> Result<PixelLayout, WireError> {
    let a = expect_array(val, 5)?;
    Ok(PixelLayout {
        width: expect_u32(&a[0])?,
        height: expect_u32(&a[1])?,
        stride: expect_u32(&a[2])?,
        format: decode_format(expect_str(&a[3])?)?,
        alpha: decode_alpha(expect_str(&a[4])?)?,
    })
}

fn decode_lease(val: &ValueRef<'_>) -> Result<Lease, WireError> {
    let a = expect_array(val, 3)?;
    Ok(Lease {
        owner: decode_surface(&a[0])?,
        slot: expect_u32(&a[1])?,
        seq: expect_u64(&a[2])?,
    })
}

pub(crate) fn decode_damage(val: &ValueRef<'_>) -> Result<Vec<PixelRect>, WireError> {
    let arr = val
        .as_array()
        .ok_or_else(|| WireError::Decode("damage dizisi bekleniyordu".into()))?;
    if arr.len() > MAX_DAMAGE_RECTS {
        return Err(WireError::Decode(format!(
            "çok fazla damage dikdörtgeni: {}",
            arr.len()
        )));
    }
    let mut rects = Vec::with_capacity(arr.len());
    for item in arr {
        let a = expect_array(item, 4)?;
        rects.push(PixelRect {
            x: expect_u32(&a[0])?,
            y: expect_u32(&a[1])?,
            width: expect_u32(&a[2])?,
            height: expect_u32(&a[3])?,
        });
    }
    Ok(rects)
}

pub fn decode_to_server(bytes: &[u8]) -> Result<ToServer, WireError> {
    let root = read_root(bytes)?;
    let arr = root
        .as_array()
        .ok_or_else(|| WireError::Decode("mesaj dizisi bekleniyordu".into()))?;
    let tag = expect_str(
        arr.first()
            .ok_or_else(|| WireError::Decode("boş mesaj dizisi".into()))?,
    )?;
    match tag {
        "hello" => {
            if arr.len() != 2 {
                return Err(WireError::Decode("hello 2 öğe olmalı".into()));
            }
            Ok(ToServer::Hello {
                version: expect_u32(&arr[1])?,
            })
        }
        "configure" => {
            if arr.len() != 3 {
                return Err(WireError::Decode("configure 3 öğe olmalı".into()));
            }
            Ok(ToServer::Configure {
                layout: decode_layout(&arr[1])?,
                slots: expect_u32(&arr[2])?,
            })
        }
        "present" => {
            if arr.len() != 3 {
                return Err(WireError::Decode("present 3 öğe olmalı".into()));
            }
            Ok(ToServer::Present {
                lease: decode_lease(&arr[1])?,
                damage: decode_damage(&arr[2])?,
            })
        }
        "message" => {
            if arr.len() != 2 {
                return Err(WireError::Decode("message 2 öğe olmalı".into()));
            }
            Ok(ToServer::Message(expect_bin(&arr[1])?.to_vec()))
        }
        "content_size" => {
            if arr.len() != 3 {
                return Err(WireError::Decode("content_size 3 öğe olmalı".into()));
            }
            Ok(ToServer::ContentSize(Size {
                width: expect_u32(&arr[1])?,
                height: expect_u32(&arr[2])?,
            }))
        }
        other => Err(WireError::Decode(format!(
            "bilinmeyen istemci etiketi: {other}"
        ))),
    }
}

pub fn decode_to_producer(bytes: &[u8]) -> Result<ToProducer, WireError> {
    let root = read_root(bytes)?;
    let arr = root
        .as_array()
        .ok_or_else(|| WireError::Decode("mesaj dizisi bekleniyordu".into()))?;
    let tag = expect_str(
        arr.first()
            .ok_or_else(|| WireError::Decode("boş mesaj dizisi".into()))?,
    )?;
    match tag {
        "welcome" => {
            if arr.len() != 3 {
                return Err(WireError::Decode("welcome 3 öğe olmalı".into()));
            }
            Ok(ToProducer::Welcome {
                version: expect_u32(&arr[1])?,
                surface: decode_surface(&arr[2])?,
            })
        }
        "buffers" => {
            if arr.len() != 3 {
                return Err(WireError::Decode("buffers 3 öğe olmalı".into()));
            }
            Ok(ToProducer::Buffers {
                layout: decode_layout(&arr[1])?,
                slots: expect_u32(&arr[2])?,
            })
        }
        "release" => {
            if arr.len() != 2 {
                return Err(WireError::Decode("release 2 öğe olmalı".into()));
            }
            Ok(ToProducer::Release {
                lease: decode_lease(&arr[1])?,
            })
        }
        "resized" => {
            if arr.len() != 3 {
                return Err(WireError::Decode("resized 3 öğe olmalı".into()));
            }
            Ok(ToProducer::Resized {
                size: decode_size(&arr[1])?,
                scale: expect_f64(&arr[2])?,
            })
        }
        "visible" => {
            if arr.len() != 2 {
                return Err(WireError::Decode("visible 2 öğe olmalı".into()));
            }
            Ok(ToProducer::Visible(expect_bool(&arr[1])?))
        }
        "message" => {
            if arr.len() != 2 {
                return Err(WireError::Decode("message 2 öğe olmalı".into()));
            }
            Ok(ToProducer::Message(expect_bin(&arr[1])?.to_vec()))
        }
        "viewport" => {
            if arr.len() != 5 {
                return Err(WireError::Decode("viewport 5 öğe olmalı".into()));
            }
            Ok(ToProducer::Viewport(Viewport {
                scroll_x: expect_f32(&arr[1])?,
                scroll_y: expect_f32(&arr[2])?,
                zoom: expect_f32(&arr[3])?,
                size: decode_size(&arr[4])?,
            }))
        }
        "click" => {
            if arr.len() != 4 {
                return Err(WireError::Decode("click 4 öğe olmalı".into()));
            }
            Ok(ToProducer::Click {
                u: expect_f32(&arr[1])?,
                v: expect_f32(&arr[2])?,
                button: expect_u32(&arr[3])?,
            })
        }
        "key" => {
            if arr.len() != 5 {
                return Err(WireError::Decode("key 5 öğe olmalı".into()));
            }
            Ok(ToProducer::Key(decode_key(&arr[1..])?))
        }
        "pointer" => {
            if arr.len() != 6 {
                return Err(WireError::Decode("pointer 6 öğe olmalı".into()));
            }
            Ok(ToProducer::Pointer(Pointer {
                kind: decode_pointer_kind(expect_str(&arr[1])?)?,
                x: expect_f32(&arr[2])?,
                y: expect_f32(&arr[3])?,
                button: expect_u32(&arr[4])?,
                mods: decode_mods(&arr[5])?,
            }))
        }
        "scroll" => {
            if arr.len() != 6 {
                return Err(WireError::Decode("scroll 6 öğe olmalı".into()));
            }
            Ok(ToProducer::Scroll(Scroll {
                x: expect_f32(&arr[1])?,
                y: expect_f32(&arr[2])?,
                dx: expect_f32(&arr[3])?,
                dy: expect_f32(&arr[4])?,
                mods: decode_mods(&arr[5])?,
            }))
        }
        "focus" => {
            if arr.len() != 2 {
                return Err(WireError::Decode("focus 2 öğe olmalı".into()));
            }
            Ok(ToProducer::Focus(expect_bool(&arr[1])?))
        }
        "closed" => {
            if arr.len() != 1 {
                return Err(WireError::Decode("closed 1 öğe olmalı".into()));
            }
            Ok(ToProducer::Closed)
        }
        other => Err(WireError::Decode(format!(
            "bilinmeyen sunucu etiketi: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::BorrowedFd;
    use std::sync::mpsc;
    use std::thread;

    fn read_retry(mut rx: &UnixStream, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            match rx.read(buf) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }

    fn assert_peer_alive_then_read(rx: &UnixStream, received_fd: BorrowedFd<'_>, label: &str) {
        let mut writer = UnixStream::from(received_fd.try_clone_to_owned().unwrap());
        writer.write_all(b"k").unwrap();
        drop(writer);
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = [0u8; 1];
        let n = read_retry(rx, &mut buf).unwrap_or_else(|e| panic!("{label}: okuma hatası: {e}"));
        assert_eq!(n, 1, "{label}: gönderilen FD beklenenden erken kapandı");
        assert_eq!(buf, *b"k", "{label}: yanlış FD içeriği");
    }

    fn assert_peer_closed(rx: &UnixStream, label: &str) {
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = [0u8; 1];
        match read_retry(rx, &mut buf) {
            Ok(0) => {}
            Ok(n) => panic!("{label}: beklenmeyen {n} bayt"),
            Err(e) => panic!("{label}: FD kapatılmadı (EOF gelmedi): {e}"),
        }
    }

    #[test]
    fn encode_decode_roundtrip() {
        let sref = SurfaceRef {
            id: SurfaceId(7),
            generation: 3,
        };
        let layout = PixelLayout {
            width: 320,
            height: 240,
            stride: 320 * 4 + 16,
            format: PixelFormat::Rgba8,
            alpha: AlphaMode::Premultiplied,
        };
        let lease = Lease {
            owner: sref,
            slot: 2,
            seq: 99,
        };
        let damage = vec![PixelRect {
            x: 1,
            y: 2,
            width: 10,
            height: 20,
        }];

        let b = encode_to_server(&ToServer::Hello { version: 1 }).unwrap();
        assert!(matches!(
            decode_to_server(&b).unwrap(),
            ToServer::Hello { version: 1 }
        ));

        let b = encode_to_server(&ToServer::Configure { layout, slots: 3 }).unwrap();
        match decode_to_server(&b).unwrap() {
            ToServer::Configure {
                layout: l,
                slots: 3,
            } => assert_eq!(l, layout),
            other => panic!("unexpected: {other:?}"),
        }

        let b = encode_to_server(&ToServer::Present {
            lease,
            damage: damage.clone(),
        })
        .unwrap();
        match decode_to_server(&b).unwrap() {
            ToServer::Present {
                lease: l,
                damage: d,
            } => {
                assert_eq!(l, lease);
                assert_eq!(d, damage);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let b = encode_to_server(&ToServer::Message(vec![9, 8, 7])).unwrap();
        match decode_to_server(&b).unwrap() {
            ToServer::Message(data) => assert_eq!(data, vec![9, 8, 7]),
            other => panic!("unexpected: {other:?}"),
        }

        let b = encode_to_server(&ToServer::ContentSize(Size {
            width: 800,
            height: 600,
        }))
        .unwrap();
        match decode_to_server(&b).unwrap() {
            ToServer::ContentSize(s) => {
                assert_eq!(
                    s,
                    Size {
                        width: 800,
                        height: 600
                    }
                );
            }
            other => panic!("unexpected: {other:?}"),
        }

        let vp = Viewport {
            scroll_x: 1.5,
            scroll_y: -2.25,
            zoom: 2.0,
            size: Size {
                width: 100,
                height: 200,
            },
        };
        for msg in [
            ToProducer::Welcome {
                version: 1,
                surface: sref,
            },
            ToProducer::Buffers { layout, slots: 2 },
            ToProducer::Release { lease },
            ToProducer::Resized {
                size: Size {
                    width: 640,
                    height: 480,
                },
                scale: 1.5,
            },
            ToProducer::Visible(false),
            ToProducer::Message(vec![1, 2, 3, 4]),
            ToProducer::Viewport(vp),
            ToProducer::Key(KeyEvent {
                evdev: 108,
                keysym: "Down".to_owned(),
                text: None,
                modifiers: Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
                pressed: true,
                repeat: true,
            }),
            ToProducer::Click {
                u: 0.25,
                v: 0.75,
                button: 1,
            },
            ToProducer::Closed,
        ] {
            let encoded = encode_to_producer(&msg).unwrap();
            let decoded = decode_to_producer(&encoded).unwrap();
            assert_eq!(format!("{decoded:?}"), format!("{msg:?}"));
        }
    }

    #[test]
    fn reject_malformed_and_oversized_frames() {
        assert!(decode_to_server(&[]).is_err());
        assert!(decode_to_server(&[0xC1]).is_err());
        let mut with_trailing = encode_to_server(&ToServer::Hello { version: 1 }).unwrap();
        with_trailing.push(0x00);
        assert!(decode_to_server(&with_trailing).is_err());

        // Derin iç içe dizi: stack taşması olmadan reddedilmeli.
        let deep = vec![0x91u8; 64];
        assert!(decode_to_server(&deep).is_err());

        // MAX_FRAME_BYTES + 1 çerçeve uzunluğu gövde okunmadan reddedilmeli.
        let (mut tx, rx) = UnixStream::pair().unwrap();
        let hdr = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes();
        tx.write_all(&hdr).unwrap();
        assert!(matches!(
            recv_frame(&rx),
            Err(WireError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn fds_match_exact_messages_and_excess_fds_closed() {
        let (mut tx, rx) = UnixStream::pair().unwrap();
        let (probe_a_tx, probe_a_rx) = UnixStream::pair().unwrap();
        let (probe_b_tx, probe_b_rx) = UnixStream::pair().unwrap();
        let sender = thread::spawn(move || {
            send_frame(&tx, b"one", &[probe_a_tx.as_fd()]).unwrap();
            drop(probe_a_tx);
            send_frame(&tx, b"two", &[]).unwrap();
            // 1 baytlık kısmi başlık yazımı + FD
            let len_bytes = (5u32).to_le_bytes();
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut cmsg = SendAncillaryBuffer::new(&mut space);
            let fds = [probe_b_tx.as_fd()];
            assert!(cmsg.push(SendAncillaryMessage::ScmRights(&fds)));
            let iov = [IoSlice::new(&len_bytes[..1])];
            assert_eq!(
                sendmsg(&tx, &iov, &mut cmsg, SendFlags::NOSIGNAL).unwrap(),
                1
            );
            drop(probe_b_tx);
            tx.write_all(&len_bytes[1..]).unwrap();
            tx.write_all(b"three").unwrap();
        });

        let mut reader = FrameReader::new();
        let f1 = reader
            .recv_with_timeout(&rx, Some(Duration::from_secs(2)))
            .unwrap()
            .unwrap();
        assert_eq!(f1.payload, b"one");
        assert_eq!(f1.fds.len(), 1);
        assert_peer_alive_then_read(&probe_a_rx, f1.fds[0].as_fd(), "f1");
        drop(f1);
        assert_peer_closed(&probe_a_rx, "f1");

        let f2 = reader
            .recv_with_timeout(&rx, Some(Duration::from_secs(2)))
            .unwrap()
            .unwrap();
        assert_eq!(f2.payload, b"two");
        assert!(f2.fds.is_empty());

        let f3 = reader
            .recv_with_timeout(&rx, Some(Duration::from_secs(2)))
            .unwrap()
            .unwrap();
        assert_eq!(f3.payload, b"three");
        assert_eq!(f3.fds.len(), 1);
        assert_peer_alive_then_read(&probe_b_rx, f3.fds[0].as_fd(), "f3");
        drop(f3);
        assert_peer_closed(&probe_b_rx, "f3");
        sender.join().unwrap();

        // Beklenmeyen FD'ler drop ile kapatılmalı: her gönderilen ucun okuma ucunda EOF.
        let (tx2, rx2) = UnixStream::pair().unwrap();
        let (probe_tx_ch, probe_rx_ch) = mpsc::sync_channel(4);
        let sender2 = thread::spawn(move || {
            for _ in 0..80 {
                let (extra_tx, extra_rx) = UnixStream::pair().unwrap();
                send_frame(&tx2, b"x", &[extra_tx.as_fd()]).unwrap();
                drop(extra_tx);
                probe_tx_ch.send(extra_rx).unwrap();
            }
        });
        for i in 0..80 {
            let extra_rx = probe_rx_ch.recv().unwrap();
            let frame = recv_frame(&rx2).unwrap();
            assert_eq!(frame.fds.len(), 1);
            assert_peer_alive_then_read(&extra_rx, frame.fds[0].as_fd(), &format!("extra-{i}"));
            assert!(expect_no_fds(frame).is_err());
            assert_peer_closed(&extra_rx, &format!("extra-{i}"));
        }
        sender2.join().unwrap();

        // take_exact_fds uyuşmazlığında da tüm FD'ler kapatılmalı.
        let (tx3, rx3) = UnixStream::pair().unwrap();
        let (mismatch_tx, mismatch_rx) = UnixStream::pair().unwrap();
        send_frame(&tx3, b"m", &[mismatch_tx.as_fd()]).unwrap();
        drop(mismatch_tx);
        let frame = recv_frame(&rx3).unwrap();
        assert_eq!(frame.fds.len(), 1);
        assert_peer_alive_then_read(&mismatch_rx, frame.fds[0].as_fd(), "mismatch");
        assert!(take_exact_fds(frame, 2).is_err());
        assert_peer_closed(&mismatch_rx, "mismatch");

        // FrameTooLarge hatasında başlığa iliştirilen FD kapatılmalı.
        let (tx4, rx4) = UnixStream::pair().unwrap();
        let (large_tx, large_rx) = UnixStream::pair().unwrap();
        let hdr = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut cmsg = SendAncillaryBuffer::new(&mut space);
        let fds = [large_tx.as_fd()];
        assert!(cmsg.push(SendAncillaryMessage::ScmRights(&fds)));
        let iov = [IoSlice::new(&hdr)];
        assert_eq!(
            sendmsg(&tx4, &iov, &mut cmsg, SendFlags::NOSIGNAL).unwrap(),
            hdr.len()
        );
        drop(large_tx);
        assert!(matches!(
            recv_frame(&rx4),
            Err(WireError::FrameTooLarge { .. })
        ));
        assert_peer_closed(&large_rx, "too-large");
    }
}
