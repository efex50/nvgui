"""Sözleşmeyi uygulayan sahte Neovim Unix soket sunucusu (yalnız testler için)."""

from __future__ import annotations

import asyncio
import tempfile
from pathlib import Path
from typing import Any

from textual_nvgui._msgpack import DecodeError, Incomplete, pack, unpack_one


class FakeNvimServer:
    """msgpack-rpc üzerinde `nvim_get_api_info` ve `nvgui.embed.*` çağrılarını kaydeder."""

    def __init__(
        self,
        *,
        chan: int = 7,
        attached: bool = True,
        hello_result: dict[str, Any] | None = None,
        hello_error: Any = None,
        fragment_size: int = 0,
    ) -> None:
        self.chan = chan
        self.attached = attached
        self.hello_result = hello_result
        self.hello_error = hello_error
        self.fragment_size = fragment_size

        self._tmpdir = tempfile.TemporaryDirectory(prefix="nvgui-t-")
        self.sock_path = str(Path(self._tmpdir.name) / "nvim.sock")
        self._server: asyncio.AbstractServer | None = None
        self._writers: list[asyncio.StreamWriter] = []
        self._clients_tasks: list[asyncio.Task[None]] = []

        self.calls: list[tuple[str, dict[str, Any]]] = []
        self.responses: list[tuple[int, Any, Any]] = []
        self.call_event = asyncio.Event()
        self.response_event = asyncio.Event()
        self.connected = asyncio.Event()

    async def start(self) -> None:
        self._server = await asyncio.start_unix_server(self._handle_client, path=self.sock_path)

    async def stop(self) -> None:
        for writer in list(self._writers):
            writer.close()
        for task in list(self._clients_tasks):
            task.cancel()
        if self._clients_tasks:
            await asyncio.gather(*self._clients_tasks, return_exceptions=True)
        if self._server is not None:
            self._server.close()
            await self._server.wait_closed()
        self._tmpdir.cleanup()

    async def kill_clients(self) -> None:
        for writer in list(self._writers):
            writer.close()
        self._writers.clear()

    def by_name(self, name: str) -> list[dict[str, Any]]:
        return [payload for kind, payload in self.calls if kind == name]

    async def wait_for(self, name: str, count: int = 1, timeout: float = 5.0) -> list[dict[str, Any]]:
        async def _poll() -> list[dict[str, Any]]:
            while True:
                found = self.by_name(name)
                if len(found) >= count:
                    return found
                self.call_event.clear()
                await self.call_event.wait()

        return await asyncio.wait_for(_poll(), timeout=timeout)

    async def _send_raw(self, writer: asyncio.StreamWriter, msg: Any) -> None:
        data = pack(msg)
        if self.fragment_size > 0:
            for i in range(0, len(data), self.fragment_size):
                writer.write(data[i : i + self.fragment_size])
                await writer.drain()
                await asyncio.sleep(0)
        else:
            writer.write(data)
            await writer.drain()

    async def send_event(self, payload: dict[str, Any]) -> None:
        for writer in list(self._writers):
            if not writer.is_closing():
                await self._send_raw(writer, [2, "nvgui_embed", [payload]])

    async def send_request(self, msgid: int, method: str, params: list[Any]) -> None:
        for writer in list(self._writers):
            if not writer.is_closing():
                await self._send_raw(writer, [0, msgid, method, params])

    async def _handle_client(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self._writers.append(writer)
        self.connected.set()
        task = asyncio.current_task()
        if task is not None:
            self._clients_tasks.append(task)
        buf = bytearray()
        try:
            while True:
                chunk = await reader.read(4096)
                if not chunk:
                    break
                buf += chunk
                pos = 0
                while pos < len(buf):
                    try:
                        msg, next_pos = unpack_one(buf, pos)
                    except Incomplete:
                        break
                    except DecodeError:
                        return
                    pos = next_pos
                    await self._dispatch(writer, msg)
                if pos:
                    del buf[:pos]
        except (OSError, ConnectionError, asyncio.CancelledError):
            pass
        finally:
            if writer in self._writers:
                self._writers.remove(writer)
            writer.close()

    async def _dispatch(self, writer: asyncio.StreamWriter, msg: Any) -> None:
        if not isinstance(msg, list) or len(msg) < 3:
            return
        tag = msg[0]
        if tag == 0 and len(msg) == 4:
            msgid, method, params = msg[1], msg[2], msg[3]
            if method == "nvim_get_api_info":
                await self._send_raw(writer, [1, msgid, None, [self.chan, {"version": {"api_level": 12}}]])
            elif method == "nvim_exec_lua" and isinstance(params, list) and len(params) == 2:
                code, args = params
                if "hello" in code and isinstance(args, list) and args:
                    self.calls.append(("hello", args[0]))
                    self.call_event.set()
                    if self.hello_error is not None:
                        await self._send_raw(writer, [1, msgid, self.hello_error, None])
                    else:
                        res = self.hello_result if self.hello_result is not None else {
                            "ok": True,
                            "attached": self.attached,
                        }
                        await self._send_raw(writer, [1, msgid, None, res])
                else:
                    await self._send_raw(writer, [1, msgid, "bilinmeyen lua", None])
            else:
                await self._send_raw(writer, [1, msgid, "bilinmeyen method", None])
        elif tag == 2 and len(msg) == 3:
            method, params = msg[1], msg[2]
            if method == "nvim_exec_lua" and isinstance(params, list) and len(params) == 2:
                code, args = params
                prefix = 'require("nvgui.embed").'
                if isinstance(code, str) and code.startswith(prefix) and code.endswith("(...)"):
                    name = code[len(prefix) : -len("(...)")]
                    payload = args[0] if isinstance(args, list) and args else {}
                    self.calls.append((name, payload))
                    self.call_event.set()
        elif tag == 1 and len(msg) == 4:
            self.responses.append((msg[1], msg[2], msg[3]))
            self.response_event.set()


def expected_cell(surf_id: int, row: int, col: int) -> str:
    return (
        "\U0010eeee"
        + chr(0x0300 + surf_id)
        + chr(0x0300 + row)
        + chr(0x0300 + (col // 112))
        + chr(0x0300 + (col % 112))
    )


def render_screen_strips(app: Any) -> list[Any]:
    return app.screen._compositor.render_strips(app.screen.size)
