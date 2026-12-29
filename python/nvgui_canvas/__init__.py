"""nvgui Canvas SDK'sı: harici üretici süreçten Neovim bölmesine çizim.

Yalnız standart kitaplık; Python 3.10+. Kılavuz: docs/CANVAS_SDK.md.
"""

from ._events import Close, Configure, Event, Focus, Key, Message, Pointer, Scroll, Viewport, Visible
from ._wire import ProtocolError
from .canvas import PROTOCOL_VERSION, Canvas, CanvasClosed, CanvasError, ProtocolVersionError
from .draw import Painter

__version__ = "0.1.0"

__all__ = [
    "Canvas",
    "CanvasClosed",
    "CanvasError",
    "Close",
    "Configure",
    "Event",
    "Focus",
    "Key",
    "Message",
    "PROTOCOL_VERSION",
    "Painter",
    "Pointer",
    "ProtocolError",
    "ProtocolVersionError",
    "Scroll",
    "Viewport",
    "Visible",
]
