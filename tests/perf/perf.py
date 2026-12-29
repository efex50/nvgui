"""Performans senaryolarının ortak yardımcıları (tests/e2e/run.sh ortamında çalışır)."""
import json
import os
import re
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.environ["E2E_DIR"])
from nvim_rpc import NvimRpc  # noqa: E402

OUT = os.environ["OUT"]
TICK = os.sysconf("SC_CLK_TCK")
STAMP = re.compile(r"^\[\s*(?:(\d+):(\d+):(\d+\.\d+)|(\d+\.\d+))\].*-> wl_surface[#@](\d+)\.commit\(\)")


def connect(sock, timeout=10):
    end = time.monotonic() + timeout
    while True:
        try:
            return NvimRpc(sock)
        except OSError:
            if time.monotonic() > end:
                raise
            time.sleep(0.02)


def lua(rpc, code, *args):
    return rpc.call("nvim_exec_lua", [code, list(args)])


def until(check, timeout, what):
    end = time.monotonic() + timeout
    while not (value := check()):
        if time.monotonic() > end:
            sys.exit(f"BAŞARISIZ: {what} ({timeout} sn)")
        time.sleep(0.02)
    return value


def vk(command):
    """Komutu kalıcı vkbd'ye yollar; betik stdout'u `>&3` ile çağrılır."""
    print(command, flush=True)


def stat(pid):
    """(CPU saniyesi, RSS KiB) ya da süreç yoksa None."""
    try:
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        with open(f"/proc/{pid}/status") as f:
            rss = next((int(line.split()[1]) for line in f if line.startswith("VmRSS")), 0)
    except OSError:
        return None
    return (int(fields[11]) + int(fields[12])) / TICK, rss


def processes(name):
    found = []
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                with open(f"/proc/{entry}/comm") as f:
                    if f.read().strip() == name:
                        found.append(int(entry))
            except OSError:
                pass
    return found


class Usage:
    """Bir ölçüm penceresi boyunca adlandırılmış süreçlerin CPU ve RSS kullanımı."""

    def __init__(self, pids):
        self.pids = pids
        self.start = {name: stat(pid) for name, pid in pids.items()}
        self.t0 = time.monotonic()

    def result(self):
        seconds = time.monotonic() - self.t0
        out = {}
        for name, pid in self.pids.items():
            a, b = self.start[name], stat(pid)
            if a and b:
                out[name] = {"cpu_percent": round((b[0] - a[0]) / seconds * 100, 1), "rss_mib": round(b[1] / 1024, 1)}
        return out


def percentile(values, q):
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(len(ordered) * q))]


def summary(values):
    if not values:
        return None
    return {
        "n": len(values),
        "p50": round(statistics.median(values), 2),
        "p95": round(percentile(values, 0.95), 2),
        "p99": round(percentile(values, 0.99), 2),
        "max": round(max(values), 2),
    }


def frame_times(log, start, end):
    """`WAYLAND_DEBUG` günlüğünün [start, end) baytlarında en çok commit alan yüzeyin kare aralıkları."""
    with open(log, "rb") as f:
        f.seek(start)
        data = f.read(end - start).decode(errors="replace")
    surfaces = {}
    for line in data.splitlines():
        m = STAMP.match(line)
        if not m:
            continue
        if m[4] is None:
            ms = (int(m[1]) * 3600 + int(m[2]) * 60 + float(m[3])) * 1000
        else:
            ms = float(m[4])
        surfaces.setdefault(m[5], []).append(ms)
    if not surfaces:
        return None
    stamps = max(surfaces.values(), key=len)
    return summary([b - a for a, b in zip(stamps, stamps[1:])])


def content_visible():
    """Ekranın sol üstünde düz zeminden fazlası (yazı) var mı."""
    ppm = subprocess.run(["grim", "-g", "0,0 400x200", "-t", "ppm", "-"], capture_output=True, check=True).stdout
    pixels = ppm.split(b"\n", 3)[3]
    return len({pixels[i : i + 3] for i in range(0, len(pixels), 3)}) > 8


def screen_text_region(geometry="40,40 330x60"):
    return subprocess.run(["grim", "-g", geometry, "-t", "ppm", "-"], capture_output=True, check=True).stdout


def save(name, data):
    data["ortam"] = {"yuk_ortalamasi": [round(v, 1) for v in os.getloadavg()], "cpu": os.cpu_count()}
    with open(os.path.join(OUT, f"{name}.json"), "w") as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
    print(json.dumps(data, ensure_ascii=False), file=sys.stderr)
