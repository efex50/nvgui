#!/usr/bin/env python3
"""Tuştan ekrana gecikme: vkbd'ye 'type x' yazar, pikselin değiştiği ana kadar geçen süreyi ölçer.

Kullanım: latency.py <nvim soketi> <çıktı dizini> >&vkbd-fifo ; sonuç stderr'e yazılır.
"""
import os
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(__file__))
from nvim_rpc import NvimRpc  # noqa: E402

rpc = NvimRpc(sys.argv[1])
rpc.call("nvim_exec_lua", ["""
local b = vim.api.nvim_create_buf(false, true)
vim.api.nvim_open_win(b, true, { relative = 'editor', row = 3, col = 5, width = 40, height = 3 })
vim.cmd.startinsert()
""", []])
time.sleep(0.8)


def grab():
    return subprocess.run(["grim", "-g", "40,40 330x60", "-t", "ppm", "-"], capture_output=True, check=True).stdout


times = []
prev = grab()
for _ in range(20):
    t0 = time.monotonic()
    print("type x", flush=True)
    while (now := grab()) == prev:
        if time.monotonic() - t0 > 3:
            sys.exit("BAŞARISIZ: yazılan harf 3 saniyede ekrana gelmedi")
    times.append((time.monotonic() - t0) * 1000)
    time.sleep(0.12)
    prev = grab()
t0 = time.monotonic()
grab()
shot = (time.monotonic() - t0) * 1000
print(
    f"tuş→ekran: ortanca {statistics.median(times):.0f} ms, en kötü {max(times):.0f} ms "
    f"(ekran okuma ~{shot:.0f} ms dahil)",
    file=sys.stderr,
)
rpc.call("nvim_command", ["stopinsert"])
