"""Tampona dikdörtgen, çizgi, daire ve metin çizen küçük yardımcı."""

from __future__ import annotations

import math
from typing import Any

from . import font

Color = tuple[int, ...]

# DejaVu Türkçe harfleri kesin içerir; yoksa Pillow'un gömülü yazı tipine düşülür.
_TTF_NAMES = ("DejaVuSans.ttf", "NotoSans-Regular.ttf", "LiberationSans-Regular.ttf")


def _load_pillow() -> Any:
    try:
        from PIL import Image, ImageDraw, ImageFont
    except ImportError:
        return None
    return Image, ImageDraw, ImageFont


class Painter:
    """`canvas.acquire()` görünümüne çizer. Her şey tampon sınırlarına kırpılır.

    Renkler `(r, g, b)` ya da `(r, g, b, a)`; alfa mevcut pikselle harmanlanır.
    """

    def __init__(
        self,
        buffer: memoryview,
        width: int,
        height: int,
        stride: int | None = None,
        format: str = "rgba8",
    ) -> None:
        self.buffer = buffer
        self.width, self.height = width, height
        self.stride = stride if stride is not None else width * 4
        if len(buffer) < self.stride * height:
            raise ValueError("tampon verilen boyuttan küçük")
        self._bgr = format.startswith("bgr")

    @classmethod
    def for_canvas(cls, canvas: Any, buffer: memoryview) -> Painter:
        width, height = canvas.buffer_size
        return cls(buffer, width, height, canvas.stride, canvas.format)

    def _pixel(self, color: Color) -> bytes:
        r, g, b = color[:3]
        a = color[3] if len(color) > 3 else 255
        return bytes((b, g, r, a) if self._bgr else (r, g, b, a))

    def _span(self, x0: int, x1: int, y: int, color: Color) -> None:
        """`[x0, x1)` yatay parçası."""
        if not 0 <= y < self.height:
            return
        x0, x1 = max(x0, 0), min(x1, self.width)
        if x1 <= x0:
            return
        start, end = y * self.stride + x0 * 4, y * self.stride + x1 * 4
        alpha = color[3] if len(color) > 3 else 255
        if alpha >= 255:
            self.buffer[start:end] = self._pixel(color) * (x1 - x0)
            return
        src = self._pixel(color)
        for off in range(start, end, 4):
            for i in range(3):
                self.buffer[off + i] = (src[i] * alpha + self.buffer[off + i] * (255 - alpha)) // 255
            self.buffer[off + 3] = 255

    def clear(self, color: Color = (0, 0, 0)) -> None:
        row = self._pixel(color) * self.width
        for y in range(self.height):
            self.buffer[y * self.stride : y * self.stride + len(row)] = row

    def rect(self, x: float, y: float, w: float, h: float, color: Color, fill: bool = True, thickness: int = 1) -> None:
        x0, y0, x1, y1 = int(x), int(y), int(x + w), int(y + h)
        if x1 <= x0 or y1 <= y0:
            return
        if not fill:
            t = max(1, min(thickness, x1 - x0, y1 - y0))
            self.rect(x0, y0, x1 - x0, t, color)
            self.rect(x0, y1 - t, x1 - x0, t, color)
            self.rect(x0, y0 + t, t, y1 - y0 - 2 * t, color)
            self.rect(x1 - t, y0 + t, t, y1 - y0 - 2 * t, color)
            return
        for row in range(max(y0, 0), min(y1, self.height)):
            self._span(x0, x1, row, color)

    def line(self, x0: float, y0: float, x1: float, y1: float, color: Color, thickness: int = 1) -> None:
        # Çok uzaktaki uçlar döngüyü uzatmasın diye önce tampona kırpılır.
        clipped = _clip(x0, y0, x1, y1, -thickness, -thickness, self.width + thickness, self.height + thickness)
        if clipped is None:
            return
        ax, ay, bx, by = (round(v) for v in clipped)
        dx, dy = abs(bx - ax), -abs(by - ay)
        sx, sy = 1 if ax < bx else -1, 1 if ay < by else -1
        err = dx + dy
        half = thickness // 2
        while True:
            for row in range(ay - half, ay - half + thickness):
                self._span(ax - half, ax - half + thickness, row, color)
            if ax == bx and ay == by:
                return
            twice = 2 * err
            if twice >= dy:
                err += dy
                ax += sx
            if twice <= dx:
                err += dx
                ay += sy

    def circle(self, cx: float, cy: float, radius: float, color: Color, fill: bool = True, thickness: int = 1) -> None:
        r = float(radius)
        if r <= 0:
            return
        inner = 0.0 if fill else max(0.0, r - thickness)
        for row in range(max(int(cy - r), 0), min(int(cy + r) + 1, self.height)):
            dy = row + 0.5 - cy
            if abs(dy) > r:
                continue
            half = math.sqrt(r * r - dy * dy)
            left, right = round(cx - half), round(cx + half)
            if abs(dy) < inner:
                hole = math.sqrt(inner * inner - dy * dy)
                self._span(left, round(cx - hole), row, color)
                self._span(round(cx + hole), right, row, color)
            else:
                self._span(left, right, row, color)

    def text(self, x: float, y: float, text: str, color: Color, size: int = 16, font_name: str = "auto") -> int:
        """`(x, y)` sol üstünden yazar; metnin piksel genişliğini döndürür.

        `font_name`: "auto" (Pillow varsa TrueType), "builtin" ya da bir TTF yolu.
        """
        pillow = _load_pillow() if font_name != "builtin" else None
        if pillow is None:
            if font_name not in ("auto", "builtin"):
                raise RuntimeError("TTF yazı tipi için Pillow gerekir")
            return self._bitmap_text(int(x), int(y), text, color, max(1, round(size / font.HEIGHT)))
        return self._pillow_text(pillow, int(x), int(y), text, color, size, font_name)

    def _bitmap_text(self, x: int, y: int, text: str, color: Color, scale: int) -> int:
        pen = x
        for ch in text:
            if pen >= self.width:
                break
            for col, bits in enumerate(font.GLYPHS.get(ch, font.UNKNOWN)):
                for row in range(font.HEIGHT):
                    if bits >> row & 1:
                        self.rect(pen + col * scale, y + row * scale, scale, scale, color)
            pen += font.ADVANCE * scale
        return len(text) * font.ADVANCE * scale

    def _pillow_text(self, pillow: Any, x: int, y: int, text: str, color: Color, size: int, name: str) -> int:
        image_mod, draw_mod, font_mod = pillow
        face = None
        for candidate in _TTF_NAMES if name == "auto" else (name,):
            try:
                face = font_mod.truetype(candidate, size)
                break
            except OSError:
                if name != "auto":
                    raise
        if face is None:
            face = font_mod.load_default(size)
        _, _, right, bottom = face.getbbox(text)
        width, height = max(1, int(right)), max(1, int(bottom))
        mask = image_mod.new("L", (width, height), 0)
        draw_mod.Draw(mask).text((0, 0), text, font=face, fill=255)
        data = mask.tobytes()
        base = color[3] if len(color) > 3 else 255
        for row in range(max(0, -y), min(height, self.height - y)):
            for col in range(max(0, -x), min(width, self.width - x)):
                alpha = data[row * width + col] * base // 255
                if alpha:
                    self._span(x + col, x + col + 1, y + row, (*color[:3], alpha))
        return width


def _clip(x0: float, y0: float, x1: float, y1: float, left: float, top: float, right: float, bottom: float) -> tuple[float, float, float, float] | None:
    """Liang-Barsky doğru kırpma; dışarıda kalan ya da sonlu olmayan doğru None."""
    if not all(math.isfinite(v) for v in (x0, y0, x1, y1)):
        return None
    dx, dy = x1 - x0, y1 - y0
    t0, t1 = 0.0, 1.0
    for p, q in ((-dx, x0 - left), (dx, right - x0), (-dy, y0 - top), (dy, bottom - y0)):
        if p == 0:
            if q < 0:
                return None
            continue
        t = q / p
        if p < 0:
            t0 = max(t0, t)
        else:
            t1 = min(t1, t)
        if t0 > t1:
            return None
    return x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy
