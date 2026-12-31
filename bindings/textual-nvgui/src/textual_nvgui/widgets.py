"""Textual içinde nvgui resim ve video bileşenleri."""

from __future__ import annotations

import math
import os
from typing import Any

from rich.cells import cell_len, set_cell_size
from rich.segment import Segment
from rich.style import Style
from textual.events import Resize
from textual.message import Message
from textual.reactive import reactive
from textual.strip import Strip
from textual.widget import Widget

from ._bridge import MAX_COLS, MAX_ROWS, _Bridge, get_bridge, placeholder


def _opaque_background(widget: Widget) -> str | None:
    bg = widget.background_colors[1]
    if bg.a < 0.999:
        return None
    r, g, b = bg.clamped.rgb
    return f"#{r:02x}{g:02x}{b:02x}"


def _alt_strip(text: str, width: int, height: int, y: int, style: Style) -> Strip:
    if text and y == height // 2:
        tw = cell_len(text)
        if tw > width:
            text = set_cell_size(text, width)
            tw = cell_len(text)
        left = (width - tw) // 2
        right = width - tw - left
        return Strip([Segment(" " * left + text + " " * right, style)], width)
    return Strip.blank(width, style)


def _is_num(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def _clamp_volume(value: int) -> int:
    return max(0, min(100, int(value)))


class _NvguiMedia(Widget):
    """NvguiImage ve NvguiVideo ortak yaşam döngüsü ve çizimi."""

    _kind: str = ""
    path: reactive[str] = reactive("", init=False)

    def __init__(
        self,
        path: str | os.PathLike[str] = "",
        alt: str = "",
        *,
        name: str | None = None,
        id: str | None = None,
        classes: str | None = None,
        disabled: bool = False,
    ) -> None:
        super().__init__(name=name, id=id, classes=classes, disabled=disabled)
        self._alt = " ".join(alt.splitlines())
        self._bridge: _Bridge | None = None
        self._surface_id: int | None = None
        self._error: str | None = None
        self._last_set_key: tuple[Any, ...] | None = None
        self.set_reactive(_NvguiMedia.path, os.fspath(path) if path else "")

    def validate_path(self, value: str | os.PathLike[str]) -> str:
        return os.fspath(value) if value else ""

    def _has_path(self) -> bool:
        return bool(self.path)

    def _abs_path(self) -> str:
        return os.path.abspath(self.path) if self.path else ""

    def _set_payload_extra(self) -> dict[str, Any]:
        return {}

    def _emit_failed(self, message: str) -> None:
        raise NotImplementedError

    def _on_video_event(self, ev: dict[str, Any]) -> None:
        del ev

    @property
    def attached(self) -> bool:
        """nvgui penceresine bağlıysa True."""
        return self.is_mounted and self._bridge is not None and self._bridge.attached

    def on_mount(self) -> None:
        bridge = get_bridge(self.app)
        self._bridge = bridge
        self.app.theme_changed_signal.subscribe(self, self._on_theme_changed)
        bridge.register(self)
        self._sync()

    def on_unmount(self) -> None:
        self.app.theme_changed_signal.unsubscribe(self)
        bridge = self._bridge
        self._bridge = None
        if bridge is None:
            return
        if not self.app.is_running:
            bridge.close()
        else:
            bridge.unregister(self)
        self._surface_id = None
        self._last_set_key = None

    def on_resize(self, event: Resize) -> None:
        del event
        self._sync()

    def notify_style_update(self) -> None:
        super().notify_style_update()
        if self.is_mounted and self.app.is_running:
            self._sync()

    def _on_theme_changed(self, _theme: object) -> None:
        if self.is_mounted and self.app.is_running:
            self._sync()

    def watch_path(self, _old: str, new: str) -> None:
        self._error = None
        if not self.is_mounted:
            return
        bridge = self._bridge
        if bridge is not None:
            if not new:
                bridge.release_id(self)
            else:
                self._last_set_key = None
                bridge.ensure_id(self)
                self._sync()
        self.refresh()

    def _on_bridge_ready(self) -> None:
        self._sync()
        self.refresh()

    def _on_attached_changed(self) -> None:
        self.refresh()

    def _on_disconnect(self, refresh: bool) -> None:
        self._last_set_key = None
        if refresh:
            self.refresh()

    def _on_ready(self) -> None:
        if self._error is not None:
            self._error = None
            self.refresh()

    def _on_error(self, message: str) -> None:
        self._error = message
        self._emit_failed(message)
        self.refresh()

    def _sync(self) -> None:
        bridge = self._bridge
        if not self.is_mounted or bridge is None:
            return
        abs_path = self._abs_path()
        if not abs_path:
            bridge.release_id(self)
            return
        size = self.content_size
        if size.width <= 0 or size.height <= 0:
            if self._last_set_key is not None and self._surface_id is not None and bridge.ready:
                bridge.send_notify("remove", {"chan": bridge.chan, "id": self._surface_id})
                self._last_set_key = None
            return
        surf_id = bridge.ensure_id(self)
        if surf_id is None or not bridge.ready:
            return
        rows = min(size.height, MAX_ROWS)
        cols = min(size.width, MAX_COLS)
        bg = _opaque_background(self)
        key = (surf_id, self._kind, abs_path, rows, cols, bg)
        if key == self._last_set_key:
            return
        payload: dict[str, Any] = {
            "chan": bridge.chan,
            "id": surf_id,
            "kind": self._kind,
            "path": abs_path,
            "rows": rows,
            "cols": cols,
        }
        if bg is not None:
            payload["background"] = bg
        payload.update(self._set_payload_extra())
        if bridge.send_notify("set", payload):
            self._last_set_key = key

    def render_line(self, y: int) -> Strip:
        width, height = self.content_size
        style = self.rich_style
        if width <= 0 or height <= 0 or y < 0 or y >= height:
            return Strip.blank(max(0, width), style)
        surf_id = self._surface_id
        if (
            self.attached
            and surf_id is not None
            and self.path
            and self._error is None
        ):
            if y >= MAX_ROWS:
                return Strip.blank(width, style)
            cols = min(width, MAX_COLS)
            text = "".join(placeholder(surf_id, y, col) for col in range(cols))
            if cols < width:
                text += " " * (width - cols)
            return Strip([Segment(text, style)], width)
        return _alt_strip(self._alt, width, height, y, style)


class NvguiImage(_NvguiMedia):
    """CSS ile boyutlanan, nvgui tarafından çizilen resim bileşeni."""

    _kind = "image"

    class Failed(Message):
        """Yüzey yüklenemediğinde gönderilir."""

        def __init__(self, message: str) -> None:
            self.message = message
            super().__init__()

    def _emit_failed(self, message: str) -> None:
        self.post_message(self.Failed(message))


class NvguiVideo(_NvguiMedia):
    """CSS ile boyutlanan, nvgui tarafından çizilen video bileşeni."""

    _kind = "video"

    class Failed(Message):
        """Yüzey yüklenemediğinde gönderilir."""

        def __init__(self, message: str) -> None:
            self.message = message
            super().__init__()

    class Status(Message):
        """Video durum bildirimi."""

        def __init__(self, time: float, duration: float, paused: bool) -> None:
            super().__init__()
            self.time = time
            self.duration = duration
            self.paused = paused

    class Ended(Message):
        """Video sona erdiğinde gönderilir."""

    def __init__(
        self,
        path: str | os.PathLike[str] = "",
        alt: str = "",
        *,
        paused: bool = False,
        volume: int = 100,
        name: str | None = None,
        id: str | None = None,
        classes: str | None = None,
        disabled: bool = False,
    ) -> None:
        self._paused = bool(paused)
        self._paused_default = self._paused
        self._volume = _clamp_volume(volume)
        super().__init__(path, alt, name=name, id=id, classes=classes, disabled=disabled)

    def _emit_failed(self, message: str) -> None:
        self.post_message(self.Failed(message))

    def watch_path(self, _old: str, new: str) -> None:
        # Yeni dosya baştan başlar; duraklatma eskisine aitti.
        self._paused = self._paused_default
        super().watch_path(_old, new)

    def _set_payload_extra(self) -> dict[str, Any]:
        return {"paused": self._paused, "volume": self._volume}

    def _send_video(self, **fields: Any) -> None:
        bridge = self._bridge
        if bridge is not None and bridge.ready and self._surface_id is not None and self._last_set_key is not None:
            payload: dict[str, Any] = {"chan": bridge.chan, "id": self._surface_id}
            payload.update(fields)
            bridge.send_notify("video", payload)

    @property
    def paused(self) -> bool:
        """Son bilinen duraklatma durumu."""
        return self._paused

    @property
    def volume(self) -> int:
        """Ses seviyesi (0..100)."""
        return self._volume

    @volume.setter
    def volume(self, value: int) -> None:
        self._volume = _clamp_volume(value)
        self._send_video(volume=self._volume)

    def play(self) -> None:
        """Videoyu oynatır."""
        self._paused = False
        self._send_video(pause=False)

    def pause(self) -> None:
        """Videoyu duraklatır."""
        self._paused = True
        self._send_video(pause=True)

    def toggle(self) -> None:
        """Oynatma/duraklatma durumunu değiştirir."""
        if self._paused:
            self.play()
        else:
            self.pause()

    def seek(self, seconds: float) -> None:
        """Mutlak saniye konumuna atlar."""
        if math.isfinite(seconds):
            self._send_video(seek=float(seconds), relative=False)

    def seek_by(self, seconds: float) -> None:
        """Göreli saniye kadar atlar."""
        if math.isfinite(seconds):
            self._send_video(seek=float(seconds), relative=True)

    def _on_video_event(self, ev: dict[str, Any]) -> None:
        raw_time = ev.get("time")
        raw_dur = ev.get("duration")
        raw_paused = ev.get("paused")
        has_status = _is_num(raw_time) or _is_num(raw_dur) or isinstance(raw_paused, bool)
        if isinstance(raw_paused, bool):
            self._paused = raw_paused
        if has_status:
            cur_time = float(raw_time) if _is_num(raw_time) else 0.0
            cur_dur = float(raw_dur) if _is_num(raw_dur) else 0.0
            self.post_message(self.Status(cur_time, cur_dur, self._paused))
        if ev.get("ended") is True:
            self.post_message(self.Ended())
