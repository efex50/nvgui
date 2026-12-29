"""`Canvas`: nvgui'nin canvas soketine bağlanan üretici."""

from __future__ import annotations

import math
import os
import select
import socket
import struct
import threading
import time
from collections import deque
from collections.abc import AsyncIterator, Iterable, Iterator
from typing import Any

from . import _events as E
from ._msgpack import DecodeError, pack, unpack
from ._wire import FrameReader, ProtocolError, close_fds, map_buffer, send_frame

#: Sürüm 2: işaretçi, tekerlek ve odak olayları.
PROTOCOL_VERSION = 2
MAX_MESSAGE_BYTES = 16 * 1024 * 1024
MAX_DIM = 16384
_MAX_DAMAGE = 4096
_BUTTONS = {0x110: "left", 0x111: "right", 0x112: "middle", 0x113: "back", 0x114: "forward"}
# Lua tarafındaki `request()` zarfı (lua/nvgui/canvas.lua ile aynı).
_REQUEST = b"\0nvgui-req:"
_RESPONSE = b"\0nvgui-res:"


class CanvasError(RuntimeError):
    """Bağlantı kurulamadı ya da koptu."""


class CanvasClosed(CanvasError):
    """Canvas kapalı; artık çizilemez ve ileti gönderilemez."""


class ProtocolVersionError(CanvasError):
    """nvgui ile SDK farklı protokol sürümü konuşuyor."""

    def __init__(self, sdk: int, server: int | None) -> None:
        self.sdk_version = sdk
        self.server_version = server
        theirs = str(server) if server is not None else "bilinmiyor (bağlantıyı yanıtsız kapattı, büyük olasılıkla 1)"
        super().__init__(
            f"protokol sürümü uyuşmuyor: nvgui_canvas {sdk}, nvgui {theirs}. "
            "Çözüm: nvgui ile nvgui_canvas'ı aynı sürüme getirin (kalıcı oturumsa oturumu `:qa` "
            "ile kapatıp yeniden açın; PYTHONPATH'teki eski bir kopyayı kaldırın)."
        )


class Canvas:
    """Bir nvgui canvas surface'i.

    ::

        with Canvas() as canvas:
            for ev in canvas.events():
                if ev.type in ("configure", "visible"):
                    buf = canvas.acquire()      # görünmüyorsa None
                    if buf is not None:
                        ...                     # canvas.buffer_size, canvas.stride
                        canvas.commit()

    Nesne iş parçacığı güvenli değildir; yalnızca `send_message`/`reply` başka
    iş parçacığından çağrılabilir.
    """

    def __init__(
        self,
        socket_path: str | os.PathLike[str] | None = None,
        *,
        format: str = "rgba8",
        alpha: str = "opaque",
        slots: int = 2,
        timeout: float = 10.0,
    ) -> None:
        if format not in ("rgba8", "bgra8", "rgbx8", "bgrx8"):
            raise ValueError(f"bilinmeyen piksel biçimi: {format}")
        if alpha not in ("opaque", "straight", "premultiplied"):
            raise ValueError(f"bilinmeyen alfa kipi: {alpha}")
        if not 1 <= slots <= 4:
            raise ValueError("slots 1..4 arasında olmalı")
        path = socket_path if socket_path is not None else os.environ.get("NVGUI_CANVAS_SOCKET")
        if not path:
            raise CanvasError("NVGUI_CANVAS_SOCKET tanımlı değil: betiği nvgui içinden (require('nvgui').canvas) başlatın")

        self.format, self.alpha, self._slots = format, alpha, slots
        self.size: tuple[int, int] = (0, 0)
        self.scale: float = 1.0
        self.visible = False
        self.focused = False
        #: Son `acquire` tamponunun boyutu ve satır uzunluğu (bayt).
        self.buffer_size: tuple[int, int] = (0, 0)
        self.stride = 0

        self._events: deque[E.Event] = deque()
        self._reader = FrameReader()
        self._maps: list[Any] = []
        self._stale: list[Any] = []
        self._free: deque[tuple[list[int], int, int]] = deque()
        self._held: tuple[list[int], int, int] | None = None
        self._view: memoryview | None = None
        self._surface: list[int] = []
        self._pending_buffers: tuple[int, int] | None = None
        # Kilit sırası her zaman _send_lock -> _state_lock.
        self._send_lock = threading.Lock()
        self._state_lock = threading.Lock()
        self._waiters: list[tuple[Any, int, Any]] = []
        self._closed = False  # sunucu kapattı ya da bağlantı koptu
        self._disposed = False  # close() çağrıldı
        self._have_visible = False

        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM | socket.SOCK_CLOEXEC)
        self._epoll: select.epoll | None = None
        self._wake: tuple[int, int] | None = None
        try:
            self._sock.settimeout(timeout)
            self._sock.connect(os.fspath(path))
            # Python zaman aşımlı sokette MSG_DONTWAIT'ten önce bekler; soket bloklayan
            # kipe alınır, gönderimin takılma sınırı çekirdekte tutulur.
            self._sock.settimeout(None)
            self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDTIMEO, struct.pack("ll", 5, 0))
            self._wake = os.pipe2(os.O_NONBLOCK | os.O_CLOEXEC)
            self._epoll = select.epoll()
            self._epoll.register(self._sock.fileno(), select.EPOLLIN)
            self._epoll.register(self._wake[0], select.EPOLLIN)
            self._handshake(timeout)
        except BaseException:
            self.close()
            raise

    # -- bağlantı ---------------------------------------------------------

    def _handshake(self, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        self._send(["hello", PROTOCOL_VERSION])
        frame = self._read_frame(deadline)
        if frame is None:
            if self._closed:
                raise ProtocolVersionError(PROTOCOL_VERSION, None)
            raise CanvasError("nvgui el sıkışmasına yanıt vermedi")
        msg, fds = frame
        close_fds(fds)
        if msg[0] == "closed":
            raise CanvasClosed("nvgui surface'i açılırken kapattı")
        if msg[0] != "welcome" or len(msg) != 3:
            raise ProtocolError("welcome bekleniyordu")
        if msg[1] != PROTOCOL_VERSION:
            raise ProtocolVersionError(PROTOCOL_VERSION, msg[1])
        self._surface = msg[2]
        # Oturum boyutu ve görünürlüğü hemen yollar; `size` kurucudan sonra geçerli olsun.
        while (self.size == (0, 0) or not self._have_visible) and not self._closed:
            if not self._pump(deadline):
                raise CanvasError("nvgui pencere boyutunu bildirmedi")

    def _send(self, msg: list[Any]) -> None:
        payload = pack(msg)
        with self._send_lock:
            with self._state_lock:
                if self._closed or self._disposed:
                    raise CanvasClosed("canvas kapalı")
            try:
                send_frame(self._sock, payload)
            except OSError as err:
                # Ana iş parçacığındaki poller'ı hemen uyandır.
                try:
                    self._sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                self._mark_closed()
                raise CanvasClosed(f"nvgui'ye gönderilemedi: {err}") from err

    def _read_frame(self, deadline: float | None) -> tuple[list[Any], list[int]] | None:
        """Sıradaki çerçeveyi döndürür; süre dolunca ya da bağlantı kapanınca None."""
        while True:
            with self._state_lock:
                if self._closed:
                    break
            try:
                raw = self._reader.read(self._sock)
                if raw is not None:
                    payload, fds = raw
                    try:
                        msg = unpack(payload)
                        if not isinstance(msg, list) or not msg or not isinstance(msg[0], str):
                            raise ProtocolError("ileti etiketli bir dizi olmalı")
                    except BaseException:
                        close_fds(fds)
                        raise
                    return msg, fds
            except EOFError:
                self._reader.close()
                self._mark_closed()
                break
            except (ProtocolError, DecodeError) as err:
                self._reader.close()
                self._mark_closed()
                raise ProtocolError(f"bozuk çerçeve: {err}") from err
            left = None if deadline is None else max(0.0, deadline - time.monotonic())
            # `_wake[0]` eklenmez: bekleyen olay varken acquire() `_pump()` çağırır.
            poller = select.poll()
            poller.register(self._sock, select.POLLIN)
            timeout_ms = None if left is None else math.ceil(left * 1000)
            ready = poller.poll(timeout_ms)
            if not ready and deadline is not None and time.monotonic() >= deadline:
                return None
        return None

    def _pump(self, deadline: float | None) -> bool:
        """Bir çerçeve işler; işlenecek bir şey gelmediyse False."""
        with self._state_lock:
            was_closed = self._closed
        frame = self._read_frame(deadline)
        if frame is None:
            with self._state_lock:
                return self._closed and not was_closed
        msg, fds = frame
        try:
            self._dispatch(msg, fds)
        except (IndexError, TypeError, ValueError, KeyError) as err:
            self._mark_closed()
            raise ProtocolError(f"geçersiz '{msg[0]}' iletisi: {err}") from err
        except ProtocolError:
            self._mark_closed()
            raise
        finally:
            close_fds(fds)
        return True

    def _mark_closed(self) -> None:
        with self._state_lock:
            if not self._closed:
                self._closed = True
                self._free.clear()
                self._queue_locked(E.Close())

    def _queue(self, event: E.Event) -> None:
        with self._state_lock:
            self._queue_locked(event)

    def _queue_locked(self, event: E.Event) -> None:
        self._events.append(event)
        if self._wake is not None:
            try:
                os.write(self._wake[1], b"\0")
            except BlockingIOError:
                pass  # boru dolu: fileno() zaten okunabilir

    def _dispatch(self, msg: list[Any], fds: list[int]) -> None:
        tag, args = msg[0], msg[1:]
        if tag == "release":
            (owner, slot, seq), = args
            # Eski yapılandırmanın ya da henüz gelmemiş tamponların lease'i yok sayılır.
            if owner == self._surface and 0 <= slot < len(self._maps) and self._pending_buffers is None:
                self._free.append((owner, slot, seq))
        elif tag == "buffers":
            self._on_buffers(args, fds)
        elif tag == "resized":
            (width, height), scale = args
            self.size, self.scale = (int(width), int(height)), float(scale)
            self._queue(E.Configure(self.size[0], self.size[1], self.scale))
        elif tag == "visible":
            self.visible = bool(args[0])
            self._have_visible = True
            self._queue(E.Visible(self.visible))
        elif tag == "message":
            self._queue(_message(args[0]))
        elif tag == "key":
            code, key, text, flags = args
            self._queue(E.Key(key, text, bool(flags & 1), bool(flags & 2), bool(flags & 4),
                              bool(flags & 8), bool(flags & 16), bool(flags & 32), code))
        elif tag == "pointer":
            kind, x, y, button, mods = args
            if kind not in ("motion", "press", "release", "leave"):
                raise ProtocolError(f"bilinmeyen işaretçi türü: {kind}")
            name = _BUTTONS.get(button, str(button)) if button else None
            self._queue(E.Pointer(kind, x, y, name, *_mods(mods)))
        elif tag == "scroll":
            x, y, dx, dy, mods = args
            self._queue(E.Scroll(x, y, dx, dy, *_mods(mods)))
        elif tag == "focus":
            self.focused = bool(args[0])
            self._queue(E.Focus(self.focused))
        elif tag == "viewport":
            sx, sy, zoom, (width, height) = args
            self._queue(E.Viewport(sx, sy, zoom, width, height))
        elif tag == "click":
            pass  # sürüm 2'de tıklama `pointer` olarak gelir
        elif tag == "closed":
            self._mark_closed()
        else:
            raise ProtocolError(f"bilinmeyen ileti: {tag}")

    # -- tamponlar ----------------------------------------------------------

    def _on_buffers(self, args: list[Any], fds: list[int]) -> None:
        (width, height, stride, _format, _alpha), slots = args
        want = self._pending_buffers
        if want != (width, height) or stride != width * 4 or slots != self._slots or len(fds) != slots:
            raise ProtocolError("sunucunun tamponları istenenle uyuşmuyor")
        while fds:
            self._maps.append(map_buffer(fds.pop(0), stride * height))
        self.buffer_size, self.stride = (width, height), stride
        self._pending_buffers = None

    def _drop_buffers(self) -> None:
        self._release_view()
        self._free.clear()
        self._held = None
        self._stale.extend(self._maps)
        self._maps = []
        remaining = []
        for mapping in self._stale:
            try:
                mapping.close()
            except BufferError:
                # Kullanıcı hâlâ bir görünüm (numpy vb.) tutuyor; sonra yeniden denenir.
                remaining.append(mapping)
        self._stale = remaining

    def _release_view(self) -> None:
        if self._view is None:
            return
        try:
            self._view.release()
        except BufferError:
            pass  # üstünde numpy/Pillow görünümü var; onlarla birlikte ölür
        self._view = None

    def _configure(self, width: int, height: int, deadline: float | None) -> bool:
        if self._pending_buffers is None:
            self._drop_buffers()
            self._pending_buffers = (width, height)
            self._send(["configure", [width, height, width * 4, self.format, self.alpha], self._slots])
        while self._pending_buffers is not None and not self._closed:
            if not self._pump(deadline):
                return False
        return not self._closed

    def acquire(self, timeout: float | None = None) -> memoryview | None:
        """Çizilecek tamponu `stride * yükseklik` baytlık yazılabilir görünüm olarak verir.

        Görünmüyorsa hemen None döner. Boş tampon yoksa en çok `timeout` saniye
        bekler (None: sınırsız) ve süre dolarsa None döner. Bu sırada gelen olaylar
        kuyrukta kalır. `commit` çağrılmadan yinelenirse aynı tampon döner.
        İçerik önceki karelerden kalmış olabilir.
        """
        if self._closed or self._disposed:
            raise CanvasClosed("canvas kapalı")
        deadline = None if timeout is None else time.monotonic() + timeout
        # Bekleyen olayları (görünürlük, boyut) çizmeden önce işle.
        while self._pump(time.monotonic()):
            pass
        while not self._closed:
            if not self.visible:
                return None
            want = (min(max(self.size[0], 1), MAX_DIM), min(max(self.size[1], 1), MAX_DIM))
            if self._held is not None and self.buffer_size == want and self._view is not None:
                return self._view
            if self.buffer_size != want or not self._maps or self._pending_buffers is not None:
                pending = self._pending_buffers
                if not self._configure(*(pending or want), deadline):
                    if self._closed:
                        break
                    return None
                continue
            if self._free:
                self._held = self._free.popleft()
                self._view = memoryview(self._maps[self._held[1]])
                return self._view
            if not self._pump(deadline):
                return None
        raise CanvasClosed("canvas kapalı")

    def commit(self, damage: Iterable[tuple[int, int, int, int]] | None = None) -> None:
        """Son `acquire` tamponunu gösterir. `damage`: değişen `(x, y, gen, yük)` dikdörtgenleri."""
        if self._held is None:
            raise CanvasError("commit için önce acquire gerekir")
        width, height = self.buffer_size
        if damage is None:
            rects = [[0, 0, width, height]]
        else:
            rects = []
            for x, y, w, h in damage:
                x0, y0 = max(0, int(x)), max(0, int(y))
                x1, y1 = min(width, int(x) + int(w)), min(height, int(y) + int(h))
                if x1 > x0 and y1 > y0:
                    rects.append([x0, y0, x1 - x0, y1 - y0])
            if len(rects) > _MAX_DAMAGE:
                rects = [[0, 0, width, height]]
        owner, slot, seq = self._held
        self._release_view()
        self._held = None
        self._send(["present", [owner, slot, seq], rects])

    # -- olaylar ------------------------------------------------------------

    def fileno(self) -> int:
        """Bekleyen olay varken okunabilir olan FD (`asyncio` `add_reader` için)."""
        with self._state_lock:
            if self._epoll is None:
                raise CanvasClosed("canvas kapalı")
            return self._epoll.fileno()

    def poll(self, timeout: float | None = 0.0) -> E.Event | None:
        """Sıradaki olayı döndürür; `timeout` saniyede gelmezse None."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            with self._state_lock:
                if self._disposed:
                    return None
                if self._events or self._closed:
                    break
            if not self._pump(deadline):
                break
        with self._state_lock:
            if self._disposed or not self._events:
                return None
            event = self._events.popleft()
            if not self._events and self._wake is not None:
                try:
                    os.read(self._wake[0], 65536)
                except BlockingIOError:
                    pass
            return event

    def events(self) -> Iterator[E.Event]:
        """Olayları bekleyerek verir; `close` olayından sonra biter."""
        while True:
            event = self.poll(None)
            if event is None:
                return
            yield event
            if isinstance(event, E.Close):
                return

    async def aevents(self) -> AsyncIterator[E.Event]:
        """`events()`'in asyncio karşılığı."""
        import asyncio

        loop = asyncio.get_running_loop()
        while not self._disposed:
            event = self.poll(0)
            if event is None:
                ready = loop.create_future()
                with self._state_lock:
                    if self._disposed or self._epoll is None:
                        return
                    if self._events:
                        continue
                    if self._closed:
                        return
                    fd = self._epoll.fileno()
                    waiter = (loop, fd, ready)
                    loop.add_reader(fd, lambda f=ready: f.done() or f.set_result(None))
                    self._waiters.append(waiter)
                try:
                    await ready
                finally:
                    with self._state_lock:
                        if waiter in self._waiters:
                            self._waiters.remove(waiter)
                            loop.remove_reader(fd)
                continue
            yield event
            if isinstance(event, E.Close):
                return

    # -- iletiler -----------------------------------------------------------

    def send_message(self, data: bytes | str) -> None:
        """Lua eklentisine ileti yollar (`canvas:on("message", ...)`)."""
        payload = data.encode("utf-8") if isinstance(data, str) else bytes(data)
        if len(payload) > MAX_MESSAGE_BYTES:
            raise ValueError(f"ileti çok büyük: {len(payload)} bayt")
        self._send(["message", payload])

    def reply(self, request: E.Message, data: bytes | str) -> None:
        """Lua'nın `canvas:request(...)` çağrısını yanıtlar."""
        if request.request is None:
            raise ValueError("ileti bir istek değil")
        payload = data.encode("utf-8") if isinstance(data, str) else bytes(data)
        self.send_message(_RESPONSE + b"%d\n" % request.request + payload)

    # -- kapanış --------------------------------------------------------------

    @property
    def closed(self) -> bool:
        with self._state_lock:
            return self._closed or self._disposed

    def close(self) -> None:
        """Eşlemeleri ve FD'leri bırakır; yinelenebilir."""
        # Kilitler iç içe alınmaz: _send() ile kilit sırası döngüsü oluşmaz.
        with self._state_lock:
            if self._disposed:
                return
            self._disposed = True
            self._closed = True
            waiters = self._waiters[:]
            self._waiters.clear()
            epoll = self._epoll
            self._epoll = None
            wake = self._wake
            self._wake = None
            self._free.clear()
        for loop, fd, ready in waiters:
            loop.remove_reader(fd)
            if not ready.done():
                ready.set_result(None)
        if epoll is not None:
            epoll.close()
        if wake is not None:
            for fd in wake:
                os.close(fd)
        # Bloklu send_frame() 5 sn beklemeden uyansın.
        try:
            self._sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        with self._send_lock:
            self._sock.close()
        self._drop_buffers()
        self._reader.close()

    def __enter__(self) -> Canvas:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


def _mods(flags: int) -> tuple[bool, bool, bool, bool]:
    return bool(flags & 1), bool(flags & 2), bool(flags & 4), bool(flags & 8)


def _message(data: bytes) -> E.Message:
    if not isinstance(data, bytes):
        raise ProtocolError("ileti gövdesi ikili olmalı")
    if data.startswith(_REQUEST):
        head, sep, body = data[len(_REQUEST) :].partition(b"\n")
        if sep and head.isdigit():
            return E.Message(body, int(head))
    return E.Message(data)


__all__ = [
    "Canvas",
    "CanvasClosed",
    "CanvasError",
    "PROTOCOL_VERSION",
    "ProtocolError",
    "ProtocolVersionError",
]
