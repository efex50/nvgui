"""SDK birim testleri: sahte (Python) sunucuya karşı. Gerçek sunucu testi:
crates/ipc/tests/python_sdk.rs.  Çalıştırma: cd python && python3 -m unittest
"""

import asyncio
import fcntl
import os
import random
import select
import socket
import struct
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nvgui_canvas import (  # noqa: E402
    PROTOCOL_VERSION,
    Canvas,
    CanvasClosed,
    CanvasError,
    Painter,
    ProtocolError,
    ProtocolVersionError,
)
from nvgui_canvas import _events as E  # noqa: E402
from nvgui_canvas._msgpack import DecodeError, F32, pack, unpack  # noqa: E402
from nvgui_canvas._wire import FrameReader  # noqa: E402

F_ADD_SEALS = getattr(fcntl, "F_ADD_SEALS", 1033)
F_SEAL_SHRINK = 0x2
SEALS = 0x1 | F_SEAL_SHRINK | 0x4
SURFACE = [7, 1]


def open_fds() -> int:
    return len(os.listdir("/proc/self/fd"))


class FakeServer:
    """Tek bağlantılık sunucu; `script(server)` ayrı iş parçacığında koşar."""

    def __init__(self, script, version=None, hello_reply=True):
        self.dir = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.dir.name, "s.sock")
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(self.path)
        self.listener.listen(1)
        self.listener.settimeout(10)
        self.script, self.version, self.hello_reply = script, version, hello_reply
        self.maps = []
        self.received = []
        self.error = None
        self.conn = None
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self):
        try:
            self.conn, _ = self.listener.accept()
            self.conn.settimeout(10)
            hello = self.recv()
            assert hello == ["hello", PROTOCOL_VERSION], hello
            if not self.hello_reply:
                return
            self.send(["welcome", self.version or PROTOCOL_VERSION, SURFACE])
            self.script(self)
        except BaseException as err:  # testte yeniden yükseltilir
            self.error = err
        finally:
            if self.conn:
                self.conn.close()

    def recv(self):
        def exact(n):
            data = b""
            while len(data) < n:
                chunk = self.conn.recv(n - len(data))
                if not chunk:
                    raise EOFError
                data += chunk
            return data

        msg = unpack(exact(struct.unpack("<I", exact(4))[0]))
        self.received.append(msg)
        return msg

    def send(self, msg, fds=()):
        payload = pack(msg)
        frame = struct.pack("<I", len(payload)) + payload
        if fds:
            socket.send_fds(self.conn, [frame], list(fds))
        else:
            self.conn.sendall(frame)

    def hello_state(self, width=64, height=32, visible=True):
        self.send(["resized", [width, height], 1.0])
        self.send(["visible", visible])

    def buffers(self, seals=SEALS, shrink=0, releases=True):
        """configure bekler, memfd'leri ve ilk release'leri yollar."""
        tag, layout, slots = self.recv()
        assert tag == "configure"
        width, height, stride = layout[:3]
        fds = []
        for i in range(slots):
            fd = os.memfd_create("t", os.MFD_ALLOW_SEALING)
            os.ftruncate(fd, stride * height - shrink)
            fcntl.fcntl(fd, F_ADD_SEALS, seals)
            fds.append(fd)
        self.send(["buffers", layout, slots], fds)
        self.maps = fds
        if releases:
            for i in range(slots):
                self.send(["release", [SURFACE, i, i + 1]])
        return width, height

    def pixel(self, slot, x, y, stride):
        return os.pread(self.maps[slot], 4, y * stride + x * 4)

    def finish(self):
        self.thread.join(10)
        for fd in self.maps:
            os.close(fd)
        self.maps = []
        self.listener.close()
        self.dir.cleanup()
        if self.error and not isinstance(self.error, (EOFError, ConnectionError)):
            raise self.error


class Msgpack(unittest.TestCase):
    def test_roundtrip(self):
        value = [None, True, False, 0, 127, 128, 255, 65536, 2**64 - 1, -1, -33, 1.5, "ç" * 40,
                 b"\0\xff" * 200, [list(range(20))]]
        self.assertEqual(unpack(pack(value)), value)
        self.assertEqual(pack(F32(1.0))[0], 0xCA)

    def test_malformed(self):
        for bad in [b"", b"\x92\x01", b"\xdd\xff\xff\xff\xff", b"\xa3ab", b"\xc1", b"\x81\x01\x02",
                    b"\x01\x02", b"\xa1\xff", b"\x91" * 40 + b"\x01"]:
            with self.subTest(bad=bad), self.assertRaises(DecodeError):
                unpack(bad)

    def test_random_bytes_never_crash(self):
        rnd = random.Random(1)
        for _ in range(3000):
            data = bytes(rnd.randrange(256) for _ in range(rnd.randrange(1, 40)))
            try:
                unpack(data)
            except DecodeError:
                pass


@unittest.skipUnless(hasattr(os, "memfd_create"), "sahte sunucu os.memfd_create ister")
class CanvasTests(unittest.TestCase):
    def setUp(self):
        self.before = open_fds()

    def assertNoLeak(self):
        self.assertEqual(open_fds(), self.before)

    def test_draw_commit_resize_and_fds(self):
        def script(s):
            s.hello_state(64, 32)
            s.buffers()
            present = s.recv()
            assert present[0] == "present" and present[2] == [[1, 2, 3, 4]], present
            assert s.pixel(present[1][1], 1, 2, 256) == bytes((255, 0, 0, 255))
            for fd in s.maps:
                os.close(fd)
            s.send(["resized", [40, 20], 2.0])
            s.buffers()
            present = s.recv()
            assert present[2] == [[0, 0, 40, 20]], present
            s.send(["closed"])

        server = FakeServer(script)
        with Canvas(server.path) as canvas:
            self.assertEqual((canvas.size, canvas.scale, canvas.visible), ((64, 32), 1.0, True))
            buf = canvas.acquire(2)
            self.assertEqual((canvas.buffer_size, canvas.stride, len(buf)), ((64, 32), 256, 256 * 32))
            self.assertFalse(buf.readonly)
            self.assertIs(canvas.acquire(2), buf)
            Painter.for_canvas(canvas, buf).rect(1, 2, 3, 4, (255, 0, 0))
            canvas.commit([(1, 2, 3, 4), (100, 100, 5, 5)])
            with self.assertRaises(CanvasError):
                canvas.commit()
            kinds = []
            for ev in canvas.events():
                kinds.append(ev.type)
                if ev.type == "configure" and ev.width == 40:
                    buf = canvas.acquire(2)
                    self.assertEqual(canvas.buffer_size, (40, 20))
                    canvas.commit()
            self.assertEqual(kinds[-1], "close")
            with self.assertRaises(CanvasClosed):
                canvas.acquire()
            with self.assertRaises(CanvasClosed):
                canvas.send_message("x")
        canvas.close()  # yinelenebilir
        server.finish()
        self.assertNoLeak()

    def test_invisible_and_no_free_buffer(self):
        go = threading.Event()

        def script(s):
            s.hello_state(visible=False)
            go.wait(5)
            s.send(["visible", True])
            s.buffers(releases=False)
            go.clear()
            go.wait(5)
            s.send(["release", [[99, 1], 0, 1]])  # başka surface: yok sayılır
            s.send(["release", [SURFACE, 1, 9]])
            assert s.recv()[1] == [SURFACE, 1, 9]

        server = FakeServer(script)
        with Canvas(server.path) as canvas:
            self.assertIsNone(canvas.acquire(1))
            go.set()
            time.sleep(0.05)
            start = time.monotonic()
            self.assertIsNone(canvas.acquire(0.2))
            self.assertGreaterEqual(time.monotonic() - start, 0.19)
            go.set()
            self.assertIsNotNone(canvas.acquire(3))
            canvas.commit()
        server.finish()
        self.assertNoLeak()

    def test_events(self):
        def script(s):
            s.hello_state()
            s.send(["key", 30, "a", "a", 1 | 4])
            s.send(["pointer", "press", F32(3), F32(4), 0x110, 2])
            s.send(["scroll", F32(1), F32(2), F32(0), F32(40), 0])
            s.send(["focus", True])
            s.send(["message", b"selam"])
            s.send(["message", b"\0nvgui-req:5\nsoru"])
            assert s.recv() == ["message", b"\0nvgui-res:5\ncevap"]
            assert s.recv() == ["message", "ğ".encode()]
            s.send(["closed"])

        server = FakeServer(script)
        with Canvas(server.path) as canvas:
            seen = []
            for ev in canvas.events():
                seen.append(ev)
                if ev.type == "message" and ev.request is not None:
                    self.assertEqual((ev.request, ev.data), (5, b"soru"))
                    canvas.reply(ev, "cevap")
                    canvas.send_message("ğ")
        by = {e.type: e for e in seen}
        self.assertEqual((by["key"].key, by["key"].pressed, by["key"].shift), ("a", True, True))
        self.assertEqual((by["pointer"].kind, by["pointer"].button, by["pointer"].ctrl), ("press", "left", True))
        self.assertEqual((by["scroll"].dy, by["focus"].focused), (40.0, True))
        server.finish()
        self.assertNoLeak()

    def test_asyncio_and_fileno(self):
        go = threading.Event()

        def script(s):
            s.hello_state()
            go.wait(5)
            s.send(["message", b"1"])
            s.send(["closed"])

        server = FakeServer(script)

        async def run():
            with Canvas(server.path) as canvas:
                got = []
                async for ev in canvas.aevents():
                    got.append(ev.type)
                    go.set()
                return got

        got = asyncio.run(asyncio.wait_for(run(), 10))
        self.assertEqual(got[-2:], ["message", "close"])
        server.finish()
        self.assertNoLeak()

    def test_version_mismatch(self):
        for kwargs, theirs in ((dict(version=3), 3), (dict(hello_reply=False), None)):
            with self.subTest(theirs=theirs):
                server = FakeServer(lambda s: None, **kwargs)
                with self.assertRaises(ProtocolVersionError) as ctx:
                    Canvas(server.path)
                err = ctx.exception
                self.assertEqual((err.sdk_version, err.server_version), (PROTOCOL_VERSION, theirs))
                self.assertIn(str(PROTOCOL_VERSION), str(err))
                self.assertIn("Çözüm", str(err))
                server.finish()
                self.assertNoLeak()

    def test_corrupt_frames(self):
        cases = {
            "uzunluk": struct.pack("<I", 2**31),
            "sıfır": struct.pack("<I", 0),
            "msgpack": struct.pack("<I", 2) + b"\xc1\xc1",
            "etiket": struct.pack("<I", 1) + b"\x01",
            "alan": struct.pack("<I", 9) + pack(["resized"]),
            "bilinmeyen": struct.pack("<I", 4) + pack(["zz"]),
        }
        for name, raw in cases.items():
            with self.subTest(name):
                go = threading.Event()

                def script(s, raw=raw):
                    s.hello_state()
                    go.wait(5)
                    s.conn.sendall(raw)
                    time.sleep(0.1)

                server = FakeServer(script)
                with Canvas(server.path) as canvas:
                    go.set()
                    with self.assertRaises(ProtocolError):
                        for _ in canvas.events():
                            pass
                server.finish()
                self.assertNoLeak()

    def test_bad_buffers_and_stray_fds(self):
        for kwargs in (dict(seals=F_SEAL_SHRINK), dict(shrink=1)):
            with self.subTest(kwargs=list(kwargs)):
                def script(s, kwargs=kwargs):
                    s.hello_state()
                    s.buffers(**kwargs, releases=False)
                    time.sleep(0.1)

                server = FakeServer(script)
                with Canvas(server.path) as canvas:
                    with self.assertRaises(ProtocolError):
                        canvas.acquire(2)
                server.finish()
                self.assertNoLeak()

        def stray(s):
            s.hello_state()
            r, w = os.pipe()
            s.send(["focus", True], [r, w])
            os.close(r)
            os.close(w)
            s.send(["closed"])

        server = FakeServer(stray)
        with Canvas(server.path) as canvas:
            list(canvas.events())
        server.finish()
        self.assertNoLeak()

    def test_close_with_exported_view(self):
        def script(s):
            s.hello_state()
            s.buffers()
            try:
                s.recv()
            except EOFError:
                pass

        server = FakeServer(script)
        canvas = Canvas(server.path)
        view = canvas.acquire(2)
        keep = view.cast("B", (32, 64, 4))  # numpy benzeri türetilmiş görünüm
        canvas.close()
        keep.release()
        view.release()
        server.finish()

    def test_missing_socket(self):
        os.environ.pop("NVGUI_CANVAS_SOCKET", None)
        with self.assertRaises(CanvasError):
            Canvas()
        with self.assertRaises(OSError):
            Canvas("/nonexistent/socket")
        self.assertNoLeak()

    def test_send_close_poll_race(self):
        # send_message/reply ile eşzamanlı close(): TypeError/EBADF oluşmamalı.
        for i in range(20):
            shutdown_early = i % 2 == 1
            ready = threading.Event()
            stop = threading.Event()
            started = threading.Event()
            errors = []

            def script(s, ready=ready, stop=stop, shutdown_early=shutdown_early):
                s.hello_state()
                if shutdown_early:
                    ready.wait(5)
                    try:
                        s.conn.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
                    stop.wait(5)
                    return
                while not stop.is_set():
                    try:
                        s.recv()
                    except (EOFError, OSError):
                        return

            server = FakeServer(script)
            try:
                canvas = Canvas(server.path)
            finally:
                ready.set()
            canvas._sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDTIMEO, struct.pack("ll", 0, 100_000))
            req = E.Message(b"", 1)

            def sender(canvas=canvas, started=started, errors=errors, req=req):
                started.set()
                for j in range(200):
                    try:
                        if j % 2 == 0:
                            canvas.send_message(b"x" * 64)
                        else:
                            canvas.reply(req, b"y")
                    except CanvasClosed:
                        return
                    except BaseException as err:
                        errors.append(err)
                        return

            worker = threading.Thread(target=sender)
            worker.start()
            try:
                self.assertTrue(started.wait(1))
                if i % 3:
                    time.sleep(0.0005 * (i % 5))
                canvas.close()
                worker.join(2)
                self.assertFalse(worker.is_alive())
                self.assertEqual(errors, [])
            finally:
                stop.set()
                canvas.close()
                worker.join(2)
                server.finish()

        # poll() son olayı boşaltırken _mark_closed() uyandırma baytı yutulmamalı.
        for _ in range(30):
            done = threading.Event()
            server = FakeServer(lambda s, done=done: (s.hello_state(), done.wait(5)))
            canvas = Canvas(server.path)
            try:
                while canvas.poll(0) is not None:
                    pass
                poller = select.poll()
                poller.register(canvas.fileno(), select.POLLIN)
                canvas._queue(E.Message(b"m"))
                worker = threading.Thread(target=canvas._mark_closed)
                worker.start()
                first = canvas.poll(0)
                worker.join(2)
                self.assertFalse(worker.is_alive())
                self.assertIsNotNone(first)
                if not isinstance(first, E.Close):
                    self.assertTrue(poller.poll(200))
                    self.assertIsInstance(canvas.poll(0), E.Close)
            finally:
                done.set()
                canvas.close()
                server.finish()
        self.assertNoLeak()

    def test_send_error_wakes_poll(self):
        done = threading.Event()
        server = FakeServer(lambda s: (s.hello_state(), done.wait(5)))
        canvas = Canvas(server.path)
        canvas._sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDTIMEO, struct.pack("ll", 0, 100_000))
        errors = []

        def sender():
            time.sleep(0.05)
            chunk = b"x" * (1024 * 1024)
            for _ in range(64):
                try:
                    canvas.send_message(chunk)
                except CanvasClosed as err:
                    errors.append(err)
                    return
                except BaseException as err:
                    errors.append(err)
                    return

        worker = threading.Thread(target=sender)
        worker.start()
        try:
            start = time.monotonic()
            events = list(canvas.events())
            elapsed = time.monotonic() - start
            self.assertLess(elapsed, 1.0)
            self.assertEqual([e.type for e in events], ["configure", "visible", "close"])
            worker.join(2)
            self.assertFalse(worker.is_alive())
            self.assertEqual(len(errors), 1)
            self.assertIsInstance(errors[0], CanvasClosed)
        finally:
            done.set()
            canvas.close()
            worker.join(2)
            server.finish()
        self.assertNoLeak()

    def test_read_frame_fd_leak_on_error_and_eof(self):
        for case in ("gecersiz_uzunluk", "eof", "fazla_fd"):
            with self.subTest(case=case):
                go = threading.Event()
                sent = threading.Event()
                checked = threading.Event()

                def script(s, case=case, go=go, sent=sent, checked=checked):
                    s.hello_state()
                    go.wait(5)
                    fds = []
                    try:
                        if case == "fazla_fd":
                            for _ in range(5):
                                fds.extend(os.pipe())
                            socket.send_fds(s.conn, [struct.pack("<I", 4)], fds)
                        else:
                            fds.extend(os.pipe())
                            length = 2**31 if case == "gecersiz_uzunluk" else 10
                            socket.send_fds(s.conn, [struct.pack("<I", length)], fds)
                    finally:
                        for fd in fds:
                            os.close(fd)
                    if case == "eof":
                        s.conn.shutdown(socket.SHUT_WR)
                    sent.set()
                    checked.wait(5)

                server = FakeServer(script)
                canvas = Canvas(server.path)
                try:
                    before_bad = open_fds()
                    go.set()
                    if case == "eof":
                        events = list(canvas.events())
                        self.assertEqual(events[-1].type, "close")
                    else:
                        with self.assertRaises(ProtocolError):
                            for _ in canvas.events():
                                pass
                    self.assertTrue(sent.wait(5))
                    # canvas.close() çağrılmadan önce de gelen FD'ler kapanmış olmalı.
                    self.assertEqual(open_fds(), before_bad)
                finally:
                    checked.set()
                    canvas.close()
                    server.finish()
                self.assertNoLeak()

        # Doğrudan FrameReader kullanımında da FD sızmamalı.
        for case in ("gecersiz_uzunluk", "eof", "fazla_fd"):
            with self.subTest(direct=case):
                a, b = socket.socketpair()
                reader = FrameReader()
                try:
                    before = open_fds()
                    fds = []
                    try:
                        if case == "fazla_fd":
                            for _ in range(5):
                                fds.extend(os.pipe())
                            socket.send_fds(b, [struct.pack("<I", 4)], fds)
                        else:
                            fds.extend(os.pipe())
                            length = 2**31 if case == "gecersiz_uzunluk" else 10
                            socket.send_fds(b, [struct.pack("<I", length)], fds)
                    finally:
                        for fd in fds:
                            os.close(fd)
                    if case == "eof":
                        b.shutdown(socket.SHUT_WR)
                        with self.assertRaises(EOFError):
                            reader.read(a)
                    else:
                        with self.assertRaises(ProtocolError):
                            reader.read(a)
                    self.assertEqual(reader.fds, [])
                    self.assertEqual(open_fds(), before)
                finally:
                    reader.close()
                    a.close()
                    b.close()
        self.assertNoLeak()

    def test_aevents_close_wakes_and_preserves_reused_fd(self):
        done = threading.Event()
        server = FakeServer(lambda s: (s.hello_state(), done.wait(5)))

        async def run():
            loop = asyncio.get_running_loop()
            canvas = Canvas(server.path)
            pairs = []
            target = None
            try:
                seen_visible = asyncio.Event()
                seen = []

                async def consume():
                    async for ev in canvas.aevents():
                        seen.append(ev.type)
                        if ev.type == "visible":
                            seen_visible.set()

                consumer = asyncio.create_task(consume())
                await asyncio.wait_for(seen_visible.wait(), 1.0)
                await asyncio.sleep(0.02)
                old_fd = canvas.fileno()
                canvas.close()

                peer = None
                for _ in range(4):
                    pair = socket.socketpair()
                    pairs.append(pair)
                    if pair[0].fileno() == old_fd:
                        target, peer = pair
                        break
                    if pair[1].fileno() == old_fd:
                        target, peer = pair[1], pair[0]
                        break
                self.assertIsNotNone(target)

                readable = asyncio.Event()
                loop.add_reader(target.fileno(), readable.set)
                try:
                    await asyncio.wait_for(consumer, 1.0)
                    peer.sendall(b"ok")
                    await asyncio.wait_for(readable.wait(), 1.0)
                finally:
                    loop.remove_reader(target.fileno())
                self.assertIn("visible", seen)
            finally:
                canvas.close()
                for a, b in pairs:
                    a.close()
                    b.close()
                done.set()

        try:
            asyncio.run(asyncio.wait_for(run(), 5.0))
        finally:
            done.set()
            server.finish()
        self.assertNoLeak()


class Drawing(unittest.TestCase):
    def setUp(self):
        self.buf = memoryview(bytearray(32 * 16 * 4))
        self.paint = Painter(self.buf, 32, 16)

    def px(self, x, y):
        return tuple(self.buf[(y * 32 + x) * 4 :][:4])

    def test_shapes_and_clipping(self):
        p = self.paint
        p.clear((1, 2, 3))
        self.assertEqual(self.px(31, 15), (1, 2, 3, 255))
        p.rect(-5, -5, 7, 7, (255, 0, 0))
        self.assertEqual((self.px(1, 1), self.px(2, 2)), ((255, 0, 0, 255), (1, 2, 3, 255)))
        p.line(-1000, 8, 10**9, 8, (0, 255, 0))
        self.assertEqual(self.px(20, 8), (0, 255, 0, 255))
        p.line(float("nan"), 0, 1, 1, (0, 0, 0))
        p.circle(16, 8, 5, (0, 0, 255))
        self.assertEqual(self.px(16, 8), (0, 0, 255, 255))
        p.circle(16, 8, 500, (9, 9, 9), fill=False, thickness=1)
        p.rect(10, 10, 4, 4, (255, 255, 255, 128))
        self.assertGreater(self.px(11, 11)[0], 100)
        p.rect(100, 100, 5, 5, (0, 0, 0))

    def test_text_builtin_turkish(self):
        from nvgui_canvas import font

        for ch in "çğıöşüÇĞİÖŞÜ":
            self.assertIn(ch, font.GLYPHS)
        self.paint.clear((0, 0, 0))
        width = self.paint.text(1, 1, "İğ", (255, 255, 255), size=11, font_name="builtin")
        self.assertEqual(width, 12)
        self.assertEqual(self.px(3, 1)[:3], (255, 255, 255))  # İ'nin noktası
        self.paint.text(30, 14, "taşan metin", (255, 255, 255), font_name="builtin")

    def test_bgra(self):
        p = Painter(self.buf, 32, 16, format="bgra8")
        p.clear((10, 20, 30))
        self.assertEqual(self.px(0, 0), (30, 20, 10, 255))


class ExampleTests(unittest.TestCase):
    def test_demo_clear_while_drawing(self):
        import importlib.util

        path = Path(__file__).resolve().parents[2] / "examples" / "python-canvas" / "main.py"
        spec = importlib.util.spec_from_file_location("nvgui_python_canvas_demo", path)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        class DummyCanvas:
            def send_message(self, data):
                pass

        demo = mod.Demo()
        canvas = DummyCanvas()
        demo.handle(canvas, E.Pointer("press", 10.0, 20.0, "left", False, False, False, False))
        self.assertTrue(demo.drawing)
        self.assertEqual(len(demo.strokes), 1)
        demo.handle(canvas, E.Key("c", "c", True, False, False, False, False, False, 46))
        self.assertFalse(demo.drawing)
        self.assertEqual(demo.strokes, [])
        self.assertFalse(demo.handle(canvas, E.Pointer("motion", 15.0, 25.0, None, False, False, False, False)))
        self.assertEqual(demo.strokes, [])


if __name__ == "__main__":
    unittest.main()
