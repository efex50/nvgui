"""Olay türleri. `type` alanı olayın adıdır: `if ev.type == "key": ...`."""

from __future__ import annotations

from dataclasses import dataclass
from typing import ClassVar, Union


@dataclass(frozen=True)
class Configure:
    """Pencere boyutu (fiziksel piksel) ve ölçeği; bağlanınca bir kez de gelir."""

    type: ClassVar[str] = "configure"
    width: int
    height: int
    scale: float


@dataclass(frozen=True)
class Key:
    """Canvas'a girilmişken (`i`) basılan tuş; `key` xkb adıdır ("a", "Return", "Left")."""

    type: ClassVar[str] = "key"
    key: str
    text: str | None
    pressed: bool
    repeat: bool
    shift: bool
    ctrl: bool
    alt: bool
    logo: bool
    #: Fiziksel tuş kodu (evdev).
    code: int


@dataclass(frozen=True)
class Pointer:
    """`kind`: "motion", "press", "release" ya da "leave". Koordinat tampon pikselidir."""

    type: ClassVar[str] = "pointer"
    kind: str
    x: float
    y: float
    #: "left", "right", "middle", "back", "forward" ya da None (hareket, ayrılma).
    button: str | None
    shift: bool
    ctrl: bool
    alt: bool
    logo: bool


@dataclass(frozen=True)
class Scroll:
    """Tekerlek; `dx`/`dy` piksel, artı `dy` aşağı."""

    type: ClassVar[str] = "scroll"
    x: float
    y: float
    dx: float
    dy: float
    shift: bool
    ctrl: bool
    alt: bool
    logo: bool


@dataclass(frozen=True)
class Focus:
    """Klavye canvas'a geçti ya da canvas'tan ayrıldı."""

    type: ClassVar[str] = "focus"
    focused: bool


@dataclass(frozen=True)
class Visible:
    """Surface herhangi bir pencerede görünüyor mu."""

    type: ClassVar[str] = "visible"
    visible: bool


@dataclass(frozen=True)
class Message:
    """Lua eklentisinden gelen ileti. `request` doluysa `canvas.reply(ev, ...)` beklenir."""

    type: ClassVar[str] = "message"
    data: bytes
    request: int | None = None

    @property
    def text(self) -> str:
        return self.data.decode("utf-8", "replace")


@dataclass(frozen=True)
class Viewport:
    """Proxy buffer'daki kaydırma/yakınlaştırma (`hjkl`, `+`, `-`)."""

    type: ClassVar[str] = "viewport"
    scroll_x: float
    scroll_y: float
    zoom: float
    width: int
    height: int


@dataclass(frozen=True)
class Close:
    """Oturum surface'i kapattı; döngü biter."""

    type: ClassVar[str] = "close"


Event = Union[Configure, Key, Pointer, Scroll, Focus, Visible, Message, Viewport, Close]
