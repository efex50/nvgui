#!/usr/bin/env python3
"""Canvas SDK örneği: metin, şekiller, yeniden boyutlanma, fare ile çizim ve klavye.

nvgui içinde:  :lua require("nvgui").canvas({ script = "examples/python-canvas/main.py" })

Fare: sol tuşla çiz. Klavye (`i` ile içine gir): 1/2/3 renk, c temizle, yazdığın
harfler üstte görünür. Çıkış: Esc Esc.
"""

from __future__ import annotations

import sys
from pathlib import Path

try:
    from nvgui_canvas import Canvas, Painter
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "python"))
    from nvgui_canvas import Canvas, Painter

BACKGROUND = (20, 20, 30)
COLORS = {"1": (90, 170, 255), "2": (255, 210, 60), "3": (240, 100, 200)}


class Demo:
    def __init__(self) -> None:
        self.strokes: list[tuple[tuple[int, int, int], list[tuple[float, float]]]] = []
        self.color = COLORS["1"]
        self.drawing = False
        self.typed = ""
        self.status = "hazır"

    def handle(self, canvas: Canvas, ev) -> bool:
        """Olayı işler; yeniden çizim gerekiyorsa True."""
        if ev.type == "pointer":
            if ev.kind == "press" and ev.button == "left":
                self.drawing = True
                self.strokes.append((self.color, [(ev.x, ev.y)]))
                canvas.send_message(f"tıklama {int(ev.x)} {int(ev.y)}")
                return True
            if ev.kind == "release" and ev.button == "left":
                self.drawing = False
            if ev.kind == "motion" and self.drawing and self.strokes:
                self.strokes[-1][1].append((ev.x, ev.y))
                return True
            return False
        if ev.type == "key" and ev.pressed:
            if ev.key == "c" and not ev.ctrl:
                self.strokes.clear()
                self.drawing = False
                self.typed = ""
            elif ev.text in COLORS:
                self.color = COLORS[ev.text]
            elif ev.key == "BackSpace":
                self.typed = self.typed[:-1]
            elif ev.text and ev.text.isprintable():
                self.typed = (self.typed + ev.text)[-60:]
            return True
        if ev.type == "scroll":
            self.status = f"tekerlek {ev.dy:+.0f}"
            return True
        if ev.type == "focus":
            self.status = "klavye burada" if ev.focused else "klavye Neovim'de"
            return True
        if ev.type == "message":
            if ev.request is not None:
                canvas.reply(ev, f"{len(self.strokes)} çizgi, yazılan: {self.typed}")
                return False
            self.status = ev.text
            return True
        return ev.type in ("configure", "visible")

    def draw(self, canvas: Canvas) -> None:
        buffer = canvas.acquire(timeout=1.0)
        if buffer is None:
            return  # görünmüyor ya da boş tampon henüz dönmedi
        paint = Painter.for_canvas(canvas, buffer)
        width, height = canvas.buffer_size
        paint.clear(BACKGROUND)
        paint.rect(20, 60, 120, 80, (220, 40, 40))
        paint.rect(160, 60, 120, 80, (255, 255, 255), fill=False, thickness=3)
        paint.circle(360, 100, 40, (40, 200, 90))
        paint.line(440, 60, 560, 140, (255, 170, 0), thickness=4)
        # Sağ alt köşedeki kare yeniden boyutlanmayı görünür kılar.
        paint.rect(width - 40, height - 40, 30, 30, (0, 230, 230))
        paint.text(20, 16, f"nvgui Canvas  {width}x{height}  çğıöşü", (235, 235, 235), size=22)
        paint.text(20, 160, f"Yazılan: {self.typed}", (200, 200, 120), size=18)
        paint.text(20, 190, self.status, (150, 150, 170), size=14)
        for color, points in self.strokes:
            if len(points) == 1:
                paint.circle(*points[0], 6, color)
            for (x0, y0), (x1, y1) in zip(points, points[1:]):
                paint.line(x0, y0, x1, y1, color, thickness=6)
        canvas.commit()


def main() -> None:
    demo = Demo()
    with Canvas() as canvas:
        for ev in canvas.events():
            if demo.handle(canvas, ev):
                # Biriken olaylar tek karede çizilsin.
                while (more := canvas.poll()) is not None:
                    if more.type == "close":
                        return
                    demo.handle(canvas, more)
                demo.draw(canvas)


if __name__ == "__main__":
    main()
