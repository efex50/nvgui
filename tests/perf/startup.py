"""Yerel açılış: süreç başlatmadan ekranda yazı görünene kadar."""
import os
import re
import subprocess
import time

from perf import OUT, content_visible, save, summary, until

RUNS = 10
path = f"{OUT}/acilis.txt"
with open(path, "w") as f:
    f.write("nvgui açılış ölçümü ABCDEFGH 0123456789\n" * 20)

visible, first_frame = [], []
for i in range(RUNS):
    log = f"{OUT}/startup.log"
    with open(log, "wb") as err:
        t0 = time.monotonic()
        proc = subprocess.Popen(
            ["nvgui", "--", "--clean", "-n", path], stderr=err, env=dict(os.environ, NVGUI_LOG="info")
        )
    # `until` denemeler arasında uyur ve birkaç ekran yenilemesini gizler; burada aralıksız bakılır.
    while not content_visible():
        if time.monotonic() - t0 > 15:
            raise SystemExit("BAŞARISIZ: pencerede içerik yok")
    visible.append((time.monotonic() - t0) * 1000)
    proc.terminate()
    proc.wait(timeout=10)
    text = re.sub(r"\x1b\[[0-9;]*m", "", open(log, errors="replace").read())
    if m := re.search(r"ilk içerik çizildi.*?ms=(\d+)", text):
        first_frame.append(int(m[1]))
    until(lambda: not content_visible(), 5, "pencere kapanmadı")

t0 = time.monotonic()
content_visible()
save(
    "startup",
    {
        "ekranda_icerik_ms": summary(visible),
        "oturum_ilk_cizim_ms": summary(first_frame),
        "ekran_okuma_ms": round((time.monotonic() - t0) * 1000, 1),
    },
)
