"""Uygulama (App) başına tek async Neovim msgpack-rpc bağlantısı."""

from __future__ import annotations

import asyncio
import os
import weakref
from typing import TYPE_CHECKING, Any

from ._msgpack import DecodeError, Incomplete, pack, unpack_one

if TYPE_CHECKING:
    from textual.app import App

    from .widgets import _NvguiMedia

MAX_SURFACES = 111
MAX_ROWS = 112
MAX_COLS = 2000
MAX_BUF = 16 * 1024 * 1024
HANDSHAKE_TIMEOUT = 5.0

_PH = "\U0010eeee"
_DIACRITICS = tuple(chr(0x0300 + n) for n in range(112))

_BRIDGES: weakref.WeakKeyDictionary[Any, _Bridge] = weakref.WeakKeyDictionary()


def placeholder(surface_id: int, row: int, col: int) -> str:
    """Tek hücrelik yer tutucu dizgesi (5 kod noktası, genişlik 1)."""
    return f"{_PH}{_DIACRITICS[surface_id]}{_DIACRITICS[row]}{_DIACRITICS[col // 112]}{_DIACRITICS[col % 112]}"


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def get_bridge(app: App[Any]) -> _Bridge:
    bridge = _BRIDGES.get(app)
    if bridge is None:
        bridge = _Bridge(app)
        _BRIDGES[app] = bridge
    return bridge


class _Bridge:
    """Textual App ile `$NVIM` soketi arasındaki tembel msgpack-rpc köprüsü."""

    def __init__(self, app: App[Any]) -> None:
        self._app_ref = weakref.ref(app)
        self._attached = False
        self._ready = False
        self._chan: int | None = None
        self._started = False
        self._closed = False
        self._bye_sent = False
        self._watch_active = False

        self._used_ids: set[int] = set()
        self._widgets: set[_NvguiMedia] = set()
        self._widgets_by_id: dict[int, _NvguiMedia] = {}

        self._reader: asyncio.StreamReader | None = None
        self._writer: asyncio.StreamWriter | None = None
        self._task: asyncio.Task[None] | None = None
        self._pending: dict[int, asyncio.Future[tuple[Any, Any]]] = {}
        self._next_msgid = 1

    @property
    def attached(self) -> bool:
        return self._attached

    @property
    def ready(self) -> bool:
        return self._ready and self._chan is not None

    @property
    def chan(self) -> int | None:
        return self._chan

    def _ensure_started(self) -> None:
        if self._started or self._closed:
            return
        self._started = True
        self._arm_shutdown_watch()
        sock_path = os.environ.get("NVIM", "")
        if not sock_path:
            return
        self._task = asyncio.create_task(self._run(sock_path), name="textual-nvgui-bridge")

    def _arm_shutdown_watch(self) -> None:
        app = self._app_ref()
        if app is None or self._closed or self._watch_active:
            return
        self._watch_active = True
        app.run_worker(self._watch_shutdown(), name="textual-nvgui-shutdown", exit_on_error=False)

    async def _watch_shutdown(self) -> None:
        # Köprü görevi app.workers.cancel_all() ile ölmesin; yalnız kapanışta bye gönderilir.
        try:
            await asyncio.Event().wait()
        except asyncio.CancelledError:
            self._watch_active = False
            app = self._app_ref()
            if app is None or not app.is_running:
                self.close()
            elif not self._closed:
                app.call_later(self._arm_shutdown_watch)
            raise

    def register(self, widget: _NvguiMedia) -> None:
        self._ensure_started()
        self._widgets.add(widget)
        if widget._has_path():
            self.ensure_id(widget)

    def ensure_id(self, widget: _NvguiMedia) -> int | None:
        if widget._surface_id is not None:
            return widget._surface_id
        for surf_id in range(1, MAX_SURFACES + 1):
            if surf_id not in self._used_ids:
                self._used_ids.add(surf_id)
                self._widgets_by_id[surf_id] = widget
                widget._surface_id = surf_id
                return surf_id
        return None

    def release_id(self, widget: _NvguiMedia) -> None:
        surf_id = widget._surface_id
        if surf_id is None:
            return
        if widget._last_set_key is not None and self.ready:
            self.send_notify("remove", {"chan": self._chan, "id": surf_id})
        widget._last_set_key = None
        widget._surface_id = None
        self._widgets_by_id.pop(surf_id, None)
        self._used_ids.discard(surf_id)

    def unregister(self, widget: _NvguiMedia) -> None:
        self._widgets.discard(widget)
        self.release_id(widget)

    def send_notify(self, name: str, payload: dict[str, Any]) -> bool:
        code = f'require("nvgui.embed").{name}(...)'
        return self._send_raw(pack([2, "nvim_exec_lua", [code, [payload]]]))

    def _send_raw(self, data: bytes) -> bool:
        writer = self._writer
        if writer is None or writer.is_closing():
            return False
        try:
            writer.write(data)
        except (OSError, RuntimeError):
            return False
        return True

    def _close_transport(self) -> None:
        writer = self._writer
        if writer is not None and not writer.is_closing():
            try:
                writer.close()
            except (OSError, RuntimeError):
                pass

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        if self.ready and not self._bye_sent and self._chan is not None:
            self._bye_sent = True
            self.send_notify("bye", {"chan": self._chan})
        writer = self._writer
        self._writer = None
        self._reader = None
        self._ready = False
        self._attached = False
        self._chan = None
        self._fail_pending()
        if writer is not None:
            try:
                writer.close()
            except (OSError, RuntimeError):
                pass
        task = self._task
        self._task = None
        if task is not None and not task.done():
            task.cancel()

    def _fail_pending(self) -> None:
        for fut in self._pending.values():
            if not fut.done():
                fut.set_result(("bağlantı kapandı", None))
        self._pending.clear()

    def _disconnect(self) -> None:
        self._close_transport()
        self._writer = None
        self._reader = None
        self._ready = False
        self._chan = None
        was_attached = self._attached
        self._attached = False
        for widget in list(self._widgets):
            widget._on_disconnect(was_attached)

    async def _request(self, method: str, params: list[Any]) -> tuple[Any, Any]:
        msgid = self._next_msgid
        self._next_msgid += 1
        loop = asyncio.get_running_loop()
        fut: asyncio.Future[tuple[Any, Any]] = loop.create_future()
        self._pending[msgid] = fut
        if not self._send_raw(pack([0, msgid, method, params])):
            self._pending.pop(msgid, None)
            return ("yazılamadı", None)
        try:
            return await asyncio.wait_for(fut, timeout=HANDSHAKE_TIMEOUT)
        except asyncio.TimeoutError:
            self._pending.pop(msgid, None)
            return ("zaman aşımı", None)

    async def _handshake(self) -> None:
        err, result = await self._request("nvim_get_api_info", [])
        if self._closed:
            return
        if err is not None or not isinstance(result, list) or not result or not _is_int(result[0]) or result[0] <= 0:
            self._close_transport()
            return
        chan = result[0]
        self._chan = chan

        hello_arg = {"chan": chan, "pid": os.getpid(), "v": 1}
        err, result = await self._request(
            "nvim_exec_lua",
            ['return require("nvgui.embed").hello(...)', [hello_arg]],
        )
        if self._closed:
            return
        if err is not None or not isinstance(result, dict) or result.get("ok") is not True:
            self._chan = None
            self._close_transport()
            return

        self._ready = True
        self._attached = result.get("attached") is True
        for widget in list(self._widgets):
            widget._on_bridge_ready()

    async def _run(self, sock_path: str) -> None:
        try:
            reader, writer = await asyncio.open_unix_connection(sock_path)
        except (OSError, ValueError):
            return
        if self._closed:
            writer.close()
            return
        self._reader = reader
        self._writer = writer
        handshake_task = asyncio.create_task(self._handshake(), name="textual-nvgui-handshake")
        try:
            await self._read_loop(reader)
        except asyncio.CancelledError:
            raise
        finally:
            handshake_task.cancel()
            try:
                await handshake_task
            except (asyncio.CancelledError, Exception):
                pass
            self._fail_pending()
            if not self._closed:
                self._disconnect()

    async def _read_loop(self, reader: asyncio.StreamReader) -> None:
        buf = bytearray()
        while not self._closed:
            try:
                chunk = await reader.read(65536)
            except (OSError, ConnectionError):
                break
            if not chunk:
                break
            buf += chunk
            if len(buf) > MAX_BUF:
                break
            pos = 0
            bad = False
            while pos < len(buf):
                try:
                    msg, next_pos = unpack_one(buf, pos)
                except Incomplete:
                    break
                except DecodeError:
                    bad = True
                    break
                pos = next_pos
                self._handle_message(msg)
            if pos:
                del buf[:pos]
            if bad:
                break

    def _handle_message(self, msg: Any) -> None:
        if not isinstance(msg, list) or len(msg) < 3 or not _is_int(msg[0]):
            return
        kind = msg[0]
        if kind == 1:
            if len(msg) == 4 and _is_int(msg[1]):
                fut = self._pending.pop(msg[1], None)
                if fut is not None and not fut.done():
                    fut.set_result((msg[2], msg[3]))
        elif kind == 2:
            if len(msg) == 3 and msg[1] == "nvgui_embed":
                params = msg[2]
                if isinstance(params, list) and params and isinstance(params[0], dict):
                    self._handle_event(params[0])
        elif kind == 0:
            # Sunucudan gelen istekler desteklenmez; sözleşme gereği hata yanıtlanır.
            if len(msg) == 4 and _is_int(msg[1]):
                self._send_raw(pack([1, msg[1], "desteklenmeyen istek", None]))

    def _handle_event(self, ev: dict[str, Any]) -> None:
        event = ev.get("event")
        if event == "attached":
            attached = ev.get("attached")
            if isinstance(attached, bool) and attached != self._attached:
                self._attached = attached
                for widget in list(self._widgets):
                    widget._on_attached_changed()
            return
        surf_id = ev.get("id")
        if not _is_int(surf_id):
            return
        widget = self._widgets_by_id.get(surf_id)
        if widget is None:
            return
        if event == "ready":
            widget._on_ready()
        elif event == "error":
            raw_msg = ev.get("message")
            text = raw_msg if isinstance(raw_msg, str) else str(raw_msg or "yüzey hatası")
            widget._on_error(text)
        elif event == "video":
            widget._on_video_event(ev)
