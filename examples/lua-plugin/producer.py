"""Lua eklentisi örneğinin üreticisi: sayaç çizer, iletileri ve istekleri yanıtlar."""

from nvgui_canvas import Canvas, Painter

count = 0
label = "Lua'dan ileti bekleniyor"

with Canvas() as canvas:
    for ev in canvas.events():
        if ev.type == "message":
            if ev.request is not None:
                canvas.reply(ev, f"sayaç={count}")
                continue
            count += 1
            label = ev.text
            canvas.send_message(f"alındı: {ev.text}")
        elif ev.type not in ("configure", "visible"):
            continue
        buffer = canvas.acquire(timeout=1.0)
        if buffer is None:
            continue
        paint = Painter.for_canvas(canvas, buffer)
        paint.clear((30, 40, 30))
        paint.text(20, 20, label, (240, 240, 240), size=20)
        paint.rect(20, 60, 20 + 30 * count, 30, (80, 220, 120))
        canvas.commit()
