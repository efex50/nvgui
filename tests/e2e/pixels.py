"""PPM yardımcısı.

pixels.py ink <ppm>            beyaz sayfadaki siyah satırların kutuları: "x0 y0 x1 y1" (her satır)
pixels.py count <ppm> <renk>   renk: select | yellow | green | sync
"""
import sys

from ppm_check import load_ppm

COLORS = {
    # Beyaz sayfa üstünde alfa 100 ile boyanan işaret renkleri ve düz çizim rengi.
    "select": (173, 217, 255),
    "sync": (173, 217, 255),
    "yellow": (255, 239, 155),
    "green": (30, 205, 90),
}
w, h, px = load_ppm(sys.argv[2])


def rgb(x, y):
    o = (y * w + x) * 3
    return px[o], px[o + 1], px[o + 2]


if sys.argv[1] == "count":
    want = COLORS[sys.argv[3]]
    # Dörtte bir örnekleme: vurgu ~1 sn görünür, sayım ondan kısa sürmeli.
    hits = sum(all(abs(a - b) <= 6 for a, b in zip(rgb(x, y), want)) for y in range(0, h, 4) for x in range(0, w, 4))
    print(hits * 16)
else:
    # Sayfa: en az 200 beyaz pikseli olan satır ve sütunlar.
    white = [[rgb(x, y) == (255, 255, 255) for x in range(w)] for y in range(h)]
    rows = [y for y in range(h) if sum(white[y]) >= 200]
    cols = [x for x in range(w) if sum(white[y][x] for y in rows) >= 100]
    x0, x1 = cols[0], cols[-1]
    bands = []
    for y in range(rows[0], rows[-1] + 1):
        xs = [x for x in range(x0, x1 + 1) if max(rgb(x, y)) < 130]
        if not xs:
            continue
        if bands and y - bands[-1][3] <= 3:
            b = bands[-1]
            bands[-1] = [min(b[0], xs[0]), b[1], max(b[2], xs[-1]), y]
        else:
            bands.append([xs[0], y, xs[-1], y])
    for b in bands:
        if b[3] - b[1] > 8:
            print(*b)
