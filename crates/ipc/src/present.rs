//! nvgui-present <-> kalıcı oturum. Yalnızca bitmiş sahne ve girdi taşınır.

use crate::shm::{self, MAX_SLOTS, ShmError, ShmRegion};
use crate::transfer::{CHUNK, Wire};
use crate::wire::{
    self, WireError, decode_damage, decode_key, decode_layout, decode_mods, decode_size,
    encode_value_ref, expect_bool, expect_f32, expect_f64, expect_str, expect_u32, expect_u64,
    read_root, v_damage, v_key, v_layout, v_mods, v_size, v_str, v_u32, v_u64,
};
use nvgui_core::clipboard::supported;
use nvgui_core::{
    frame::PixelLayout,
    geometry::{PixelRect, Point, Size},
    input::{PlatformEvent, PointerEvent},
};
use rmpv::ValueRef;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::net::sockopt::{Timeout, set_socket_timeout, socket_peercred};
use rustix::process::getuid;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use thiserror::Error;

/// Bilinmeyen ileti bağlantıyı keser; her yeni ileti sürümü artırır.
/// v2: `ime_allowed`, v3: `fullscreen`, v4: `modifiers`, v5: pano ve dosya bırakma.
pub const PRESENT_VERSION: u32 = 5;

/// Presenter okumayı bıraktıysa sunucuyu bundan uzun bekletemez.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Yazma zaman aşımı (`WRITE_TIMEOUT`): karşı uç okumayı bırakmışsa çerçeve yarım kalabilir.
pub fn is_write_timeout(err: &WireError) -> bool {
    matches!(err, WireError::Io(rustix::io::Errno::AGAIN))
}

/// `connection` her bağlantıda artar; kopan bağlantının slotları geçersizdir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputLease {
    pub connection: u64,
    pub slot: u32,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToServer {
    Data(Wire),
    Attach {
        version: u32,
        size: Size,
        scale: f64,
    },
    Input(PlatformEvent),
    /// Pencerenin bulunduğu masaüstünün XKB keymap'i.
    Keymap(String),
    LayoutGroup(u32),
    /// Presenter slotu okumayı bitirdi; sunucu slotu ancak şimdi yazabilir.
    Release(OutputLease),
    /// Kare gösterildi; gömülü istemcilerin ritmi buna bağlanır.
    FrameDone,
    Detach,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToPresenter {
    Data(Wire),
    Attached {
        version: u32,
        connection: u64,
    },
    /// `slots` adet memfd ile gelir; resize sonrası yeniden gönderilir.
    Buffers {
        layout: PixelLayout,
        slots: u32,
    },
    /// Tamponların ilk karesinde `damage` tüm yüzeydir.
    Frame {
        lease: OutputLease,
        damage: Vec<PixelRect>,
    },
    Title(String),
    /// CSS imleç adı; `None` gizli.
    Cursor(Option<String>),
    ImeAllowed(bool),
    /// `None`: durumu tersine çevir.
    Fullscreen(Option<bool>),
    /// Oturumu başka bir pencere devraldı ya da sürüm uyuşmuyor.
    Refused {
        reason: String,
    },
    /// Oturum bitti.
    Closed,
}

fn arr(items: Vec<ValueRef<'_>>) -> ValueRef<'_> {
    ValueRef::Array(items)
}

fn encode_data(wire: &Wire) -> ValueRef<'_> {
    use ValueRef::{Binary, Boolean, F32};
    match wire {
        Wire::Offer(seq, mimes) => arr(vec![
            v_str("data_offer"),
            v_u64(*seq),
            arr(mimes.iter().map(|m| v_str(m)).collect()),
        ]),
        Wire::Read { req, seq, mime } => arr(vec![
            v_str("data_read"),
            v_u64(*req),
            v_u64(*seq),
            v_str(mime),
        ]),
        Wire::Drop { req } => arr(vec![v_str("data_drop"), v_u64(*req)]),
        Wire::Chunk { req, bytes, last } => arr(vec![
            v_str("data_chunk"),
            v_u64(*req),
            Binary(bytes),
            Boolean(*last),
        ]),
        Wire::Ack(req) => arr(vec![v_str("data_ack"), v_u64(*req)]),
        Wire::Abort(req) => arr(vec![v_str("data_abort"), v_u64(*req)]),
        Wire::Drag(id, p) => arr(vec![v_str("data_drag"), v_u64(*id), F32(p.x), F32(p.y)]),
        Wire::Accept(id, yes) => arr(vec![v_str("data_accept"), v_u64(*id), Boolean(*yes)]),
        Wire::Leave => arr(vec![v_str("data_leave")]),
        Wire::RemoteDrop => arr(vec![v_str("data_remote_drop")]),
    }
}

/// `None`: ileti pano iletisi değil.
fn decode_data(root: &ValueRef<'_>) -> Result<Option<Wire>, WireError> {
    let Some((tag, args)) = root.as_array().and_then(|a| a.split_first()) else {
        return Ok(None);
    };
    let mime = |v: &ValueRef<'_>| -> Result<String, WireError> {
        let mime = expect_str(v)?;
        if !supported(mime) {
            return Err(WireError::Decode("geçersiz pano türü".into()));
        }
        Ok(mime.to_owned())
    };
    Ok(Some(match (expect_str(tag)?, args) {
        ("data_offer", [seq, ValueRef::Array(list)]) if list.len() <= 16 => Wire::Offer(
            expect_u64(seq)?,
            list.iter().map(mime).collect::<Result<_, _>>()?,
        ),
        ("data_read", [req, seq, m]) => Wire::Read {
            req: expect_u64(req)?,
            seq: expect_u64(seq)?,
            mime: mime(m)?,
        },
        ("data_drop", [req]) => Wire::Drop {
            req: expect_u64(req)?,
        },
        ("data_chunk", [req, ValueRef::Binary(bytes), last]) if bytes.len() <= CHUNK => {
            Wire::Chunk {
                req: expect_u64(req)?,
                bytes: bytes.to_vec(),
                last: expect_bool(last)?,
            }
        }
        ("data_ack", [req]) => Wire::Ack(expect_u64(req)?),
        ("data_abort", [req]) => Wire::Abort(expect_u64(req)?),
        ("data_drag", [id, x, y]) => Wire::Drag(
            expect_u64(id)?,
            Point {
                x: expect_f32(x)?,
                y: expect_f32(y)?,
            },
        ),
        ("data_accept", [id, yes]) => Wire::Accept(expect_u64(id)?, expect_bool(yes)?),
        ("data_leave", []) => Wire::Leave,
        ("data_remote_drop", []) => Wire::RemoteDrop,
        (other, _) if other.starts_with("data_") => {
            return Err(WireError::Decode(format!("bozuk pano iletisi: {other}")));
        }
        _ => return Ok(None),
    }))
}

fn v_lease(l: OutputLease) -> ValueRef<'static> {
    arr(vec![v_u64(l.connection), v_u32(l.slot), v_u64(l.seq)])
}

fn decode_lease(val: &ValueRef<'_>) -> Result<OutputLease, WireError> {
    let a = wire::expect_array(val, 3)?;
    Ok(OutputLease {
        connection: expect_u64(&a[0])?,
        slot: expect_u32(&a[1])?,
        seq: expect_u64(&a[2])?,
    })
}

pub fn encode_to_server(msg: &ToServer) -> Result<Vec<u8>, WireError> {
    let val = match msg {
        ToServer::Data(data) => encode_data(data),
        ToServer::Attach {
            version,
            size,
            scale,
        } => arr(vec![
            v_str("attach"),
            v_u32(*version),
            v_size(*size),
            ValueRef::F64(*scale),
        ]),
        ToServer::Input(event) => match event {
            PlatformEvent::Key(key) => {
                let mut items = vec![v_str("key")];
                items.extend(v_key(key));
                arr(items)
            }
            PlatformEvent::Pointer(PointerEvent::Motion { position }) => arr(vec![
                v_str("motion"),
                ValueRef::F32(position.x),
                ValueRef::F32(position.y),
            ]),
            PlatformEvent::Pointer(PointerEvent::Button { button, pressed }) => arr(vec![
                v_str("button"),
                v_u32(*button),
                ValueRef::Boolean(*pressed),
            ]),
            PlatformEvent::Pointer(PointerEvent::Scroll { dx, dy }) => arr(vec![
                v_str("scroll"),
                ValueRef::F32(*dx),
                ValueRef::F32(*dy),
            ]),
            PlatformEvent::Pointer(PointerEvent::Leave) => arr(vec![v_str("leave")]),
            PlatformEvent::Modifiers(mods) => arr(vec![v_str("modifiers"), v_mods(*mods)]),
            PlatformEvent::Focus(on) => arr(vec![v_str("focus"), ValueRef::Boolean(*on)]),
            PlatformEvent::Resize { size, scale } => {
                arr(vec![v_str("resize"), v_size(*size), ValueRef::F64(*scale)])
            }
            PlatformEvent::ImeCommit(text) => arr(vec![v_str("ime"), v_str(text)]),
            PlatformEvent::CloseRequested => arr(vec![v_str("close_requested")]),
        },
        ToServer::Keymap(text) => arr(vec![v_str("keymap"), v_str(text)]),
        ToServer::LayoutGroup(group) => arr(vec![v_str("layout_group"), v_u32(*group)]),
        ToServer::Release(lease) => arr(vec![v_str("release"), v_lease(*lease)]),
        ToServer::FrameDone => arr(vec![v_str("frame_done")]),
        ToServer::Detach => arr(vec![v_str("detach")]),
    };
    encode_value_ref(&val)
}

pub fn encode_to_presenter(msg: &ToPresenter) -> Result<Vec<u8>, WireError> {
    let val = match msg {
        ToPresenter::Data(data) => encode_data(data),
        ToPresenter::Attached {
            version,
            connection,
        } => arr(vec![v_str("attached"), v_u32(*version), v_u64(*connection)]),
        ToPresenter::Buffers { layout, slots } => {
            arr(vec![v_str("buffers"), v_layout(layout), v_u32(*slots)])
        }
        ToPresenter::Frame { lease, damage } => {
            arr(vec![v_str("frame"), v_lease(*lease), v_damage(damage)?])
        }
        ToPresenter::Title(title) => arr(vec![v_str("title"), v_str(title)]),
        ToPresenter::Cursor(name) => arr(vec![
            v_str("cursor"),
            name.as_deref().map_or(ValueRef::Nil, v_str),
        ]),
        ToPresenter::ImeAllowed(on) => arr(vec![v_str("ime_allowed"), ValueRef::Boolean(*on)]),
        ToPresenter::Fullscreen(on) => arr(vec![
            v_str("fullscreen"),
            on.map_or(ValueRef::Nil, ValueRef::Boolean),
        ]),
        ToPresenter::Refused { reason } => arr(vec![v_str("refused"), v_str(reason)]),
        ToPresenter::Closed => arr(vec![v_str("closed")]),
    };
    encode_value_ref(&val)
}

/// Etiketi ve alanları ayırır; alan sayısını doğrular.
fn split<'a>(
    root: &'a ValueRef<'a>,
    arity: impl Fn(&str) -> Option<usize>,
) -> Result<(&'a str, &'a [ValueRef<'a>]), WireError> {
    let items = root
        .as_array()
        .ok_or_else(|| WireError::Decode("dizi bekleniyordu".into()))?;
    let (tag, rest) = items
        .split_first()
        .ok_or_else(|| WireError::Decode("boş mesaj".into()))?;
    let tag = expect_str(tag)?;
    match arity(tag) {
        Some(n) if n == rest.len() => Ok((tag, rest)),
        Some(n) => Err(WireError::Decode(format!(
            "{tag}: {n} alan beklenirken {} geldi",
            rest.len()
        ))),
        None => Err(WireError::Decode(format!("bilinmeyen etiket: {tag}"))),
    }
}

pub fn decode_to_server(bytes: &[u8]) -> Result<ToServer, WireError> {
    let root = read_root(bytes)?;
    if let Some(data) = decode_data(&root)? {
        return Ok(ToServer::Data(data));
    }
    let (tag, f) = split(&root, |tag| {
        Some(match tag {
            "attach" => 3,
            "key" => 4,
            "motion" | "button" | "scroll" | "resize" => 2,
            "focus" | "modifiers" | "ime" | "keymap" | "layout_group" | "release" => 1,
            "leave" | "close_requested" | "frame_done" | "detach" => 0,
            _ => return None,
        })
    })?;
    let pointer = |ev| ToServer::Input(PlatformEvent::Pointer(ev));
    Ok(match tag {
        "attach" => ToServer::Attach {
            version: expect_u32(&f[0])?,
            size: decode_size(&f[1])?,
            scale: expect_f64(&f[2])?,
        },
        "key" => ToServer::Input(PlatformEvent::Key(decode_key(f)?)),
        "motion" => pointer(PointerEvent::Motion {
            position: Point {
                x: expect_f32(&f[0])?,
                y: expect_f32(&f[1])?,
            },
        }),
        "button" => pointer(PointerEvent::Button {
            button: expect_u32(&f[0])?,
            pressed: expect_bool(&f[1])?,
        }),
        "scroll" => pointer(PointerEvent::Scroll {
            dx: expect_f32(&f[0])?,
            dy: expect_f32(&f[1])?,
        }),
        "leave" => pointer(PointerEvent::Leave),
        "modifiers" => ToServer::Input(PlatformEvent::Modifiers(decode_mods(&f[0])?)),
        "focus" => ToServer::Input(PlatformEvent::Focus(expect_bool(&f[0])?)),
        "resize" => ToServer::Input(PlatformEvent::Resize {
            size: decode_size(&f[0])?,
            scale: expect_f64(&f[1])?,
        }),
        "ime" => ToServer::Input(PlatformEvent::ImeCommit(expect_str(&f[0])?.to_owned())),
        "close_requested" => ToServer::Input(PlatformEvent::CloseRequested),
        "keymap" => ToServer::Keymap(expect_str(&f[0])?.to_owned()),
        "layout_group" => ToServer::LayoutGroup(expect_u32(&f[0])?),
        "release" => ToServer::Release(decode_lease(&f[0])?),
        "frame_done" => ToServer::FrameDone,
        _ => ToServer::Detach,
    })
}

pub fn decode_to_presenter(bytes: &[u8]) -> Result<ToPresenter, WireError> {
    let root = read_root(bytes)?;
    if let Some(data) = decode_data(&root)? {
        return Ok(ToPresenter::Data(data));
    }
    let (tag, f) = split(&root, |tag| {
        Some(match tag {
            "attached" | "buffers" | "frame" => 2,
            "title" | "cursor" | "ime_allowed" | "fullscreen" | "refused" => 1,
            "closed" => 0,
            _ => return None,
        })
    })?;
    Ok(match tag {
        "attached" => ToPresenter::Attached {
            version: expect_u32(&f[0])?,
            connection: expect_u64(&f[1])?,
        },
        "buffers" => ToPresenter::Buffers {
            layout: decode_layout(&f[0])?,
            slots: expect_u32(&f[1])?,
        },
        "frame" => ToPresenter::Frame {
            lease: decode_lease(&f[0])?,
            damage: decode_damage(&f[1])?,
        },
        "title" => ToPresenter::Title(expect_str(&f[0])?.to_owned()),
        "cursor" => ToPresenter::Cursor(match &f[0] {
            ValueRef::Nil => None,
            other => Some(expect_str(other)?.to_owned()),
        }),
        "ime_allowed" => ToPresenter::ImeAllowed(expect_bool(&f[0])?),
        "fullscreen" => ToPresenter::Fullscreen(match &f[0] {
            ValueRef::Nil => None,
            other => Some(expect_bool(other)?),
        }),
        "refused" => ToPresenter::Refused {
            reason: expect_str(&f[0])?.to_owned(),
        },
        _ => ToPresenter::Closed,
    })
}

#[derive(Debug, Error)]
pub enum PresentError {
    #[error("{0}: {1}")]
    Socket(PathBuf, #[source] io::Error),
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error(transparent)]
    Shm(#[from] ShmError),
    #[error("geçersiz tampon bildirimi: {0}")]
    InvalidBuffers(String),
}

/// Sunucunun bir presenter'a yazdığı uç. Düşünce bağlantı kapanır.
pub struct PresenterConn {
    stream: UnixStream,
}

impl PresenterConn {
    pub fn send(&self, msg: &ToPresenter, fds: &[BorrowedFd<'_>]) -> Result<(), WireError> {
        wire::send_frame(&self.stream, &encode_to_presenter(msg)?, fds)
    }
}

impl Drop for PresenterConn {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

pub enum PresentEvent {
    Connected(u64, PresenterConn),
    Message(u64, ToServer),
    Disconnected(u64),
}

type EventSink = Arc<dyn Fn(PresentEvent) + Send + Sync>;

/// Kalıcı oturumun dinleme soketi. Olaylar okuyucu thread'lerden `sink`'e verilir.
pub struct PresentServer {
    path: PathBuf,
    stopping: Arc<AtomicBool>,
}

impl PresentServer {
    /// `path`'in dizini çağıran tarafından 0700 yapılmış olmalıdır.
    pub fn bind(path: &Path, sink: EventSink) -> Result<Self, PresentError> {
        let sock_err = |e| PresentError::Socket(path.to_path_buf(), e);
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(sock_err(e)),
        }
        let listener = UnixListener::bind(path).map_err(sock_err)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        thread::Builder::new()
            .name("nvgui-present-accept".into())
            .spawn(move || accept_loop(&listener, &stop, &sink))
            .map_err(sock_err)?;
        Ok(Self {
            path: path.to_path_buf(),
            stopping,
        })
    }
}

impl Drop for PresentServer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        // `accept`'i uyandır.
        let _ = UnixStream::connect(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

fn accept_loop(listener: &UnixListener, stopping: &AtomicBool, sink: &EventSink) {
    let mut next_id = 1u64;
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        if stopping.load(Ordering::Acquire) {
            return;
        }
        if !socket_peercred(stream.as_fd()).is_ok_and(|c| c.uid == getuid()) {
            continue;
        }
        let _ = set_socket_timeout(&stream, Timeout::Send, Some(WRITE_TIMEOUT));
        let Ok(reader) = stream.try_clone() else {
            continue;
        };
        let id = next_id;
        next_id += 1;
        sink(PresentEvent::Connected(id, PresenterConn { stream }));
        let conn_sink = Arc::clone(sink);
        let spawned = thread::Builder::new()
            .name(format!("nvgui-present-rx-{id}"))
            .spawn(move || {
                while let Ok(msg) = read_msg(&reader) {
                    conn_sink(PresentEvent::Message(id, msg));
                }
                conn_sink(PresentEvent::Disconnected(id));
            });
        if spawned.is_err() {
            sink(PresentEvent::Disconnected(id));
        }
    }
}

fn read_msg(stream: &UnixStream) -> Result<ToServer, WireError> {
    decode_to_server(&wire::expect_no_fds(wire::recv_frame(stream)?)?)
}

/// Presenter tarafı: bağlantı ve gelen tamponların doğrulanması.
pub struct PresentClient {
    stream: UnixStream,
}

impl PresentClient {
    pub fn connect(path: &Path) -> Result<Self, PresentError> {
        let stream =
            UnixStream::connect(path).map_err(|e| PresentError::Socket(path.to_path_buf(), e))?;
        let _ = set_socket_timeout(&stream, Timeout::Send, Some(WRITE_TIMEOUT));
        Ok(Self { stream })
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            stream: self.stream.try_clone()?,
        })
    }

    pub fn attach(&self, size: Size, scale: f64) -> Result<(), WireError> {
        self.send(&ToServer::Attach {
            version: PRESENT_VERSION,
            size,
            scale,
        })
    }

    pub fn send(&self, msg: &ToServer) -> Result<(), WireError> {
        wire::send_frame(&self.stream, &encode_to_server(msg)?, &[])
    }

    /// Sıradaki mesajı bekler. `Buffers` yalnızca mühürlü ve doğru boyutlu memfd'lerle kabul edilir.
    pub fn recv(&self) -> Result<(ToPresenter, Vec<ShmRegion>), PresentError> {
        let mut frame = wire::recv_frame(&self.stream)?;
        let fds: Vec<OwnedFd> = std::mem::take(&mut frame.fds);
        let msg = decode_to_presenter(&frame.payload)?;
        let ToPresenter::Buffers { layout, slots } = &msg else {
            if fds.is_empty() {
                return Ok((msg, Vec::new()));
            }
            return Err(PresentError::InvalidBuffers("beklenmeyen FD".into()));
        };
        if *slots == 0 || *slots > MAX_SLOTS || fds.len() != *slots as usize {
            return Err(PresentError::InvalidBuffers(format!(
                "{slots} slot, {} FD",
                fds.len()
            )));
        }
        let len = shm::validate_layout(layout)?;
        let regions = fds
            .into_iter()
            .map(|fd| ShmRegion::from_fd(fd, len, false))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((msg, regions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::frame::{AlphaMode, PixelFormat};
    use nvgui_core::input::{KeyEvent, Modifiers};
    use std::sync::mpsc;

    fn layout(width: u32, height: u32) -> PixelLayout {
        PixelLayout {
            width,
            height,
            stride: width * 4,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        }
    }

    #[test]
    fn messages_roundtrip() {
        let size = Size {
            width: 800,
            height: 600,
        };
        let lease = OutputLease {
            connection: 3,
            slot: 1,
            seq: 9,
        };
        let input = |ev| ToServer::Input(ev);
        for msg in [
            ToServer::Attach {
                version: PRESENT_VERSION,
                size,
                scale: 1.25,
            },
            input(PlatformEvent::Key(KeyEvent {
                evdev: 30,
                keysym: "ccedilla".into(),
                text: Some("ç".into()),
                modifiers: Modifiers {
                    shift: true,
                    logo: true,
                    ..Modifiers::default()
                },
                pressed: true,
                repeat: false,
            })),
            input(PlatformEvent::Pointer(PointerEvent::Motion {
                position: Point { x: 1.5, y: -2.0 },
            })),
            input(PlatformEvent::Pointer(PointerEvent::Button {
                button: 272,
                pressed: true,
            })),
            input(PlatformEvent::Pointer(PointerEvent::Scroll {
                dx: 0.0,
                dy: 15.0,
            })),
            input(PlatformEvent::Pointer(PointerEvent::Leave)),
            input(PlatformEvent::Modifiers(Modifiers {
                shift: true,
                ctrl: false,
                alt: true,
                logo: true,
            })),
            input(PlatformEvent::Focus(false)),
            input(PlatformEvent::Resize { size, scale: 2.0 }),
            input(PlatformEvent::ImeCommit("ğ".into())),
            input(PlatformEvent::CloseRequested),
            ToServer::Keymap("xkb_keymap {}".into()),
            ToServer::LayoutGroup(1),
            ToServer::Release(lease),
            ToServer::FrameDone,
            ToServer::Detach,
        ] {
            let bytes = encode_to_server(&msg).unwrap();
            assert_eq!(decode_to_server(&bytes).unwrap(), msg);
        }
        for msg in [
            ToPresenter::Attached {
                version: PRESENT_VERSION,
                connection: 4,
            },
            ToPresenter::Buffers {
                layout: layout(8, 4),
                slots: 2,
            },
            ToPresenter::Frame {
                lease,
                damage: vec![PixelRect {
                    x: 1,
                    y: 2,
                    width: 3,
                    height: 4,
                }],
            },
            ToPresenter::Title("başlık".into()),
            ToPresenter::Cursor(None),
            ToPresenter::Cursor(Some("text".into())),
            ToPresenter::ImeAllowed(false),
            ToPresenter::ImeAllowed(true),
            ToPresenter::Refused {
                reason: "meşgul".into(),
            },
            ToPresenter::Closed,
        ] {
            let bytes = encode_to_presenter(&msg).unwrap();
            assert_eq!(decode_to_presenter(&bytes).unwrap(), msg);
        }
        let bad = encode_value_ref(&arr(vec![v_str("focus")])).unwrap();
        assert!(decode_to_server(&bad).is_err());
        let bad_mods = encode_value_ref(&arr(vec![v_str("modifiers")])).unwrap();
        assert!(decode_to_server(&bad_mods).is_err());
        let bad_mods_type = encode_value_ref(&arr(vec![v_str("modifiers"), v_str("x")])).unwrap();
        assert!(decode_to_server(&bad_mods_type).is_err());
    }

    #[test]
    fn server_and_client_exchange_buffers_and_notice_disconnect() {
        let dir = std::env::temp_dir().join(format!("nvgui-present-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.sock");
        let (tx, rx) = mpsc::channel();
        let server = PresentServer::bind(
            &path,
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        )
        .unwrap();
        let wait = Duration::from_secs(5);

        let client = PresentClient::connect(&path).unwrap();
        let size = Size {
            width: 8,
            height: 4,
        };
        client.attach(size, 1.0).unwrap();
        let Ok(PresentEvent::Connected(id, conn)) = rx.recv_timeout(wait) else {
            panic!("bağlantı bekleniyordu");
        };
        assert!(matches!(
            rx.recv_timeout(wait),
            Ok(PresentEvent::Message(got, ToServer::Attach { .. })) if got == id
        ));

        let layout = layout(8, 4);
        let mut region = ShmRegion::create_writable(c"nvgui-test", 128).unwrap();
        region.as_mut_slice().unwrap().fill(7);
        let buffers = ToPresenter::Buffers { layout, slots: 1 };
        conn.send(&buffers, &[region.as_fd()]).unwrap();
        let (msg, regions) = client.recv().unwrap();
        assert_eq!(msg, buffers);
        assert_eq!(&regions[0].copy_to_arc()[..], &[7u8; 128]);

        // Yanlış boyutlu memfd reddedilir.
        let small = ShmRegion::create_writable(c"nvgui-test", 64).unwrap();
        conn.send(&buffers, &[small.as_fd()]).unwrap();
        assert!(client.recv().is_err());

        drop(client);
        assert!(matches!(
            rx.recv_timeout(wait),
            Ok(PresentEvent::Disconnected(got)) if got == id
        ));
        drop(server);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn client_send_times_out_when_server_stops_reading() {
        let dir = std::env::temp_dir().join(format!("nvgui-present-to-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let client = PresentClient::connect(&path).unwrap();
        let (server_stream, _) = listener.accept().unwrap();
        let payload = ToServer::Keymap("x".repeat(32 * 1024));
        let start = std::time::Instant::now();
        let mut last_err = None;
        for _ in 0..512 {
            if let Err(err) = client.send(&payload) {
                last_err = Some(err);
                break;
            }
        }
        let elapsed = start.elapsed();
        drop(client);
        drop(server_stream);
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
        let err = last_err.expect("yazma zaman aşımı bekleniyordu");
        assert!(is_write_timeout(&err), "beklenmeyen yazma hatası: {err}");
        assert!(
            elapsed < Duration::from_secs(10),
            "çok uzun sürdü: {elapsed:?}"
        );
    }
}
