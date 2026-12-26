#!/usr/bin/env python3
"""P6 PPM pixel inspection helpers for E2E tests (stdlib only)."""
import sys


def load_ppm(path: str):
    with open(path, "rb") as f:
        data = f.read()
    # Parse P6 header skipping comments.
    i = 0
    tokens = []
    while len(tokens) < 4:
        while i < len(data) and data[i : i + 1].isspace():
            i += 1
        if data[i : i + 1] == b"#":
            while i < len(data) and data[i : i + 1] != b"\n":
                i += 1
            continue
        start = i
        while i < len(data) and not data[i : i + 1].isspace():
            i += 1
        tokens.append(data[start:i])
    if tokens[0] != b"P6":
        raise ValueError(f"unsupported PPM magic: {tokens[0]!r}")
    w, h, maxval = int(tokens[1]), int(tokens[2]), int(tokens[3])
    if maxval != 255:
        raise ValueError(f"unsupported maxval: {maxval}")
    # Header ends with exactly one whitespace byte.
    i += 1
    px = data[i : i + w * h * 3]
    if len(px) != w * h * 3:
        raise ValueError(f"truncated PPM: got {len(px)}, expected {w * h * 3}")
    return w, h, px


def avg_rgb(px, w, x0, y0, x1, y1):
    rs = gs = bs = n = 0
    for y in range(max(0, y0), y1):
        row = y * w * 3
        for x in range(max(0, x0), x1):
            off = row + x * 3
            rs += px[off]
            gs += px[off + 1]
            bs += px[off + 2]
            n += 1
    if n == 0:
        return (0.0, 0.0, 0.0)
    return (rs / n, gs / n, bs / n)


def main():
    cmd = sys.argv[1]
    if cmd == "diff_frac":
        # diff_frac a.ppm b.ppm x0 y0 x1 y1 [threshold]
        _, _, a, b, x0, y0, x1, y1 = sys.argv[:8]
        thresh = int(sys.argv[8]) if len(sys.argv) > 8 else 12
        wa, ha, pa = load_ppm(a)
        wb, hb, pb = load_ppm(b)
        assert (wa, ha) == (wb, hb), f"size mismatch: {(wa, ha)} vs {(wb, hb)}"
        x0, y0, x1, y1 = int(x0), int(y0), min(int(x1), wa), min(int(y1), ha)
        diff = total = 0
        for y in range(y0, y1):
            row = y * wa * 3
            for x in range(x0, x1):
                o = row + x * 3
                if (
                    abs(pa[o] - pb[o]) > thresh
                    or abs(pa[o + 1] - pb[o + 1]) > thresh
                    or abs(pa[o + 2] - pb[o + 2]) > thresh
                ):
                    diff += 1
                total += 1
        frac = diff / total if total else 0.0
        print(f"{frac:.4f}")
    elif cmd == "region_avg":
        path, x0, y0, x1, y1 = sys.argv[2:7]
        w, h, px = load_ppm(path)
        r, g, b = avg_rgb(px, w, int(x0), int(y0), min(int(x1), w), min(int(y1), h))
        print(f"{r:.1f},{g:.1f},{b:.1f}")
    elif cmd == "find_dominant_color":
        # Find pixels matching channel dominance: red|green|blue within region.
        path, channel, x0, y0, x1, y1 = sys.argv[2:8]
        w, h, px = load_ppm(path)
        x0, y0, x1, y1 = int(x0), int(y0), min(int(x1), w), min(int(y1), h)
        best = (-1, 0, 0, 0, 0, 0)
        count = 0
        for y in range(y0, y1):
            row = y * w * 3
            for x in range(x0, x1):
                o = row + x * 3
                r, g, b = px[o], px[o + 1], px[o + 2]
                if channel == "red":
                    score = r - max(g, b)
                elif channel == "green":
                    score = g - max(r, b)
                elif channel == "blue":
                    score = b - max(r, g)
                else:
                    raise ValueError(channel)
                if score > 120:
                    count += 1
                if score > best[0]:
                    best = (score, x, y, r, g, b)
        print(f"{count},{best[1]},{best[2]},{best[3]},{best[4]},{best[5]}")
    elif cmd == "colorful_pixels":
        # Count saturated pixels (max(rgb)-min(rgb) >= sat_thresh) in region.
        path, x0, y0, x1, y1 = sys.argv[2:7]
        sat_thresh = int(sys.argv[7]) if len(sys.argv) > 7 else 60
        w, h, px = load_ppm(path)
        x0, y0, x1, y1 = int(x0), int(y0), min(int(x1), w), min(int(y1), h)
        cnt = 0
        distinct = set()
        for y in range(y0, y1):
            row = y * w * 3
            for x in range(x0, x1):
                o = row + x * 3
                r, g, b = px[o], px[o + 1], px[o + 2]
                if max(r, g, b) - min(r, g, b) >= sat_thresh:
                    cnt += 1
                    distinct.add((r // 16, g // 16, b // 16))
        print(f"{cnt},{len(distinct)}")
    elif cmd == "edge_energy":
        # Mean L1 gradient magnitude in region (measures sharpness/contrast).
        path, x0, y0, x1, y1 = sys.argv[2:7]
        w, h, px = load_ppm(path)
        x0, y0, x1, y1 = int(x0), int(y0), min(int(x1) - 1, w - 1), min(int(y1) - 1, h - 1)
        total = n = 0
        for y in range(y0, y1):
            for x in range(x0, x1):
                o = (y * w + x) * 3
                ox = o + 3
                oy = o + w * 3
                total += abs(px[o] - px[ox]) + abs(px[o + 1] - px[ox + 1]) + abs(px[o + 2] - px[ox + 2])
                total += abs(px[o] - px[oy]) + abs(px[o + 1] - px[oy + 1]) + abs(px[o + 2] - px[oy + 2])
                n += 1
        print(f"{(total / n) if n else 0.0:.4f}")
    elif cmd == "split_diff":
        # Compare left half vs right half of image (excluding center separator).
        path, pad_top, pad_bot = sys.argv[2:5]
        w, h, px = load_ppm(path)
        mid = w // 2
        half_w = mid - 12
        y0, y1 = int(pad_top), h - int(pad_bot)
        diff = total = 0
        for y in range(y0, y1):
            for x in range(12, half_w):
                ol = (y * w + x) * 3
                or_ = (y * w + (mid + x)) * 3
                if (
                    abs(px[ol] - px[or_]) > 12
                    or abs(px[ol + 1] - px[or_ + 1]) > 12
                    or abs(px[ol + 2] - px[or_ + 2]) > 12
                ):
                    diff += 1
                total += 1
        print(f"{(diff / total) if total else 0.0:.4f}")
    elif cmd == "unique_colors":
        path, x0, y0, x1, y1 = sys.argv[2:7]
        w, h, px = load_ppm(path)
        x0, y0, x1, y1 = int(x0), int(y0), min(int(x1), w), min(int(y1), h)
        s = set()
        for y in range(y0, y1):
            row = y * w * 3
            for x in range(x0, x1):
                o = row + x * 3
                s.add((px[o], px[o + 1], px[o + 2]))
        print(len(s))
    elif cmd == "find_non_bg_bbox":
        # Return min_x,min_y,max_x,max_y,count for pixels differing from bg_rgb by > tol.
        path, x0, y0, x1, y1, br, bg, bb, tol = sys.argv[2:11]
        w, h, px = load_ppm(path)
        br, bg, bb, tol = int(br), int(bg), int(bb), int(tol)
        min_x, min_y, max_x, max_y, cnt = w, h, -1, -1, 0
        for y in range(max(0, int(y0)), min(h, int(y1))):
            row = y * w * 3
            for x in range(max(0, int(x0)), min(w, int(x1))):
                o = row + x * 3
                if (
                    abs(px[o] - br) > tol
                    or abs(px[o + 1] - bg) > tol
                    or abs(px[o + 2] - bb) > tol
                ):
                    cnt += 1
                    if x < min_x: min_x = x
                    if x > max_x: max_x = x
                    if y < min_y: min_y = y
                    if y > max_y: max_y = y
        if cnt == 0:
            print("0,-1,-1,-1,-1")
        else:
            print(f"{cnt},{min_x},{min_y},{max_x},{max_y}")
    else:
        sys.exit(f"unknown cmd: {cmd}")


if __name__ == "__main__":
    main()
