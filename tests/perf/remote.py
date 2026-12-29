"""Uzak yol (ssh + waypipe + gecikme vekili): açılış, tuş→ekran gecikmesi, sunucudan gelen bayt."""
import json
import os
import subprocess
import sys
import time

from perf import OUT, connect, content_visible, lua, save, screen_text_region, summary, until, vk

KEYS = 25
delay, sock, counter, launched = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])


def received():
    try:
        with open(counter) as f:
            return int(f.read() or 0)
    except OSError:
        return 0


def rate(seconds):
    before = received()
    time.sleep(seconds)
    return (received() - before) / seconds


until(content_visible, 20, "uzak pencerede içerik yok")
startup = (time.time() - launched) * 1000
rpc = connect(sock)
lua(
    rpc,
    """
vim.o.swapfile = false
local b = vim.api.nvim_create_buf(false, true)
vim.api.nvim_open_win(b, true, { relative = 'editor', row = 3, col = 5, width = 40, height = 3 })
vim.cmd.startinsert()
""",
)
time.sleep(1.0)
idle = rate(2.0)
times, previous, before = [], screen_text_region(), received()
for _ in range(KEYS):
    t0 = time.monotonic()
    vk("type x")
    until(lambda: screen_text_region() != previous, 4, "yazılan harf ekrana gelmedi")
    times.append((time.monotonic() - t0) * 1000)
    time.sleep(0.12 + int(delay) * 0.002)
    previous = screen_text_region()
per_key = (received() - before) / KEYS
vk("key Escape")
time.sleep(0.3)
lua(
    rpc,
    """
vim.cmd('silent! close | enew')
local lines = {}
for i = 1, 5000 do lines[i] = ('satir %d '):format(i) .. string.rep('abcdefgh ', i % 12) end
vim.api.nvim_buf_set_lines(0, 0, -1, false, lines)
_G.timer = vim.uv.new_timer()
_G.timer:start(0, 33, vim.schedule_wrap(function() vim.cmd('normal! \\5') end))
""",
)
time.sleep(0.5)
scrolling = rate(4.0)
lua(rpc, "_G.timer:stop() _G.timer:close()")
t0 = time.monotonic()
screen_text_region()
path = f"{OUT}/remote.json"
data = json.load(open(path))["gecikmeler"] if os.path.exists(path) else {}
data[f"{delay} ms"] = {
    "acilis_ms": round(startup),
    "tus_ekran_ms": summary(times),
    "ekran_okuma_ms": round((time.monotonic() - t0) * 1000, 1),
    "bosta_bayt_sn": round(idle),
    "tus_basina_bayt": round(per_key),
    "kaydirma_bayt_sn": round(scrolling),
}
save("remote", {"gecikmeler": data})
