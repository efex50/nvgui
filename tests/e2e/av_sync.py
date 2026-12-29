#!/usr/bin/env python3
"""Ekrandaki beyaz ile kaydedilen bip'in başlangıçlarını karşılaştırır (saniyede bir işaret)."""
import array
import statistics
import subprocess
import sys
import threading
import time

RATE, SECONDS = 48000, 6
rec = subprocess.Popen(
    ["parec", "--raw", "--format=s16le", f"--rate={RATE}", "--channels=1", "--latency-msec=10", "--device=@DEFAULT_MONITOR@"],
    stdout=subprocess.PIPE,
)
beeps, flashes = [], []
stop = time.monotonic() + SECONDS


def listen():
    loud = 0.0
    while time.monotonic() < stop:
        a = array.array("h", rec.stdout.read(480 * 2))
        now = time.monotonic()
        if max(map(abs, a), default=0) > 2000:
            if now - loud > 0.4:
                beeps.append(now)
            loud = now


t = threading.Thread(target=listen)
t.start()
was = True
while time.monotonic() < stop:
    t0 = time.monotonic()
    ppm = subprocess.run(["grim", "-g", "630,200 20x20", "-t", "ppm", "-"], capture_output=True, check=True).stdout
    white = sum(ppm[-1200:]) / 1200 > 180
    if white and not was:
        flashes.append((t0 + time.monotonic()) / 2)
    was = white
t.join()
rec.kill()
diffs = [(b - min(flashes, key=lambda f: abs(f - b))) * 1000 for b in beeps] if flashes else []
if len(diffs) < 3:
    sys.exit(f"yetersiz işaret: {len(beeps)} bip, {len(flashes)} parlama")
mid = statistics.median(diffs)
print(f"ses − görüntü: ortanca {mid:+.0f} ms ({len(diffs)} işaret, {min(diffs):+.0f}…{max(diffs):+.0f})")
# Hata ayıklama derlemesinde kare yolu ~150 ms yavaştır; yayın derlemesinde fark ~20 ms.
sys.exit(abs(mid) > 300)
