"""mpv tek başına ve nvgui içinde: atılan kare, kare aralığı, CPU, RSS."""
import os
import subprocess
import sys
import time

from perf import OUT, Usage, connect, frame_times, lua, processes, save, until, vk

SETTLE, MEASURE = 1.5, 5.0
MPV_ARGS = ["--no-config", "--ao=null", "--hwdec=auto-safe", "--loop-file=inf"]
PROPS = ["frame-drop-count", "decoder-frame-drop-count", "hwdec-current"]
SCRIPT = """
local first
mp.add_timeout(%f, function()
  first = { mp.get_property_number("frame-drop-count", 0), mp.get_property_number("decoder-frame-drop-count", 0) }
  print("basla")
end)
mp.add_timeout(%f, function()
  print(string.format("sonuc %%d %%d %%s", mp.get_property_number("frame-drop-count", 0) - first[1],
    mp.get_property_number("decoder-frame-drop-count", 0) - first[2], mp.get_property("hwdec-current", "no")))
  mp.command("quit")
end)
""" % (SETTLE, SETTLE + MEASURE)


def size(path):
    return os.path.getsize(path)


def alone(clip):
    script, log, out = f"{OUT}/say.lua", f"{OUT}/mpv.wl", f"{OUT}/mpv.out"
    with open(script, "w") as f:
        f.write(SCRIPT)
    env = dict(os.environ, WAYLAND_DEBUG="1")
    with open(log, "wb") as err, open(out, "wb") as std:
        proc = subprocess.Popen(
            ["mpv", *MPV_ARGS, "--fullscreen", f"--script={script}", clip], env=env, stdout=std, stderr=err
        )
    until(lambda: b"basla" in open(out, "rb").read(), 15, "mpv başlamadı")
    start, usage = size(log), Usage({"mpv": proc.pid})
    time.sleep(MEASURE - 0.3)
    used, end = usage.result(), size(log)
    proc.wait(timeout=20)
    line = next(x for x in open(out).read().splitlines() if "sonuc " in x)
    drop, decoder_drop, hwdec = line.split("sonuc ")[1].split()
    return {
        "atilan_kare": int(drop),
        "cozucu_atilan_kare": int(decoder_drop),
        "hwdec": hwdec,
        "kare_araligi_ms": frame_times(log, start, end),
        "surecler": used,
    }


def properties(rpc):
    lua(
        rpc,
        """
_G.perf = {}
local player = require('nvgui.video').current().player
for _, name in ipairs(...) do
  player:command({ 'get_property', name }, function(_, value) _G.perf[name] = value == nil and 'yok' or value end)
end
""",
        PROPS,
    )
    return until(
        lambda: lua(rpc, "return vim.tbl_count(_G.perf) == ... and _G.perf or false", len(PROPS)), 5, "mpv yanıtı yok"
    )


def inside(clip, rpc, nvgui_pid, nvim_pid, log):
    lua(rpc, "require('nvgui.video').open({ ... })", clip)
    ready = "local v = require('nvgui.video').current() return v ~= nil and (v.time_pos or 0) > 0.2"
    until(lambda: lua(rpc, ready), 15, "video açılmadı")
    vk("type f")
    time.sleep(SETTLE)
    (mpv,) = processes("mpv")
    before = properties(rpc)
    start, usage = size(log), Usage({"nvgui": nvgui_pid, "mpv": mpv, "nvim": nvim_pid})
    time.sleep(MEASURE)
    used, end = usage.result(), size(log)
    after = properties(rpc)
    vk("type f")
    time.sleep(0.3)
    lua(rpc, "require('nvgui.video').current():close()")
    until(lambda: not processes("mpv"), 5, "mpv kapanmadı")
    return {
        "atilan_kare": after["frame-drop-count"] - before["frame-drop-count"],
        "cozucu_atilan_kare": after["decoder-frame-drop-count"] - before["decoder-frame-drop-count"],
        "hwdec": after["hwdec-current"],
        "kare_araligi_ms": frame_times(log, start, end),
        "surecler": used,
    }


if __name__ == "__main__":
    sock, nvgui_pid, nvim_pid, log, *clips = sys.argv[1:]
    rpc = connect(sock)
    lua(rpc, "require('nvgui').setup({ mpv = { args = { '--no-config', '--ao=null', '--loop-file=inf' } } })")
    result = {"olcum_sn": MEASURE, "videolar": {}}
    for clip in clips:
        name = os.path.splitext(os.path.basename(clip))[0]
        result["videolar"][name] = {
            "mpv_tek": alone(clip),
            "nvgui_icinde": inside(clip, rpc, int(nvgui_pid), int(nvim_pid), log),
        }
    save("video", result)
